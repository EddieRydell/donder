use super::*;
use tauri_specta::Event;

pub(super) struct Observed {
    pub revision: String,
    pub change: ExternalChange,
}
impl ProjectUi {
    pub(super) fn reconcile(&mut self, mode: EditorViewMode) -> Result<()> {
        if self.saving {
            return Ok(());
        }
        let Some(root) = self.root.clone() else {
            return Ok(());
        };
        self.files = files::inventory(&root)?;
        if let Some(w) = &mut self.workspace {
            let mut observed = BTreeMap::new();
            let mut reload = vec![];
            for change in w.session().external_conflicts().map_err(msg)? {
                let path = change.path().to_owned();
                if w.buffers().is_empty()
                    && change.source().is_some()
                    && w.session()
                        .document_id(&path)
                        .and_then(|id| w.session().document(id))
                        .is_some_and(|d| !d.dirty())
                {
                    reload.push(path.clone());
                }
                let revision = self
                    .conflicts
                    .get(&path)
                    .filter(|old| old.change.source() == change.source())
                    .map_or_else(token, |o| o.revision.clone());
                observed.insert(path, Observed { change, revision });
            }
            if !reload.is_empty() && w.reload(&reload).is_ok() {
                for p in reload {
                    observed.remove(&p);
                }
            }
            self.conflicts = observed;
        }
        for (path, b) in &mut self.loose {
            let disk = files::read(&root, path)?;
            if disk == b.saved {
                if b.external.take().is_some() {
                    b.revision = token();
                }
                continue;
            }
            if b.external.as_ref() == Some(&disk) {
                continue;
            }
            if !b.dirty()
                && let Some(text) = &disk
            {
                b.text = text.clone();
                b.saved = disk;
                b.external = None;
            } else {
                b.external = Some(disk)
            }
            b.revision = token();
        }
        if self.workspace.is_none() {
            return self.check(mode);
        }
        self.sync_focus();
        self.focus_active(mode)
    }

    pub(super) fn resolve(
        &mut self,
        path: &str,
        action: ConflictResolution,
        mode: EditorViewMode,
    ) -> Result<()> {
        if self.saving {
            return Err("A save is in progress".into());
        }
        if let Some(conflict) = self.conflicts.get(path) {
            let w = self.workspace.as_mut().ok_or("No accepted project")?;
            let revision = w.revision().to_owned();
            let action = match action {
                ConflictResolution::Reload => Resolution::Reload,
                ConflictResolution::KeepWorkingCopy => Resolution::KeepWorkingCopy,
            };
            w.resolve_external(&revision, &conflict.change, action)
                .map_err(msg)?;
            self.conflicts.remove(path);
        } else {
            let disk = files::read(self.directory()?, path)?;
            let b = self.loose.get_mut(path).ok_or("Missing file buffer")?;
            if b.external.as_ref() != Some(&disk) {
                return Err("The conflict changed. Review the latest file.".into());
            }
            if matches!(action, ConflictResolution::Reload) {
                b.text = disk
                    .clone()
                    .ok_or("File deleted. Keep the working copy to recreate it.")?;
            }
            b.saved = disk;
            b.external = None;
            b.revision = token();
            self.invalidate();
        }
        self.save_error = None;
        self.focus_active(mode)
    }
}

pub(super) fn run(app: &AppHandle, auto: Option<&str>) -> Result<AppSnapshot> {
    let host = app.state::<Host>();
    let (root, epoch, job, mut loose) = {
        let mut state = host.lock()?;
        let mode = state.preferences.settings.editor_view_mode;
        let ui = &mut state.project;
        if let Some(epoch) = auto {
            ui.require_epoch(epoch)?;
        }
        if ui.saving {
            return Err("Save already in progress".into());
        }
        ui.check(mode)?;
        if ui
            .loose
            .values()
            .any(|file| file.external.is_some() && file.dirty())
        {
            return Err("Resolve external changes before saving".into());
        }
        let job = ui
            .workspace
            .as_ref()
            .map(|w| w.prepare_save_all())
            .transpose()
            .map_err(msg)?;
        if job.is_none()
            && ui
                .loose
                .iter()
                .any(|(p, b)| p.ends_with(".donder") && b.dirty())
        {
            return Err("Fix project problems before saving".into());
        }
        let root = ui.directory()?.to_owned();
        let loose = ui
            .loose
            .iter()
            .filter(|(_, b)| b.dirty())
            .map(|(path, b)| (path.clone(), b.saved.clone(), b.text.clone()))
            .collect::<Vec<_>>();
        ui.saving = true;
        (root, ui.epoch.clone(), job, loose)
    };
    let _ = crate::AppChanged.emit(app);
    let saved = job.map(|job| job.run());
    let mut written = vec![];
    let mut result = Ok(());
    for (path, saved, text) in loose.drain(..) {
        if let Err(e) = files::write(&root, &path, &text, saved.as_deref()) {
            result = Err(e);
            break;
        }
        written.push((path, text));
    }
    let snapshot = host.edit(|s| {
        let ui = &mut s.project;
        ui.require_epoch(&epoch)?;
        ui.saving = false;
        for (path, text) in written {
            if let Some(b) = ui.loose.get_mut(&path) {
                b.saved = Some(text);
            }
        }
        if let Some(saved) = saved
            && let Some(w) = &mut ui.workspace
            && let Err(e) = w.finish_save(saved)
        {
            result = Err(e.to_string());
        }
        ui.save_error = result.as_ref().err().cloned();
        if result.is_ok() {
            ui.files = files::inventory(&root)?;
        }
        Ok(())
    });
    let _ = crate::AppChanged.emit(app);
    result?;
    snapshot
}
