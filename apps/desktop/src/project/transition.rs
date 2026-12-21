use super::*;
#[derive(Deserialize, Type)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum WorkspaceTransition {
    OpenProject {
        path: String,
    },
    CreateProject {
        parent_path: String,
        directory_name: String,
        initial_color: String,
    },
    ImportProject {
        parent_path: String,
        directory_name: String,
        initial_color: String,
        profile_path: String,
    },
    CopyProject {
        parent_path: String,
        directory_name: String,
    },
    ReloadProject,
    ReloadFile {
        path: String,
    },
    CloseFile {
        path: String,
    },
    CloseApplication,
}
fn color(hex: &str) -> Result<[u8; 3]> {
    let hex = hex.strip_prefix('#').ok_or("Expected a hex color")?;
    if hex.len() != 6 || !hex.is_ascii() {
        return Err("Expected six hex digits".into());
    }
    let mut rgb = [0; 3];
    for (i, v) in rgb.iter_mut().enumerate() {
        *v = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(msg)?
    }
    Ok(rgb)
}
/// Publish only a complete project. Failed conversion leaves the proposed
/// destination untouched and drops the private temporary folder.
fn create(parent: &str, name: &str, project: New<'_>) -> Result<PathBuf> {
    let parent = fs_err::canonicalize(parent).map_err(msg)?;
    let dest = files::checked(&parent, &files::child("", name)?)?;
    if dest.try_exists().map_err(msg)? {
        return Err("A file or folder already has that name".into());
    }
    if let New::Copy(from) = &project
        && parent.starts_with(from)
    {
        return Err("Copy outside the source project".into());
    }
    let temp = tempfile::tempdir_in(&parent).map_err(msg)?;
    let root = temp.path().join("project");
    match project {
        New::Create(rgb, profile) => {
            donder_project_io::create(&root, rgb).map_err(msg)?;
            if let Some(folder) = profile {
                let mut s = donder_project_io::load(&root).map_err(|e| format!("{e:?}"))?;
                let report =
                    donder_import::profile(&mut s, folder, &donder_import::Options::default())
                        .map_err(msg)?;
                s.save().map_err(msg)?;
                files::write(
                    &fs_err::canonicalize(&root).map_err(msg)?,
                    "import-report.txt",
                    &report.to_string(),
                    None,
                )?;
            }
        }
        New::Copy(from) => {
            fs_err::create_dir(&root).map_err(msg)?;
            for (relative, dir) in files::inventory(from)? {
                let dst = root.join(&relative);
                if dir {
                    fs_err::create_dir_all(dst).map_err(msg)?
                } else {
                    fs_err::copy(files::checked(from, &relative)?, &dst).map_err(msg)?;
                }
            }
        }
    }
    fs_err::rename(&root, &dest).map_err(msg)?;
    Ok(dest)
}
enum New<'a> {
    Create([u8; 3], Option<&'a Path>),
    Copy(&'a Path),
}

impl ProjectUi {
    pub(super) fn file_transition(
        &mut self,
        path: &str,
        close: bool,
        mode: EditorViewMode,
    ) -> Result<()> {
        let index = self
            .view
            .tabs
            .iter()
            .position(|p| p == path)
            .ok_or("No such tab")?;
        if self.conflicts.contains_key(path) {
            self.resolve(path, ConflictResolution::Reload, mode)?;
        } else if let Some(w) = &mut self.workspace
            && w.session().document_id(path).is_some()
        {
            if !close
                || w.buffers().contains_key(path)
                || w.session()
                    .document_id(path)
                    .and_then(|id| w.session().document(id))
                    .is_some_and(|d| d.dirty())
            {
                let disk = w.session().observe_document(path).map_err(msg)?;
                let revision = w.revision().to_owned();
                w.resolve_external(&revision, &disk, Resolution::Reload)
                    .map_err(msg)?;
                self.pending_tokens.remove(path);
            }
        } else if close {
            self.loose.remove(path);
        } else {
            let refreshed = self.read_loose(path)?;
            self.loose.insert(path.into(), refreshed);
            self.invalidate();
        }
        if close {
            self.view.tabs.remove(index);
            if self.view.active.as_deref() == Some(path) {
                self.view.active = self
                    .view
                    .tabs
                    .get(index)
                    .or_else(|| self.view.tabs.last())
                    .cloned();
            }
            self.invalidate();
        }
        self.focus_active(mode)
    }
}

pub(super) fn run(
    app: &AppHandle,
    request: WorkspaceTransition,
    epoch: &str,
    revision: &str,
    discard: bool,
) -> Result<AppSnapshot> {
    use WorkspaceTransition::*;
    let host = app.state::<Host>();
    let checked = |ui: &ProjectUi| -> Result<()> {
        ui.require_epoch(epoch)?;
        if ui.revision() != revision {
            return Err("The project changed. Try again.".into());
        }
        if ui.saving {
            return Err("Wait for the current save to finish".into());
        }
        Ok(())
    };
    let (prefs, source) = {
        let state = host.lock()?;
        let ui = &state.project;
        checked(ui)?;
        let pending = ui.pending();
        let dirty = match &request {
            CloseFile { path } | ReloadFile { path } => pending.contains(path),
            _ => !pending.is_empty(),
        };
        if dirty && !discard {
            return Err("Save or discard unsaved changes before continuing".into());
        }
        let mut prefs = state.preferences.clone();
        ui.remember(&mut prefs);
        (prefs, ui.root.clone())
    };
    if let CloseFile { path } | ReloadFile { path } = &request {
        let close = matches!(request, CloseFile { .. });
        return with_preferences(&host, |ui, p| {
            checked(ui)?;
            ui.file_transition(path, close, p.settings.editor_view_mode)
        });
    }
    if matches!(request, CloseApplication) {
        host.jobs
            .request(Workflow::Preferences, move |_| prefs.save())?;
        let state = host.lock()?;
        checked(&state.project)?;
        let snapshot = state.snapshot()?;
        drop(state);
        app.exit(0);
        return Ok(snapshot);
    }
    let path = match request {
        OpenProject { path } => PathBuf::from(path),
        CreateProject {
            parent_path,
            directory_name,
            initial_color,
        } => create(
            &parent_path,
            &directory_name,
            New::Create(color(&initial_color)?, None),
        )?,
        ImportProject {
            parent_path,
            directory_name,
            initial_color,
            profile_path,
        } => create(
            &parent_path,
            &directory_name,
            New::Create(color(&initial_color)?, Some(Path::new(&profile_path))),
        )?,
        CopyProject {
            parent_path,
            directory_name,
        } => create(
            &parent_path,
            &directory_name,
            New::Copy(source.as_deref().ok_or("Open a project first")?),
        )?,
        ReloadProject => source.ok_or("Open a project first")?,
        _ => unreachable!(),
    };
    let next = ProjectUi::open(&path, &prefs)?;
    with_preferences(&host, |ui, p| {
        checked(ui)?;
        host.jobs.cancel(Workflow::Documents);
        host.jobs.cancel(Workflow::Save);
        ui.remember(p);
        *ui = next;
        Ok(())
    })
}
