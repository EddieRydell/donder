//! Resolve external media inside the supplied profile and stage each file
//! under a unique name. Existing project assets are never overwritten.
use super::*;
use donder_model::prepared::Analysis;
use donder_project_io::assets::Cache;
use fs_err as fs;
use std::io::Read;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Grid {
    pub width: u32,
    pub height: u32,
    pub interval_ms: u32,
}
impl Grid {
    fn bytes(self) -> Result<usize, Error> {
        if self.width == 0
            || self.height == 0
            || self.width > u16::MAX.into()
            || self.height > u16::MAX.into()
        {
            return Err(bad("Invalid Glediator dimensions"));
        }
        usize::try_from(u64::from(self.width) * u64::from(self.height) * 3)
            .map_err(|_| bad("Glediator grid too large"))
    }
    fn encode(self, mut input: fs::File, out: fs::File) -> Result<(), Error> {
        let mut encoder = image::codecs::gif::GifEncoder::new(out);
        let mut frame = vec![0; self.bytes()?];
        for _ in 0..input.metadata()?.len() / frame.len() as u64 {
            input.read_exact(&mut frame)?;
            let rgba = image::RgbaImage::from_fn(self.width, self.height, |x, y| {
                let i = (y as usize * self.width as usize + x as usize) * 3;
                image::Rgba([frame[i], frame[i + 1], frame[i + 2], 255])
            });
            let delay = image::Delay::from_numer_denom_ms(self.interval_ms, 1);
            encoder
                .encode_frame(image::Frame::from_parts(rgba, 0, 0, delay))
                .map_err(|e| bad(e.to_string()))?;
        }
        Ok(())
    }
}

pub(super) struct Files {
    roots: Vec<PathBuf>,
    project: PathBuf,
    copies: BTreeMap<(PathBuf, String, Option<Grid>), Path>,
    cache: Cache,
}
impl Files {
    pub(super) fn new(folder: &FilePath, tim: &FilePath, root: &FilePath) -> Self {
        Self {
            roots: vec![folder.to_owned(), tim.parent().unwrap_or(folder).to_owned()],
            project: root.to_owned(),
            copies: BTreeMap::new(),
            cache: Cache::default(),
        }
    }
    fn locate(&self, source: &str) -> Option<PathBuf> {
        let normalized = source.replace('\\', "/");
        let name = FilePath::new(&normalized).file_name()?;
        for root in &self.roots {
            let Ok(root) = fs::canonicalize(root) else {
                continue;
            };
            let mut paths = vec![root.join(&normalized)];
            for dir in [
                "",
                "Media",
                "Music",
                "Audio",
                "Images",
                "Fonts",
                "Picture",
                "Glediator",
            ] {
                paths.push(root.join(dir).join(name));
            }
            for path in paths {
                if !path.starts_with(&root) {
                    continue;
                }
                if let Ok(path) = fs::canonicalize(path)
                    && path.starts_with(&root)
                    && path.is_file()
                {
                    return Some(path);
                }
            }
        }
        None
    }
    pub(super) fn asset(
        &mut self,
        dir: &str,
        source: &str,
        report: &mut Report,
    ) -> Result<Option<Path>, Error> {
        self.stage(dir, source, report, None)
    }
    pub(super) fn stage(
        &mut self,
        dir: &str,
        source: &str,
        report: &mut Report,
        grid: Option<Grid>,
    ) -> Result<Option<Path>, Error> {
        let Some(from) = self
            .locate(source)
            .or_else(|| (dir == "fonts").then(|| installed_font(source)).flatten())
        else {
            report
                .messages
                .push(format!("Missing {dir} file '{source}' in Vixen profile"));
            return Ok(None);
        };
        let key = (from.clone(), dir.to_string(), grid);
        if let Some(path) = self.copies.get(&key) {
            return Ok(Some(path.clone()));
        }
        let mut extension = from
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if let Some(grid) = grid {
            let bytes = fs::metadata(&from)?.len();
            if bytes == 0 || !bytes.is_multiple_of(grid.bytes()? as u64) {
                report.messages.push(format!(
                    "Incomplete Glediator frames in {source} for {} by {} grid",
                    grid.width, grid.height
                ));
                return Ok(None);
            }
            extension = "gif".into();
        }
        let valid = match dir {
            "fonts" => matches!(extension.as_str(), "ttf" | "otf"),
            "images" => matches!(
                extension.as_str(),
                "bmp" | "png" | "jpg" | "jpeg" | "gif" | "webp"
            ),
            "audio" => matches!(
                extension.as_str(),
                "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac"
            ),
            _ => false,
        };
        if !valid {
            report
                .messages
                .push(format!("Unsupported {dir} file '{source}'"));
            return Ok(None);
        }
        let stem = identifier(&from.file_stem().unwrap_or_default().to_string_lossy());
        let mut name = Path(format!("{dir}/{stem}.{extension}"));
        let mut n = 2;
        while self.project.join(&name.0).try_exists()? || self.copies.values().any(|p| p == &name) {
            name = Path(format!("{dir}/{stem}_{n}.{extension}"));
            n += 1;
        }
        self.copies.insert(key, name.clone());
        Ok(Some(name))
    }
    pub(super) fn size(&self, source: &str) -> Option<u32> {
        let (w, h) = image::image_dimensions(self.locate(source)?).ok()?;
        Some(w.max(h))
    }
    pub(super) fn peak(
        &mut self,
        analysis: Analysis,
        start: Duration,
        length: Duration,
    ) -> Result<f32, Error> {
        let path = self
            .copies
            .keys()
            .find(|(_, dir, _)| dir == "audio")
            .ok_or_else(|| bad("No recording for meter normalization"))?;
        let levels = self
            .cache
            .audio(&path.0, analysis)
            .map_err(|e| bad(e.to_string()))?;
        let rate = u64::from(levels.rate.get());
        let first = start.micros() * rate / 1_000_000;
        let end = ((start.micros() + length.micros()) * rate).div_ceil(1_000_000);
        Ok(levels
            .samples
            .iter()
            .take(end as usize)
            .skip(first as usize)
            .filter_map(|n| n.get())
            .fold(0., f32::max))
    }
    pub(super) fn copy(self) -> Result<(), Error> {
        for ((from, dir, grid), target) in self.copies {
            let directory = self.project.join(dir);
            fs::create_dir_all(&directory)?;
            if !fs::canonicalize(&directory)?.starts_with(fs::canonicalize(&self.project)?) {
                return Err(bad("Project media folder escapes project"));
            }
            let mut input = fs::File::open(&from)?;
            let mut out = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.project.join(target.0))?;
            if let Some(grid) = grid {
                grid.encode(input, out)?
            } else {
                std::io::copy(&mut input, &mut out)?;
            }
        }
        Ok(())
    }
}

fn installed_font(source: &str) -> Option<PathBuf> {
    let file = FilePath::new(source).file_name()?;
    let mut roots = Vec::new();
    if let Some(root) = std::env::var_os("WINDIR") {
        roots.push(PathBuf::from(root).join("Fonts"))
    }
    roots.extend(
        [
            "/System/Library/Fonts",
            "/Library/Fonts",
            "/usr/local/share/fonts",
            "/usr/share/fonts/truetype",
        ]
        .map(PathBuf::from),
    );
    let key = |s: &str| {
        s.chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect::<String>()
    };
    let wanted = key(&file.to_string_lossy());
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for item in entries.flatten() {
            if key(&item.file_name().to_string_lossy()) == wanted
                && item.file_type().ok()?.is_file()
            {
                return Some(item.path());
            }
        }
    }
    None
}
