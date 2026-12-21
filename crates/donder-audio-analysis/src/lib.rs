//! Decode recordings once, then derive time-aligned, mono features on the host.
#![forbid(unsafe_code)]

mod beats;
mod spectrum;
pub use beats::Beats;
pub use spectrum::FEATURE_RATE;

use rubato::{Fft, FixedSync, Resampler, audioadapter_buffers::direct::InterleavedSlice};
use std::{fmt, io::Cursor, sync::Arc};
use symphonia::core::{
    formats::{TrackType, probe::Hint},
    io::MediaSourceStream,
};

#[derive(Debug)]
pub enum Error {
    Decode(String),
    Settings,
    Resample(String),
    Model(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Decode(msg) => write!(f, "could not decode recording ({msg})"),
            Self::Settings => f.write_str("invalid audio analysis settings"),
            Self::Resample(msg) => write!(f, "could not resample recording ({msg})"),
            Self::Model(msg) => write!(f, "beat detection failed ({msg})"),
        }
    }
}
impl std::error::Error for Error {}
impl From<symphonia::core::errors::Error> for Error {
    fn from(value: symphonia::core::errors::Error) -> Self {
        Self::Decode(value.to_string())
    }
}

pub const WAVE_RATE: u32 = 2000;
pub struct Song {
    rate: u32,
    mono: Vec<f32>,
}
impl Song {
    pub fn decode(bytes: Arc<[u8]>) -> Result<Self, Error> {
        let source = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
        let mut stream = symphonia::default::get_probe().probe(
            &Hint::new(),
            source,
            Default::default(),
            Default::default(),
        )?;
        let track = stream
            .default_track(TrackType::Audio)
            .ok_or_else(|| Error::Decode("no audio track".into()))?;
        let id = track.id;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| Error::Decode("missing codec".into()))?;
        let mut decoder =
            symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;
        let mut mono = Vec::new();
        let mut block = Vec::new();
        let mut rate = 0;
        while let Some(packet) = stream.next_packet()? {
            if packet.track_id != id {
                continue;
            }
            let audio = decoder.decode(&packet)?;
            let spec = audio.spec();
            let channels = spec.channels().count();
            if channels == 0
                || !(1..=768_000).contains(&spec.rate())
                || rate != 0 && rate != spec.rate()
            {
                return Err(Error::Decode("invalid or changing sample format".into()));
            }
            rate = spec.rate();
            block.resize(audio.samples_interleaved(), 0f32);
            audio.copy_to_slice_interleaved(&mut block);
            mono.extend(
                block
                    .chunks_exact(channels)
                    .map(|s| s.iter().sum::<f32>() / channels as f32),
            );
        }
        if mono.is_empty() || mono.iter().any(|x| !x.is_finite()) {
            return Err(Error::Decode("empty or non-finite audio".into()));
        }
        Ok(Self { rate, mono })
    }

    pub fn samples(&self) -> &[f32] {
        &self.mono
    }
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }
    pub fn seconds(&self) -> f64 {
        self.mono.len() as f64 / self.rate as f64
    }

    fn resample(&self, target: u32) -> Result<Vec<f32>, Error> {
        if self.rate == target {
            return Ok(self.mono.clone());
        }
        let input = InterleavedSlice::new(&self.mono, 1, self.mono.len())
            .map_err(|e| Error::Resample(e.to_string()))?;
        let mut converter = Fft::<f32>::new(
            self.rate as usize,
            target as usize,
            1024,
            1,
            FixedSync::Both,
        )
        .map_err(|e| Error::Resample(e.to_string()))?;
        let output = converter
            .process_all(&input, self.mono.len(), None)
            .map_err(|e| Error::Resample(e.to_string()))?;
        Ok(output.take_data())
    }

    /// Band-limited, signed waveform for playback queries.
    pub fn wave(&self) -> Result<Vec<f32>, Error> {
        let mut wave = self.resample(WAVE_RATE)?;
        let peak = wave.iter().map(|v| v.abs()).fold(0., f32::max);
        if peak > 0. {
            for value in &mut wave {
                *value /= peak
            }
        }
        Ok(wave)
    }
}
