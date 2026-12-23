//! A single setup and a deterministic pass over the sequences in the chosen folder.
use crate::{
    DiskReader, FileReader, ImportError, ImportOptions, ImportReport, Source, VixenSequenceOptions,
    setup, vixen, xlights,
};
use camino::{Utf8Path, Utf8PathBuf};
use donder_project_io::ProjectSession;
use std::{
    collections::{BTreeMap, HashSet},
    fmt,
};

pub struct ShowReport {
    setup: ImportReport,
    sequences: usize,
    details: String,
    /// Destination to selected source. The browser retains the original Blobs.
    pub audio: BTreeMap<String, String>,
}

impl ShowReport {
    pub fn summary(&self) -> String {
        format!(
            "Imported {} fixture{} and {} sequence{}. See import-report.txt for details.",
            self.setup.fixtures,
            if self.setup.fixtures == 1 { "" } else { "s" },
            self.sequences,
            if self.sequences == 1 { "" } else { "s" }
        )
    }
}
impl fmt::Display for ShowReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n\n{}{}", self.summary(), self.setup, self.details)
    }
}

fn scan(path: &Utf8Path, files: &mut Vec<Utf8PathBuf>) -> std::io::Result<()> {
    for entry in fs_err::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let Ok(file) = Utf8PathBuf::from_path_buf(entry.path()) else {
            continue;
        };
        if kind.is_dir() {
            if !file.file_name().is_some_and(|n| ignored(Utf8Path::new(n))) {
                scan(&file, files)?;
            }
        } else if kind.is_file() {
            files.push(file);
        }
    }
    Ok(())
}

fn ignored(path: &Utf8Path) -> bool {
    path.components().any(|part| {
        matches!(
            part.as_str().to_ascii_lowercase().as_str(),
            ".git" | "backup" | "backups" | "auto_backup" | "__macosx" | "target" | "node_modules"
        )
    })
}

fn inventory(folder: &Utf8Path) -> Result<Vec<Utf8PathBuf>, ImportError> {
    let mut files = Vec::new();
    scan(folder, &mut files).map_err(|e| ImportError::Read {
        path: folder.into(),
        message: e.to_string(),
    })?;
    Ok(files)
}

fn is_sequence(path: &Utf8Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tim") || ext.eq_ignore_ascii_case("xsq"))
}

fn relative(folder: &Utf8Path, path: &Utf8Path) -> String {
    path.strip_prefix(folder)
        .unwrap_or(path)
        .as_str()
        .replace('\\', "/")
}

pub fn sequence_paths(folder: &Utf8Path) -> Result<Vec<String>, ImportError> {
    let mut paths = inventory(folder)?
        .into_iter()
        .filter(|p| is_sequence(p))
        .map(|p| relative(folder, &p))
        .collect::<Vec<_>>();
    paths.sort();
    Ok(paths)
}

/// None imports every matching sequence. An empty selection imports just the setup.
pub fn import_show(
    session: &mut ProjectSession,
    folder: &Utf8Path,
    options: &ImportOptions,
    selection: Option<&[String]>,
) -> Result<ShowReport, ImportError> {
    if selection.is_some_and(<[String]>::is_empty) {
        let setup = crate::import_profile(session, folder, options)?;
        return Ok(ShowReport {
            setup,
            sequences: 0,
            details: String::new(),
            audio: BTreeMap::new(),
        });
    }
    let mut files = inventory(folder)?;
    if let Some(selected) = selection {
        files.retain(|path| !is_sequence(path) || selected.contains(&relative(folder, path)));
    }
    import(session, &DiskReader, folder, options, files, false)
}

pub fn import_browser_show(
    session: &mut ProjectSession,
    reader: &dyn FileReader,
    files: Vec<Utf8PathBuf>,
) -> Result<ShowReport, ImportError> {
    import(
        session,
        reader,
        Utf8Path::new(""),
        &ImportOptions::default(),
        files,
        true,
    )
}

pub(crate) enum Media<'a> {
    Disk,
    Selected {
        files: &'a [Utf8PathBuf],
        audio: &'a mut BTreeMap<String, String>,
        browser: bool,
    },
}

impl Media<'_> {
    pub(crate) fn song(
        &mut self,
        root: &Utf8Path,
        folder: &Utf8Path,
        reference: &str,
        report: &mut crate::VixenSequenceReport,
    ) -> Result<Option<String>, ImportError> {
        let name = reference.rsplit(['\\', '/']).next().unwrap_or_default();
        let relative = format!("audio/{name}");
        if donder_project_io::validate_relative_path(&relative).is_err()
            || !matches!(
                Utf8Path::new(name)
                    .extension()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "mp3" | "flac" | "wav" | "ogg"
            )
        {
            report.audio = Some(format!("Unsupported audio file {name}"));
            return Ok(None);
        }
        let destination = root.join(&relative);
        let source = match self {
            Self::Disk => folder.join(name),
            Self::Selected {
                files,
                audio,
                browser,
            } => {
                // Never open an absolute path embedded in a show, or guess between
                // two songs that have the same basename.
                let mut matches = files.iter().filter(|path| {
                    path.file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case(name))
                });
                let Some(mut found) = matches.next() else {
                    report.audio = Some(format!("Missing {name} in the selected folder"));
                    return Ok(None);
                };
                if matches.next().is_some() {
                    let suffix = reference.replace('\\', "/");
                    let mut exact = files
                        .iter()
                        .filter(|p| p.ends_with(&suffix) || **p == folder.join(name));
                    let Some(first) = exact.next().filter(|_| exact.next().is_none()) else {
                        report.audio =
                            Some(format!("Multiple files named {name}, no unique match"));
                        return Ok(None);
                    };
                    found = first;
                }
                if audio
                    .get(&relative)
                    .is_some_and(|previous| previous != found.as_str())
                {
                    report.audio = Some(format!("Another song already uses the name {name}"));
                    return Ok(None);
                }
                audio.insert(relative.clone(), found.to_string());
                if *browser {
                    report.audio = Some(relative.clone());
                    return Ok(Some(relative));
                }
                found.clone()
            }
        };
        if !destination.is_file() {
            if !source.is_file() {
                report.audio = Some(format!(
                    "{name} is not in the profile's Media folder; the sequence has no audio"
                ));
                return Ok(None);
            }
            fs_err::create_dir_all(root.join("audio"))
                .and_then(|()| fs_err::copy(&source, &destination))
                .map_err(|error| ImportError::Write {
                    path: destination,
                    message: error.to_string(),
                })?;
        }
        report.audio = Some(relative.clone());
        Ok(Some(relative))
    }
}

fn import(
    session: &mut ProjectSession,
    reader: &dyn FileReader,
    folder: &Utf8Path,
    options: &ImportOptions,
    mut files: Vec<Utf8PathBuf>,
    browser: bool,
) -> Result<ShowReport, ImportError> {
    if let Some(v) = options.pixel_spacing
        && (!v.is_finite() || v <= 0.0)
    {
        return Err(ImportError::PixelSpacing(v));
    }
    files.retain(|path| !ignored(path.strip_prefix(folder).unwrap_or(path)));
    files.sort();
    let (profile, names, extension) = match Source::detect_from(reader, folder)? {
        Source::Vixen => {
            let (profile, names) = vixen::read_with_targets(reader, folder, options)?;
            (profile, Some(names), "tim")
        }
        Source::XLights => (xlights::read(reader, folder, options)?, None, "xsq"),
    };
    let (setup, targets) = setup::build(session, profile)?;
    let mut report = ShowReport {
        setup,
        sequences: 0,
        details: String::new(),
        audio: BTreeMap::new(),
    };
    let paths: Vec<_> = files
        .iter()
        .filter(|p| {
            p.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case(extension))
        })
        .collect();
    if paths.is_empty() {
        return Ok(report);
    }
    let profile = names
        .map(|n| vixen::sequence::SequenceProfile::read(reader, folder, n))
        .transpose()?;
    let mut taken: HashSet<_> = session
        .source()
        .documents()
        .values()
        .flat_map(|doc| doc.objects())
        .filter(|o| matches!(o.id(), donder_model::ObjectId::Sequence(_)))
        .map(|o| o.name().as_str().to_owned())
        .collect();
    for path in paths {
        let base = donder_language::object_name(path.file_stem().unwrap_or_default());
        let name = donder_language::unique_name(base.as_str(), |n| taken.contains(n));
        taken.insert(name.as_str().to_owned());
        let mut media = Media::Selected {
            files: &files,
            audio: &mut report.audio,
            browser,
        };
        let result = if let Some(profile) = &profile {
            profile.import(
                session,
                reader,
                &VixenSequenceOptions {
                    profile: folder.to_owned(),
                    sequence: path.to_owned(),
                    name: name.as_str().into(),
                    preview: options.preview.clone(),
                },
                &mut media,
            )
        } else {
            xlights::sequence::import(session, reader, path, name.clone(), &targets, &mut media)
        };
        let relative = path.strip_prefix(folder).unwrap_or(path);
        report
            .details
            .push_str(&format!("\n{relative} → {}\n", name.as_str()));
        match result {
            Ok(mapped) => {
                report.sequences += 1;
                report.details.push_str(&mapped.to_string());
            }
            Err(error) => report.details.push_str(&format!("Skipped: {error}\n")),
        }
    }
    if report.sequences == 0 {
        return Err(ImportError::Sequence(format!(
            "No sequences could be read. Try setup only. {}",
            report.details.chars().take(600).collect::<String>()
        )));
    }
    Ok(report)
}
