/// Ask the user to choose a project. Desktop returns a file path for requestTransition. The browser opens a folder directly.
#[tauri::command]
#[specta::specta]
pub(crate) fn open_project_dialog() -> Option<String> {
    let path = rfd::FileDialog::new()
        .add_filter("Donder project", &["donder"])
        .set_file_name(donder_project_io::PROJECT_ROOT_FILE)
        .pick_file()?;
    path.to_str().map(ToString::to_string)
}

/// Ask the user where to create a project. Returns the parent folder path or null on cancellation.
#[tauri::command]
#[specta::specta]
pub(crate) fn choose_new_project_parent_directory() -> Option<String> {
    rfd::FileDialog::new()
        .pick_folder()
        .and_then(|path| path.to_str().map(ToString::to_string))
}

/// Pick an xLights or Vixen folder. Returns the folder and its sequence paths. For importProject pass sequenceFiles null for all, [] for setup only, or the desired paths.
#[tauri::command]
#[specta::specta]
pub(crate) fn choose_profile_directory() -> Result<Option<(String, Vec<String>)>, String> {
    let Some(path) = rfd::FileDialog::new()
        .set_title("Choose the xLights show folder or Vixen profile folder")
        .pick_folder()
    else {
        return Ok(None);
    };
    let folder = path.to_str().ok_or("Choose a folder with a UTF-8 path.")?;
    let paths = donder_import::sequence_paths(camino::Utf8Path::new(folder))
        .map_err(|error| error.to_string())?;
    Ok(Some((folder.to_owned(), paths)))
}
