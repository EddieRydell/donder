//! Host preparation shared by targeted builds, preview, and baking.
//! A cache belongs to the loading session. Two paths with identical bytes
//! share results; replacing bytes at the same path invalidates every setting.
mod follow;
mod picture;

pub use donder_audio_analysis::{Beats, Song};
use donder_audio_analysis::{FEATURE_RATE, WAVE_RATE};
use donder_model::data::{Duration, InlineCurve};
use donder_model::prepared::{Analysis, Audio, Font, Image};
use donder_values::Number;
use std::{
    collections::{BTreeSet, HashMap},
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug)]
pub enum Error {
    Missing(PathBuf),
    Read(std::io::Error),
    Conversion(String),
    Settings(&'static str),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => write!(f, "missing asset {}", path.display()),
            Self::Read(error) => error.fmt(f),
            Self::Conversion(reason) => write!(f, "asset conversion failed ({reason})"),
            Self::Settings(reason) => write!(f, "invalid asset settings ({reason})"),
        }
    }
}
impl std::error::Error for Error {}
impl From<donder_audio_analysis::Error> for Error {
    fn from(e: donder_audio_analysis::Error) -> Self {
        match e {
            donder_audio_analysis::Error::Settings => Self::Settings("audio feature"),
            _ => Self::Conversion(e.to_string()),
        }
    }
}
impl From<image::ImageError> for Error {
    fn from(e: image::ImageError) -> Self {
        Self::Conversion(e.to_string())
    }
}

#[derive(Default)]
pub struct Cache {
    files: HashMap<Arc<[u8]>, File>,
}
#[derive(Default)]
struct File {
    song: Option<Arc<Song>>,
    beats: Option<Arc<Beats>>,
    rms: HashMap<[u32; 4], Arc<[f32]>>,
    audio: Vec<Arc<Audio>>,
    fonts: HashMap<(u32, String), Arc<Font>>,
    images: HashMap<u32, Arc<Image>>,
}

impl File {
    fn song(&mut self, bytes: Arc<[u8]>) -> Result<Arc<Song>, Error> {
        if let Some(song) = &self.song {
            return Ok(song.clone());
        }
        let song = Arc::new(Song::decode(bytes)?);
        self.song = Some(song.clone());
        Ok(song)
    }

    fn envelope(&mut self, song: &Song, params: [f32; 4]) -> Result<Arc<[f32]>, Error> {
        let key = params.map(f32::to_bits);
        if let Some(data) = self.rms.get(&key) {
            return Ok(data.clone());
        }
        let [low, high, attack, release] = params;
        let data: Arc<[_]> = song.rms(low, high, attack, release)?.into();
        self.rms.insert(key, data.clone());
        Ok(data)
    }
}

impl Cache {
    fn file(&mut self, path: &Path) -> Result<(Arc<[u8]>, &mut File), Error> {
        let bytes: Arc<[u8]> = fs_err::read(path)
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Error::Missing(path.to_owned())
                } else {
                    Error::Read(e)
                }
            })?
            .into();
        let file = self.files.entry(bytes.clone()).or_default();
        Ok((bytes, file))
    }

    pub fn song(&mut self, path: &Path) -> Result<Arc<Song>, Error> {
        let (bytes, file) = self.file(path)?;
        file.song(bytes)
    }

    pub fn beats(&mut self, path: &Path) -> Result<Arc<Beats>, Error> {
        let (bytes, file) = self.file(path)?;
        if let Some(beats) = &file.beats {
            return Ok(beats.clone());
        }
        let beats = Arc::new(file.song(bytes)?.beats()?);
        file.beats = Some(beats.clone());
        Ok(beats)
    }

    pub fn audio(&mut self, path: &Path, analysis: Analysis) -> Result<Arc<Audio>, Error> {
        let (bytes, file) = self.file(path)?;
        if let Some(found) = file.audio.iter().find(|x| x.analysis == analysis) {
            return Ok(found.clone());
        }
        let song = file.song(bytes)?;
        let get = |n: Number| {
            n.get()
                .ok_or(Error::Settings("missing audio feature argument"))
        };
        let (rate, data) = match analysis {
            Analysis::Wave => (WAVE_RATE, song.wave()?),
            Analysis::Bands {
                count,
                attack,
                decay,
            } => (FEATURE_RATE, song.bands(count, get(attack)?, get(decay)?)?),
            Analysis::Level {
                low,
                high,
                attack,
                decay,
            } => {
                let envelope =
                    file.envelope(&song, [get(low)?, get(high)?, get(attack)?, get(decay)?])?;
                let peak = envelope.iter().copied().fold(0., f32::max);
                let data = envelope
                    .iter()
                    .map(|x| if peak > 0. { x / peak } else { 0. })
                    .collect();
                (FEATURE_RATE, data)
            }
        };
        if data.is_empty() || !data.iter().all(|v| v.is_finite()) {
            return Err(Error::Conversion("empty or invalid recording".into()));
        }
        let audio = Arc::new(Audio {
            analysis,
            rate: rate.try_into().unwrap(),
            samples: data.into_iter().map(Number::new).collect(),
        });
        file.audio.push(audio.clone());
        Ok(audio)
    }

    /// Bake an AudioCurve with the same response and timing used for preview.
    pub fn follow(
        &mut self,
        path: &Path,
        curve: &InlineCurve,
        start: Duration,
        duration: Duration,
    ) -> Result<Vec<(f32, f32)>, Error> {
        let (bytes, file) = self.file(path)?;
        let song = file.song(bytes)?;
        follow::compute(Some((file, &song)), curve, start, duration)
    }

    pub fn font(&mut self, path: &Path, height: u32, chars: &str) -> Result<Arc<Font>, Error> {
        let (bytes, file) = self.file(path)?;
        let chars = (' '..='~')
            .chain(chars.chars())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let key = (height, chars);
        if let Some(font) = file.fonts.get(&key) {
            return Ok(font.clone());
        }
        let font = Arc::new(picture::font(&bytes, height, &key.1)?);
        file.fonts.insert(key, font.clone());
        Ok(font)
    }
    pub fn image(&mut self, path: &Path, size: u32) -> Result<Arc<Image>, Error> {
        let (bytes, file) = self.file(path)?;
        if let Some(image) = file.images.get(&size) {
            return Ok(image.clone());
        }
        let image = Arc::new(picture::image(&bytes, size)?);
        file.images.insert(size, image.clone());
        Ok(image)
    }
}

pub(crate) fn silent_curve(
    curve: &InlineCurve,
    start: Duration,
    duration: Duration,
) -> Result<Vec<(f32, f32)>, Error> {
    follow::compute(None, curve, start, duration)
}

#[cfg(test)]
pub(crate) mod tests;
