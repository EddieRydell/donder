//! The thumbnail's x axis is time within a clip. Its y axis is position
//! in target order. Pool small rows by channel so narrow lit runs stay visible.
use crate::{GuiDocumentRequest, Host, Prepared, Result, audio, state_tasks::Workflow};
use donder_machine::Executable;
use donder_model::data::{ClipContent, Duration, Placement};
use donder_runtime::Player;
use donder_values::{Color, Tick};
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Deserialize, Type)]
pub(crate) struct RasterRequest {
    id: usize,
    width: usize,
    height: usize,
}

#[derive(Serialize, Type)]
pub(crate) struct ClipRaster {
    id: usize,
    width: usize,
    height: usize,
    rgba: Vec<u8>,
}

fn sample(
    prepared: &Prepared,
    requests: &[RasterRequest],
    current: impl Fn() -> bool,
) -> Result<Vec<ClipRaster>> {
    let seq = audio::sequence(&prepared.session, prepared.id)?;
    let geometry = prepared.session.project.geometry().map_err(|e| e.message)?;
    let image = Executable::shared(prepared.image.clone())
        .map_err(|e| format!("Invalid executable: {e:?}"))?;
    let mut player = Player::new(image).map_err(|e| format!("Player allocation failed: {e:?}"))?;
    let mut next = 0;
    let entries: Vec<_> = seq
        .clips
        .iter()
        .map(|c| match c.content {
            ClipContent::Effect { .. } => {
                let entry = next;
                next += 1;
                Some(entry)
            }
            ClipContent::Automation { .. } => None,
        })
        .collect();
    let mut rasters = vec![];
    for request in requests {
        let index = request.id.wrapping_sub(1);
        let entry = entries
            .get(index)
            .copied()
            .flatten()
            .ok_or("Unknown effect clip")?;
        let clip = &seq.clips[index];
        let Placement::Timed { start, duration } = clip.placement else {
            return Err("Expected a timed clip".into());
        };
        let from = start.micros();
        let to = Duration(start.0.checked_add(duration.0).ok_or("Invalid clip end")?).micros();
        let target = geometry
            .targets
            .get(clip.target.name().ok_or("Invalid target")?)
            .ok_or("Unknown target")?;
        let pixels: Vec<_> = target.iter().flatten().copied().collect();
        // Bound thumbnail work independently of display scaling and zoom.
        let width = request.width.clamp(1, 128);
        let height = request.height.clamp(1, 200).min(pixels.len().max(1));
        let mut rgba = vec![0; width * height * 4];
        for x in 0..width {
            if !current() {
                return Err("Superseded clip raster request".into());
            }
            let time = from + (to - from) * (2 * x + 1) as u64 / (2 * width) as u64;
            let values = player
                .sample(
                    entry,
                    Tick(time.try_into().map_err(|_| "Clip exceeds player clock")?),
                )
                .ok_or("Missing clip entry")?;
            for y in 0..height {
                let members = &pixels[y * pixels.len() / height..(y + 1) * pixels.len() / height];
                let mut peak = Color::BLACK;
                for &pixel in members {
                    peak = peak.lighten(values.get(pixel).ok_or("Clip pixel outside raster")?);
                }
                let [r, g, b] = peak.0.map(|v| (v.get().unwrap_or(0.) * 255.).round() as u8);
                let at = (y * width + x) * 4;
                rgba[at..at + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
        rasters.push(ClipRaster {
            id: request.id,
            width,
            height,
            rgba,
        });
    }
    Ok(rasters)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn sequence_clip_rasters(
    host: tauri::State<'_, Host>,
    request: GuiDocumentRequest,
    clips: Vec<RasterRequest>,
) -> Result<Vec<ClipRaster>> {
    let prepared = {
        let state = host.lock()?;
        let (workspace, id) = state.document(&request)?;
        state
            .render
            .ready
            .as_ref()
            .filter(|p| p.id == id && crate::playback::same_input(&p.session, workspace.session()))
            .cloned()
            .ok_or("Sequence preview pending")?
    };
    let jobs = host.jobs.clone();
    let data = tauri::async_runtime::spawn_blocking(move || {
        jobs.request(Workflow::Assets, move |ticket| {
            sample(&prepared, &clips, || ticket.current())
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    host.lock()?.document(&request)?;
    Ok(data)
}

#[cfg(test)]
mod tests;
