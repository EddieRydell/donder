use std::path::Path;

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

use crate::AnalysisError;

/// A song's default audio track, decoded.
#[derive(Clone, Debug)]
pub struct DecodedAudio {
    /// Interleaved samples in [-1, 1], `channels` per frame.
    pub samples: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
}

impl DecodedAudio {
    /// Each frame's channels averaged.
    pub(crate) fn mono(&self) -> Vec<f64> {
        self.samples
            .chunks_exact(self.channels)
            .map(|frame| {
                frame.iter().map(|&sample| f64::from(sample)).sum::<f64>() / frame.len() as f64
            })
            .collect()
    }

    /// Each frame's channels averaged to `f32`, plus duration in seconds.
    pub fn mono_f32(&self) -> Vec<f32> {
        if self.channels <= 1 {
            return self.samples.clone();
        }
        let inv = 1.0 / self.channels as f32;
        self.samples
            .chunks_exact(self.channels)
            .map(|frame| frame.iter().copied().sum::<f32>() * inv)
            .collect()
    }

    /// Duration of the decoded audio in seconds.
    pub fn duration_seconds(&self) -> f64 {
        if self.channels == 0 || self.sample_rate == 0 {
            return 0.0;
        }
        (self.samples.len() / self.channels) as f64 / f64::from(self.sample_rate)
    }
}

/// Decode the default audio track of the file at `path`.
pub fn decode_audio(path: &Path) -> Result<DecodedAudio, AnalysisError> {
    let file = fs_err::File::open(path).map_err(AnalysisError::Open)?;
    decode(path, Box::new(file.into_file()))
}
pub fn decode_bytes(
    path: &Path,
    bytes: std::sync::Arc<[u8]>,
) -> Result<DecodedAudio, AnalysisError> {
    decode(path, Box::new(std::io::Cursor::new(bytes)))
}
fn decode(
    path: &Path,
    source: Box<dyn symphonia::core::io::MediaSource>,
) -> Result<DecodedAudio, AnalysisError> {
    let stream = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if let Some(extension) = path.extension().and_then(|extension| extension.to_str()) {
        hint.with_extension(extension);
    }
    let decode_error = |error: Error| AnalysisError::Decode(error.to_string());
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(decode_error)?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or(AnalysisError::NoAudioTrack)?;
    let parameters = track
        .codec_params
        .as_ref()
        .and_then(|parameters| parameters.audio())
        .ok_or(AnalysisError::NoAudioTrack)?;
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(parameters, &AudioDecoderOptions::default())
        .map_err(decode_error)?;
    let track_id = track.id;
    let time_base = track.time_base;
    let mut audio: Option<DecodedAudio> = None;
    let mut interleaved = Vec::<f32>::new();
    while let Some(packet) = format.next_packet().map_err(decode_error)? {
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A corrupt packet becomes silence of its length, so later audio keeps its time.
            Err(Error::DecodeError(message)) => {
                let (Some(audio), Some(time_base)) = (audio.as_mut(), time_base) else {
                    return Err(AnalysisError::Decode(message.to_string()));
                };
                let frames = u128::from(packet.dur.get())
                    .saturating_mul(u128::from(time_base.numer.get()))
                    .saturating_mul(u128::from(audio.sample_rate))
                    / u128::from(time_base.denom.get());
                let max_packet_frames = u128::from(audio.sample_rate) * 60;
                if frames > max_packet_frames {
                    return Err(AnalysisError::Decode(message.to_string()));
                }
                let silent_samples = usize::try_from(frames)
                    .ok()
                    .and_then(|count| count.checked_mul(audio.channels))
                    .ok_or_else(|| AnalysisError::Decode(message.to_string()))?;
                let new_len = audio
                    .samples
                    .len()
                    .checked_add(silent_samples)
                    .ok_or_else(|| AnalysisError::Decode(message.to_string()))?;
                audio
                    .samples
                    .try_reserve(silent_samples)
                    .map_err(|_| AnalysisError::Decode(message.to_string()))?;
                audio.samples.resize(new_len, 0.0);
                continue;
            }
            Err(error) => return Err(decode_error(error)),
        };
        let channels = decoded.spec().channels().count();
        let sample_rate = decoded.spec().rate();
        let audio = audio.get_or_insert_with(|| DecodedAudio {
            samples: Vec::new(),
            channels,
            sample_rate,
        });
        if channels == 0 || channels != audio.channels || sample_rate != audio.sample_rate {
            return Err(AnalysisError::UnsupportedLayout);
        }
        interleaved.resize(decoded.samples_interleaved(), 0.0);
        decoded.copy_to_slice_interleaved(&mut interleaved);
        audio.samples.extend_from_slice(&interleaved);
    }
    audio.ok_or(AnalysisError::NoAudioTrack)
}
