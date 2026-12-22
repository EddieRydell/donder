use crate::desktop_state::DesktopState;
use donder_project_io::{PROJECT_ROOT_FILE, validate_relative_path};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::State;

#[derive(Default)]
pub(crate) struct CloudDownload(Mutex<Option<tempfile::TempDir>>);

const CHUNK: usize = 256 * 1024;

fn inside(root: &Path, path: &str) -> Result<PathBuf, String> {
    validate_relative_path(path)?;
    let mut current = root.to_owned();
    for part in path.split('/') {
        current.push(part);
        match fs_err::symlink_metadata(&current) {
            Ok(meta) if meta.is_symlink() => {
                return Err("Project links cannot be transferred.".into());
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error.to_string());
            }
            _ => {}
        }
    }
    Ok(current)
}

/// Read a chunk of a saved file from the current desktop workspace for a cloud copy. An empty result marks EOF.
#[tauri::command]
#[specta::specta]
pub(crate) fn read_cloud_chunk(
    state: State<'_, DesktopState>,
    project_epoch: u32,
    path: String,
    offset: u32,
) -> Result<Vec<u8>, String> {
    let snapshot = state.snapshot();
    if snapshot.project_epoch != project_epoch
        || !snapshot
            .project_entries
            .iter()
            .any(|entry| entry.path == path)
    {
        return Err("The project changed. Restart the transfer.".into());
    }
    let root = snapshot.project_root.ok_or("Open a project first.")?;
    let mut file =
        fs_err::File::open(inside(Path::new(&root), &path)?).map_err(|e| e.to_string())?;
    file.seek(SeekFrom::Start(offset.into()))
        .map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    file.take(CHUNK as u64)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    Ok(data)
}

/// Choose a parent directory for a new local cloud copy. Never overwrite the user's working folder.
#[tauri::command]
#[specta::specta]
pub(crate) fn begin_cloud_download(
    state: State<'_, CloudDownload>,
    name: String,
) -> Result<bool, String> {
    let Some(parent) = rfd::FileDialog::new()
        .set_title("Choose where to download this project")
        .pick_folder()
    else {
        return Ok(false);
    };
    let title: String = name
        .chars()
        .take(64)
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut slot = state.0.lock().map_err(|e| e.to_string())?;
    if slot.is_some() {
        return Err("Finish the current transfer first.".into());
    }
    *slot = Some(
        tempfile::Builder::new()
            .prefix(&format!("{title}-"))
            .tempdir_in(parent)
            .map_err(|e| e.to_string())?,
    );
    Ok(true)
}

/// Write a project file in order to the new download folder. Use null bytes for an empty directory.
#[tauri::command]
#[specta::specta]
pub(crate) fn write_cloud_chunk(
    state: State<'_, CloudDownload>,
    path: String,
    offset: u32,
    bytes: Option<Vec<u8>>,
) -> Result<(), String> {
    let slot = state.0.lock().map_err(|e| e.to_string())?;
    let root = slot.as_ref().ok_or("No active download.")?.path();
    let destination = inside(root, &path)?;
    let Some(data) = bytes else {
        return fs_err::create_dir_all(destination).map_err(|e| e.to_string());
    };
    if data.len() > CHUNK {
        return Err("Cloud file chunk is too large.".into());
    }
    fs_err::create_dir_all(destination.parent().ok_or("Missing parent.")?)
        .map_err(|e| e.to_string())?;
    let mut file = fs_err::OpenOptions::new()
        .append(true)
        .create_new(offset == 0)
        .open(destination)
        .map_err(|e| e.to_string())?;
    if file.metadata().map_err(|e| e.to_string())?.len() != u64::from(offset) {
        return Err("Out of order file transfer.".into());
    }
    file.write_all(&data).map_err(|e| e.to_string())
}

/// Keep the downloaded project and return its local entrypoint, or discard an incomplete transfer.
#[tauri::command]
#[specta::specta]
pub(crate) fn finish_cloud_download(
    state: State<'_, CloudDownload>,
    keep: bool,
) -> Result<Option<String>, String> {
    let mut slot = state.0.lock().map_err(|e| e.to_string())?;
    let Some(dir) = slot.take() else {
        return Err("No active download.".into());
    };
    if !keep {
        return Ok(None);
    }
    let entry = dir.path().join(PROJECT_ROOT_FILE);
    if !entry.is_file() {
        return Err("The download has no project entrypoint.".into());
    }
    let path = entry.to_str().ok_or("Choose a UTF-8 path.")?.to_owned();
    let _ = dir.keep();
    Ok(Some(path))
}
