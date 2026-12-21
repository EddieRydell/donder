//! Interleave H.264 and AAC samples as they are produced. Each sample
//! starts on its own clock and both tracks end at the requested cut.
use crate::{Audio, Preview};
use donder_values::{Color, Tick};
use fdk_aac::enc;
use openh264::{
    OpenH264API,
    encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType},
    formats::{RgbaSliceU8, YUVBuffer},
};
use shiguredo_mp4::{
    TrackKind,
    bitstream::{aac, h264},
    boxes::SampleEntry,
    mux::{Mp4FileMuxer, Sample},
};
use std::{
    io::{Seek, SeekFrom, Write},
    num::NonZeroU32,
    path::Path,
};

const SECOND: u32 = 1_000_000;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
struct Movie {
    file: fs_err::File,
    mux: Mp4FileMuxer,
    offset: u64,
}
impl Movie {
    fn create(path: &Path) -> Result<Self, String> {
        let mux = Mp4FileMuxer::new().map_err(err)?;
        let mut file = fs_err::File::create(path).map_err(err)?;
        let header = mux.initial_boxes_bytes();
        file.write_all(header).map_err(err)?;
        Ok(Self {
            offset: header.len() as u64,
            mux,
            file,
        })
    }
    fn packet(
        &mut self,
        track_kind: TrackKind,
        sample_entry: Option<SampleEntry>,
        timescale: NonZeroU32,
        duration: u32,
        keyframe: bool,
        bytes: &[u8],
    ) -> Result<(), String> {
        if bytes.is_empty() {
            return Err("Encoder produced an empty sample".into());
        }
        self.file.write_all(bytes).map_err(err)?;
        self.mux
            .append_sample(&Sample {
                track_kind,
                sample_entry,
                keyframe,
                timescale,
                duration,
                composition_time_offset: None,
                data_offset: self.offset,
                data_size: bytes.len(),
            })
            .map_err(err)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }
    fn finish(mut self) -> Result<(), String> {
        for (at, bytes) in self.mux.finalize().map_err(err)?.offset_and_bytes_pairs() {
            self.file.seek(SeekFrom::Start(at)).map_err(err)?;
            self.file.write_all(bytes).map_err(err)?;
        }
        self.file.flush().map_err(err)
    }
}

struct Sound<'a> {
    audio: Audio<'a>,
    encoder: enc::Encoder,
    entry: Option<SampleEntry>,
    rate: NonZeroU32,
    frame: u32,
    cursor: i64,
    skip: u32,
    written: u32,
    length: u32,
    pcm: Vec<i16>,
    packet: Vec<u8>,
}

impl<'a> Sound<'a> {
    fn new(audio: Audio<'a>, from: Tick, length: Tick) -> Result<Self, String> {
        let channels = match audio.channels {
            1 => enc::ChannelMode::Mono,
            2 => enc::ChannelMode::Stereo,
            _ => return Err("Expected mono or stereo audio".into()),
        };
        let rate = NonZeroU32::new(audio.sample_rate).ok_or("Audio needs a sample rate")?;
        if !audio.samples.len().is_multiple_of(audio.channels as usize) {
            return Err("Incomplete interleaved audio".into());
        }
        let bitrate = 96_000 * u32::from(audio.channels);
        let encoder = enc::Encoder::new(enc::EncoderParams {
            bit_rate: enc::BitRate::Cbr(bitrate),
            sample_rate: rate.get(),
            transport: enc::Transport::Raw,
            channels,
            audio_object_type: enc::AudioObjectType::Mpeg4LowComplexity,
        })
        .map_err(err)?;
        let info = encoder.info().map_err(err)?;
        let asc = aac::parse_audio_specific_config(&info.confBuf[..info.confSize as usize])
            .map_err(err)?;
        let entry = aac::build_mp4a_box(
            &asc,
            &aac::Mp4aSampleEntryConfig {
                es_id: 2,
                buffer_size_db: info.maxOutBufBytes,
                max_bitrate: bitrate,
                avg_bitrate: bitrate,
            },
        )
        .map_err(err)?;
        let frame = info.frameLength;
        // Align the encoder's priming delay to a whole packet boundary by
        // starting a little earlier. Discard only the full priming packets.
        let skip = info.nDelay.div_ceil(frame);
        let first = from.frame(rate).ok_or("Audio offset out of range")?;
        let cursor = i64::from(first) - i64::from(skip * frame - info.nDelay);
        Ok(Self {
            audio,
            encoder,
            entry: Some(SampleEntry::Mp4a(entry)),
            rate,
            frame,
            cursor,
            skip,
            written: 0,
            length: length
                .frame(rate)
                .ok_or("Audio duration out of range")?
                .max(1),
            pcm: vec![0; frame as usize * audio.channels as usize],
            packet: vec![0; info.maxOutBufBytes as usize],
        })
    }
    fn until(&mut self, movie: &mut Movie, elapsed: u32) -> Result<(), String> {
        while self.written < self.length
            && u64::from(self.written) * u64::from(SECOND)
                < u64::from(elapsed) * u64::from(self.rate.get())
        {
            let base = self.cursor * i64::from(self.audio.channels);
            for (i, output) in self.pcm.iter_mut().enumerate() {
                let sample = usize::try_from(base + i as i64)
                    .ok()
                    .and_then(|j| self.audio.samples.get(j))
                    .copied()
                    .unwrap_or_default();
                *output = (sample * 32768.).round() as i16;
            }
            let result = self
                .encoder
                .encode(&self.pcm, &mut self.packet)
                .map_err(err)?;
            if result.input_consumed != self.pcm.len() {
                return Err("Incomplete AAC input consumption".into());
            }
            self.cursor += i64::from(self.frame);
            if result.output_size == 0 {
                continue;
            }
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            let duration = self.frame.min(self.length - self.written);
            movie.packet(
                TrackKind::Audio,
                self.entry.take(),
                self.rate,
                duration,
                true,
                &self.packet[..result.output_size],
            )?;
            self.written += duration;
        }
        Ok(())
    }
}

pub(super) fn write(
    preview: &mut Preview,
    path: &Path,
    from: Tick,
    to: Tick,
    fps: u32,
    audio: Option<Audio<'_>>,
    mut render: impl FnMut(Tick, &mut [Color]),
) -> Result<(), String> {
    if !(1..=120).contains(&fps) || from >= to {
        return Err("Video needs a nonempty range and 1 to 120 fps".into());
    }
    let [w, h] = preview.size;
    if [w, h].iter().any(|&x| x < 16 || !x.is_multiple_of(2)) {
        return Err("Video needs even dimensions of at least 16 pixels".into());
    }
    let rate = NonZeroU32::new(fps).unwrap();
    let size = (w as usize, h as usize);
    let mut yuv = YUVBuffer::new(size.0, size.1);
    let config = EncoderConfig::new()
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        .bitrate(BitRate::from_bps(12_000_000))
        .skip_frames(false);
    let mut encoder = Encoder::with_api_config(OpenH264API::from_source(), config).map_err(err)?;
    let length = Tick(to.0 - from.0);
    let mut sound = audio.map(|pcm| Sound::new(pcm, from, length)).transpose()?;
    let mut movie = Movie::create(path)?;
    let mut colors = vec![Color::BLACK; preview.pixels.len()];
    let mut elapsed = 0;
    let mut index = 0;
    while elapsed < length.0 {
        render(Tick(from.0 + elapsed), &mut colors);
        yuv.read_rgba8(RgbaSliceU8::new(preview.frame(&colors)?, size));
        let bits = encoder.encode(&yuv).map_err(err)?;
        let key = matches!(bits.frame_type(), FrameType::IDR | FrameType::I);
        let annex = bits.to_vec();
        let length_size = h264::LengthSize::FourBytes;
        let entry = if index == 0 {
            Some(SampleEntry::Avc1(
                h264::build_avc1_box_from_annexb(
                    &annex,
                    &h264::H264SampleEntryConfig { length_size },
                )
                .map_err(err)?,
            ))
        } else {
            None
        };
        let bytes = h264::annexb_to_length_prefixed(&annex, length_size).map_err(err)?;
        index += 1;
        let end = Tick::from_frame(index, rate).map_or(length.0, |t| t.0.min(length.0));
        movie.packet(
            TrackKind::Video,
            entry,
            NonZeroU32::new(SECOND).unwrap(),
            end - elapsed,
            key,
            &bytes,
        )?;
        if let Some(track) = &mut sound {
            track.until(&mut movie, end)?
        }
        elapsed = end;
    }
    movie.finish()
}
