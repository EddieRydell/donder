use super::*;
use donder_editor::dto::{AudioCurveSettings, SequenceCurvePoint};
use donder_model::data::{Duration, Placement};

#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BeatDetection {
    beats_seconds: Vec<f32>,
    downbeats_seconds: Vec<f32>,
}

async fn analyze<T: Send + 'static>(
    host: &Host,
    request: GuiDocumentRequest,
    work: impl FnOnce(&mut Cache, PathBuf, &Sequence) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (session, id) = capture(host, &request)?;
    let cache = host.assets.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let seq = sequence(&session, id)?;
        let path = song_path(&session, seq)?.ok_or("Recording unavailable")?;
        let mut cache = cache.lock().map_err(|e| e.to_string())?;
        work(&mut cache, path, seq)
    })
    .await
    .map_err(|e| e.to_string())??;
    host.lock()?.document(&request)?;
    Ok(result)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn detect_sequence_beats(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
) -> Result<BeatDetection> {
    analyze(&host, request, |cache, path, _| {
        let beats = cache.beats(&path).map_err(|e| e.to_string())?;
        Ok(BeatDetection {
            beats_seconds: beats.beats.clone(),
            downbeats_seconds: beats.downbeats.clone(),
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn preview_audio_curve(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    settings: AudioCurveSettings,
    id: Option<usize>,
) -> Result<Vec<SequenceCurvePoint>> {
    analyze(&host, request, move |cache, path, seq| {
        let (start, duration) = if let Some(id) = id {
            let clip = seq.clips.get(id.wrapping_sub(1)).ok_or("Unknown clip")?;
            let Placement::Timed { start, duration } = clip.placement else {
                return Err("Expected timed clip".into());
            };
            (start, duration)
        } else {
            (Duration(0), seq.duration)
        };
        let curve = settings.curve().map_err(|e| e.to_string())?;
        Ok(cache
            .follow(&path, &curve, start, duration)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(time, value)| SequenceCurvePoint { time, value })
            .collect())
    })
    .await
}
