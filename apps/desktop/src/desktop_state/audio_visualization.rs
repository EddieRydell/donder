//! Cached waveform and multi-resolution spectrogram pyramids for the open sequence's audio.

use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

use donder_editor::dto::{GuiDocumentRequest, SequenceAudioVisualization};

use super::{DesktopState, lock_unpoisoned};

/// Keep a few recently opened songs warm so switching sequence tabs is instant.
const MAX_CACHED_TRACKS: usize = 3;

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    path: String,
    modified: Option<SystemTime>,
    len: u64,
}

struct CachedVisualization {
    stamp: FileStamp,
    duration_seconds: f64,
    waveform_token: String,
    waveform_bytes: Arc<[u8]>,
    spectrogram_token: Option<String>,
    spectrogram_bytes: Option<Arc<[u8]>>,
    last_used: u64,
}

#[derive(Default)]
pub(super) struct AudioVisualizationCache {
    entries: Vec<CachedVisualization>,
    next_id: u64,
    tick: u64,
}

impl AudioVisualizationCache {
    fn next_token(&mut self, kind: &str) -> String {
        self.next_id += 1;
        // Avoid `/` so Tauri's `convertFileSrc` does not percent-encode the path token.
        format!("audio-viz-{kind}-{}", self.next_id)
    }

    fn bytes_for_token(&self, token: &str) -> Option<Vec<u8>> {
        for entry in &self.entries {
            if entry.waveform_token == token {
                return Some(entry.waveform_bytes.to_vec());
            }
            if entry.spectrogram_token.as_deref() == Some(token) {
                return entry.spectrogram_bytes.as_ref().map(|bytes| bytes.to_vec());
            }
        }
        None
    }

    fn evict_if_needed(&mut self) {
        while self.entries.len() > MAX_CACHED_TRACKS {
            if let Some((index, _)) = self
                .entries
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.last_used)
            {
                self.entries.remove(index);
            } else {
                break;
            }
        }
    }
}

fn file_stamp(path: &str) -> Result<FileStamp, String> {
    let meta =
        fs_err::metadata(path).map_err(|error| format!("Audio file unavailable: {error}"))?;
    Ok(FileStamp {
        path: path.to_string(),
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

impl DesktopState {
    /// Decode and/or build cached waveform and optional spectrogram pyramids for a sequence's audio.
    pub(crate) fn sequence_audio_visualization(
        &self,
        request: &GuiDocumentRequest,
        include_spectrogram: bool,
    ) -> Result<SequenceAudioVisualization, String> {
        let audio = self
            .resolve_sequence_audio(request)
            .ok_or("Sequence has no audio file.")?;
        if !audio.exists {
            return Err(format!("Audio file not found: {}", audio.resolved_path));
        }
        let stamp = file_stamp(&audio.resolved_path)?;

        // Fast path: check cache without holding the lock across decode or FFT work.
        let cached_waveform = {
            let mut cache = lock_unpoisoned(&self.audio_visualization);
            cache.tick += 1;
            let tick = cache.tick;
            if let Some(entry) = cache.entries.iter_mut().find(|e| e.stamp == stamp) {
                entry.last_used = tick;
                if !include_spectrogram || entry.spectrogram_token.is_some() {
                    return Ok(SequenceAudioVisualization {
                        duration_seconds: entry.duration_seconds,
                        waveform_token: entry.waveform_token.clone(),
                        spectrogram_token: if include_spectrogram {
                            entry.spectrogram_token.clone()
                        } else {
                            None
                        },
                    });
                }
                Some((entry.duration_seconds, entry.waveform_token.clone()))
            } else {
                None
            }
        };

        if let Some((duration_seconds, waveform_token)) = cached_waveform {
            let bytes: Arc<[u8]> = {
                let decoded = donder_audio_analysis::decode_audio(Path::new(&audio.resolved_path))
                    .map_err(|error| error.to_string())?;
                let sample_rate = decoded.sample_rate;
                let mono = decoded.mono_f32();
                drop(decoded);
                let spectrogram =
                    donder_audio_analysis::build_spectrogram_pyramid(&mono, sample_rate)
                        .map_err(|error| error.to_string())?;
                Arc::from(spectrogram.bytes)
            };
            let result = {
                let mut cache = lock_unpoisoned(&self.audio_visualization);
                let token = cache.next_token("spc");
                if let Some(entry) = cache.entries.iter_mut().find(|e| e.stamp == stamp) {
                    entry.spectrogram_token = Some(token.clone());
                    entry.spectrogram_bytes = Some(bytes);
                    SequenceAudioVisualization {
                        duration_seconds: entry.duration_seconds,
                        waveform_token: entry.waveform_token.clone(),
                        spectrogram_token: Some(token),
                    }
                } else {
                    SequenceAudioVisualization {
                        duration_seconds,
                        waveform_token,
                        spectrogram_token: None,
                    }
                }
            };
            crate::memory::reclaim_allocator_memory();
            return Ok(result);
        }

        // Cold path: decode once via symphonia and build waveform (+ optional spectrogram).
        // Drop decoded PCM immediately after building the compact pyramids so
        // multi-minute tracks do not retain tens of megabytes of raw samples.
        let (duration_seconds, waveform_bytes, spectrogram_bytes) = {
            let decoded = donder_audio_analysis::decode_audio(Path::new(&audio.resolved_path))
                .map_err(|error| error.to_string())?;
            let sample_rate = decoded.sample_rate;
            let mono = decoded.mono_f32();
            drop(decoded);
            let waveform = donder_audio_analysis::build_waveform_pyramid(&mono, sample_rate);
            let duration_seconds = waveform.duration_seconds;
            let waveform_bytes: Arc<[u8]> = Arc::from(waveform.bytes);
            let spectrogram_bytes: Option<Arc<[u8]>> = if include_spectrogram {
                let spectrogram =
                    donder_audio_analysis::build_spectrogram_pyramid(&mono, sample_rate)
                        .map_err(|error| error.to_string())?;
                Some(Arc::from(spectrogram.bytes))
            } else {
                None
            };
            (duration_seconds, waveform_bytes, spectrogram_bytes)
        };

        let result = {
            let mut cache = lock_unpoisoned(&self.audio_visualization);
            cache.tick += 1;
            let tick = cache.tick;
            let waveform_token = cache.next_token("wav");
            let spectrogram_token = spectrogram_bytes.as_ref().map(|_| cache.next_token("spc"));

            cache.entries.retain(|entry| entry.stamp.path != stamp.path);
            cache.entries.push(CachedVisualization {
                stamp,
                duration_seconds,
                waveform_token: waveform_token.clone(),
                waveform_bytes,
                spectrogram_token: spectrogram_token.clone(),
                spectrogram_bytes,
                last_used: tick,
            });
            cache.evict_if_needed();

            SequenceAudioVisualization {
                duration_seconds,
                waveform_token,
                spectrogram_token,
            }
        };
        crate::memory::reclaim_allocator_memory();
        Ok(result)
    }

    pub(crate) fn audio_visualization_bytes(&self, token: &str) -> Option<Vec<u8>> {
        lock_unpoisoned(&self.audio_visualization).bytes_for_token(token)
    }
}
