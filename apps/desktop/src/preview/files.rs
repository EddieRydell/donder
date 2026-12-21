//! Preview exports capture an immutable session and release the editor lock
//! before choosing a destination, compiling or rendering.
use super::*;
use crate::{
    ExportProgress as Progress, GuiDocumentRequest,
    audio::{self, PlaybackRange},
};
use donder_editor::{Preview as Request, PreviewRange};
use donder_machine::Executable;
use donder_preview::{Audio, HD, Preview};
use donder_project_io::assets::Cache;
use donder_runtime::Player;
use donder_values::Tick;
use tauri::ipc::Channel;

#[derive(Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub(crate) enum PreviewExport {
    Frame {
        at_seconds: f64,
    },
    Video {
        frames_per_second: u32,
        range: Option<PlaybackRange>,
    },
}

pub(crate) fn export(session: Arc<ProjectSession>, sequence: Id, request: Request) -> Result<()> {
    render(session, sequence, request, None, |_| {})
}

fn render(
    session: Arc<ProjectSession>,
    sequence: Id,
    request: Request,
    appearance: Option<PreviewAppearance>,
    progress: impl Fn(Progress),
) -> Result<()> {
    let range = request.range().map_err(|e| e.to_string())?;
    let seq = audio::sequence(&session, sequence)?;
    progress(Progress::Preparing);
    let prepared = crate::prepare(session.clone(), sequence)?;
    let image = Executable::shared(prepared.image)
        .map_err(|e| format!("Invalid preview executable: {e:?}"))?;
    let mut player = Player::new(image).map_err(|e| format!("Preview allocation failed: {e:?}"))?;
    let geometry = pixels(&session)?;
    let mut preview = Preview::new(&geometry, HD[0], HD[1])?;
    if let Some(style) = appearance {
        preview.style = style.style();
        preview.camera = style.front(&geometry, HD)?;
    }
    let parent = request
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    match range {
        PreviewRange::Frame(at) => {
            progress(Progress::Rendering {
                completed: 0,
                total: 1,
            });
            preview.png(
                temp.path(),
                &player.render(at).output.iter().collect::<Vec<_>>(),
            )?;
            progress(Progress::Rendering {
                completed: 1,
                total: 1,
            });
        }
        PreviewRange::Video { from, to, fps } => {
            let to = to.unwrap_or(Tick(
                seq.duration
                    .micros()
                    .try_into()
                    .map_err(|_| "Sequence exceeds the player clock")?,
            ));
            if to <= from {
                return Err("Video range is empty".into());
            }
            progress(Progress::PreparingAudio);
            let song = audio::song_path(&session, seq)?
                .map(|p| Cache::default().song(&p).map_err(|e| e.to_string()))
                .transpose()?;
            let audio = song.as_ref().map(|s| Audio {
                sample_rate: s.sample_rate(),
                channels: 1,
                samples: s.samples(),
            });
            let total = (u64::from(to.0 - from.0) * u64::from(fps)).div_ceil(1_000_000) as u32;
            let mut completed = 0_u32;
            preview.mp4(temp.path(), from, to, fps, audio, |tick, colors| {
                for (target, color) in colors.iter_mut().zip(player.render(tick).output.iter()) {
                    *target = color;
                }
                completed += 1;
                if completed == 1 || completed == total || completed.is_multiple_of(10) {
                    progress(Progress::Rendering { completed, total });
                }
            })?;
        }
    }
    progress(Progress::Saving);
    temp.persist(&request.output).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn export_preview_file(
    host: tauri::State<'_, Host>,
    request: GuiDocumentRequest,
    appearance: PreviewAppearance,
    format: PreviewExport,
    progress: Channel<Progress>,
) -> Result<Option<String>> {
    appearance.validate()?;
    let (session, id) = {
        let state = host.lock()?;
        let (workspace, id) = state.document(&request)?;
        (workspace.snapshot(), id)
    };
    let (extension, at, from, to, fps) = match format {
        PreviewExport::Frame { at_seconds } => ("png", Some(at_seconds), None, None, None),
        PreviewExport::Video {
            frames_per_second,
            range,
        } => (
            "mp4",
            None,
            range.map(|r| r.start_seconds),
            range.map(|r| r.end_seconds),
            Some(frames_per_second),
        ),
    };
    let Some(path) = rfd::AsyncFileDialog::new()
        .set_file_name(format!("{}.{extension}", request.object_key))
        .add_filter("Preview", &[extension])
        .save_file()
        .await
    else {
        return Ok(None);
    };
    let output = path.path().to_path_buf();
    let saved = output.to_string_lossy().into_owned();
    tauri::async_runtime::spawn_blocking(move || {
        render(
            session,
            id,
            Request {
                output,
                at,
                from,
                to,
                fps,
            },
            Some(appearance),
            |event| {
                let _ = progress.send(event);
            },
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(Some(saved))
}
