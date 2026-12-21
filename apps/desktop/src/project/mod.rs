//! Desktop project lifecycle. The editor Workspace is the only accepted
//! project and history. Loose text buffers also work before initial admission.
use crate::{
    AppSnapshot, Host, Result,
    persistence::{AppSettings, EditorViewMode, Preferences, ProjectView, ViewStateChange},
    state_tasks::Workflow,
};
use donder_editor::{Focus, Workspace, dto::Reference};
use donder_project_io::{
    Diagnostics, ExternalChange, ProjectSession, ROOT, Resolution, State as DocState,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::{AppHandle, Manager, State};
use tauri_specta::Event;

mod files;
mod paths;
mod save;
mod search;
mod snapshot;
mod transition;
use paths::{WorkspacePathChange, WorkspacePathChangePlan};
use search::{ProjectSearchRequest, ProjectSearchResponse};
pub(crate) use snapshot::ProjectSnapshot;
use transition::WorkspaceTransition;

fn msg(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn token() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The same generation remains valid while background admission switches
/// the source from a pending buffer to an accepted document.
struct TextGeneration {
    token: String,
    accepted: Option<u64>,
}
struct Loose {
    text: String,
    saved: Option<String>,
    external: Option<Option<String>>,
    revision: String,
}
impl Loose {
    fn dirty(&self) -> bool {
        self.saved.as_deref() != Some(self.text.as_str())
    }
}

pub(crate) struct ProjectUi {
    pub(crate) workspace: Option<Workspace>,
    root: Option<PathBuf>,
    epoch: String,
    revision: String,
    view: ProjectView,
    files: BTreeMap<String, bool>,
    loose: BTreeMap<String, Loose>,
    conflicts: BTreeMap<String, save::Observed>,
    pending_tokens: BTreeMap<String, TextGeneration>,
    diagnostics: Diagnostics,
    status: String,
    deletion: Option<paths::Reviewed>,
    saving: bool,
    save_error: Option<String>,
}
impl Default for ProjectUi {
    fn default() -> Self {
        Self {
            workspace: None,
            root: None,
            epoch: token(),
            revision: token(),
            view: ProjectView::default(),
            files: BTreeMap::new(),
            loose: BTreeMap::new(),
            conflicts: BTreeMap::new(),
            pending_tokens: BTreeMap::new(),
            diagnostics: vec![],
            status: String::new(),
            deletion: None,
            saving: false,
            save_error: None,
        }
    }
}
impl ProjectUi {
    pub(crate) fn set_status(&mut self, msg: String) {
        self.status = msg;
    }
    pub(crate) fn epoch(&self) -> &str {
        &self.epoch
    }
    pub(crate) fn revision(&self) -> &str {
        self.workspace
            .as_ref()
            .map_or(&self.revision, Workspace::revision)
    }
    pub(crate) fn active_file(&self) -> Option<&str> {
        self.view.active.as_deref()
    }
    pub(crate) fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }
    fn directory(&self) -> Result<&Path> {
        self.root().ok_or_else(|| "Open a project first".into())
    }
    fn require_epoch(&self, epoch: &str) -> Result<()> {
        if self.epoch() != epoch {
            return Err("The project changed".into());
        }
        Ok(())
    }
    fn remember(&self, p: &mut Preferences) {
        if let Some(root) = self.root() {
            p.remember(root, &self.view)
        }
    }
    fn invalidate(&mut self) {
        if let Some(w) = &mut self.workspace {
            w.invalidate()
        } else {
            self.revision = token()
        }
    }
    pub(crate) fn open(input: &Path, p: &Preferences) -> Result<Self> {
        let folder = if input.file_name().is_some_and(|name| name == ROOT) {
            input.parent().ok_or("No project directory")?
        } else {
            input
        };
        let root = fs_err::canonicalize(folder).map_err(msg)?;
        if !files::checked(&root, ROOT)?.is_file() {
            return Err(format!("No {ROOT} in {}", root.display()));
        }
        let mut ui = Self {
            root: Some(root.clone()),
            files: files::inventory(&root)?,
            ..Self::default()
        };
        match donder_project_io::load(&root) {
            Ok(s) => ui.workspace = Some(Workspace::new(s)),
            Err(ds) => ui.diagnostics = ds,
        }
        if let Some(view) = p.restore(&root) {
            ui.view = view.clone();
        } else {
            ui.view.tabs.push(ROOT.into());
            ui.view.active = Some(ROOT.into())
        }
        ui.view
            .tabs
            .retain(|path| ui.files.get(path) == Some(&false));
        if !ui
            .view
            .active
            .as_ref()
            .is_some_and(|path| ui.view.tabs.contains(path))
        {
            ui.view.active = ui.view.tabs.first().cloned()
        }
        if ui.workspace.is_none() {
            let bad = ui
                .diagnostics
                .iter()
                .map(|d| &d.path)
                .find(|path| ui.files.get(*path) == Some(&false))
                .map_or(ROOT, String::as_str);
            ui.view.active = Some(bad.into());
        }
        if let Some(path) = ui.view.active.clone() {
            ui.open_file(&path, None, p.settings.editor_view_mode)?
        }
        Ok(ui)
    }

    fn read_loose(&self, path: &str) -> Result<Loose> {
        let text =
            files::read(self.directory()?, path)?.ok_or("The selected file no longer exists")?;
        if text.contains('\0') {
            return Err("This file contains binary data".into());
        }
        Ok(Loose {
            saved: Some(text.clone()),
            text,
            revision: token(),
            external: None,
        })
    }
    fn loose_file(&mut self, path: &str) -> Result<()> {
        if !self.loose.contains_key(path) {
            self.loose.insert(path.into(), self.read_loose(path)?);
        }
        Ok(())
    }
    fn open_file(&mut self, path: &str, object: Option<&str>, mode: EditorViewMode) -> Result<()> {
        files::validate(path)?;
        let tracked = self
            .workspace
            .as_ref()
            .is_some_and(|w| w.session().document_id(path).is_some());
        if !tracked {
            self.loose_file(path)?
        }
        if let Some(w) = &mut self.workspace {
            let s = w.session();
            let doc = s.document_id(path).and_then(|id| s.document(id));
            let selected = object.or_else(|| self.view.selected.get(path).map(String::as_str));
            let id = if mode == EditorViewMode::Gui
                && w.buffers().is_empty()
                && !self.conflicts.contains_key(path)
            {
                doc.filter(|d| d.state != DocState::Script).and_then(|d| {
                    selected
                        .and_then(|key| s.find_address(path, key))
                        .or_else(|| d.declarations.first().copied())
                })
            } else {
                None
            };
            if let Some(request) = object
                && id.is_none_or(|i| s.project.names[&i] != request)
            {
                return Err("The declaration is no longer available".into());
            }
            if let Some(id) = id {
                self.view
                    .selected
                    .insert(path.into(), s.project.names[&id].clone());
            }
            if w.focus().object != id
                && w.set_focus(Focus {
                    object: id,
                    ..Focus::default()
                })
                .is_err()
            {
                // Failed deferred demand remains accessible through the text editor.
                w.set_focus(Focus::default()).map_err(msg)?;
            }
        }
        if !self.view.tabs.iter().any(|tab| tab == path) {
            self.view.tabs.push(path.into())
        }
        if self.view.active.as_deref() != Some(path) {
            self.view.active = Some(path.into());
            self.invalidate()
        }
        Ok(())
    }
    fn focus_active(&mut self, mode: EditorViewMode) -> Result<()> {
        if let Some(path) = self.view.active.clone() {
            self.open_file(&path, None, mode)
        } else if let Some(w) = &mut self.workspace {
            w.set_focus(Focus::default()).map_err(msg)
        } else {
            Ok(())
        }
    }
    pub(crate) fn sync_focus(&mut self) {
        let Some(w) = &self.workspace else { return };
        let s = w.session();
        self.view
            .tabs
            .retain(|p| s.document_id(p).is_some() || self.loose.contains_key(p));
        if let Some(id) = w.focus().object
            && let Some(doc) = s.owner(id).and_then(|d| s.document(d))
        {
            let path = doc.path.clone();
            self.view
                .selected
                .insert(path.clone(), s.project.names[&id].clone());
            if !self.view.tabs.contains(&path) {
                self.view.tabs.push(path.clone())
            }
            self.view.active = Some(path)
        } else if self
            .view
            .active
            .as_ref()
            .is_some_and(|p| !self.view.tabs.contains(p))
        {
            self.view.active = self.view.tabs.first().cloned();
        }
    }
    fn document_revision(&self, path: &str) -> Result<String> {
        if let Some(c) = self.conflicts.get(path) {
            return Ok(c.revision.clone());
        }
        if let Some(w) = &self.workspace
            && let Some(id) = w.session().document_id(path)
            && let Some(d) = w.session().document(id)
        {
            if let Some(generation) = self.pending_tokens.get(path)
                && (w.buffers().contains_key(path)
                    || (d.dirty() && generation.accepted == Some(d.revision())))
            {
                return Ok(generation.token.clone());
            }
            return Ok(d.revision().to_string());
        }
        self.loose
            .get(path)
            .map(|b| b.revision.clone())
            .ok_or_else(|| format!("No open document <{path}>"))
    }
    fn text(&self, path: &str) -> Result<String> {
        if let Some(w) = &self.workspace {
            if let Some(b) = w.buffers().get(path) {
                return Ok(b.clone());
            }
            if let Some(id) = w.session().document_id(path) {
                return w.session().text(id).map_err(msg);
            }
        }
        self.loose
            .get(path)
            .map(|b| b.text.clone())
            .ok_or_else(|| format!("No open document <{path}>"))
    }
    fn update_text(&mut self, path: &str, revision: &str, text: String) -> Result<()> {
        if self.document_revision(path)? != revision {
            return Err("Outdated text edit".into());
        }
        if let Some(w) = &mut self.workspace
            && w.session().document_id(path).is_some()
        {
            w.buffer(path.into(), Some(text)).map_err(msg)?;
            if let Some(c) = self.conflicts.get_mut(path) {
                c.revision = token();
            }
            self.pending_tokens.insert(
                path.into(),
                TextGeneration {
                    token: token(),
                    accepted: None,
                },
            );
        } else {
            let b = self.loose.get_mut(path).ok_or("Missing file buffer")?;
            b.text = text;
            b.revision = token();
            self.invalidate();
        }
        Ok(())
    }

    fn check(&mut self, mode: EditorViewMode) -> Result<()> {
        if let Some(w) = &mut self.workspace {
            if w.buffers().is_empty() || w.apply_text().is_err() {
                return Ok(());
            }
            self.pending_tokens.retain(|path, generation| {
                let Some(d) = w
                    .session()
                    .document_id(path)
                    .and_then(|id| w.session().document(id))
                else {
                    return false;
                };
                let accepted = *generation.accepted.get_or_insert(d.revision());
                d.dirty() && accepted == d.revision()
            });
        } else if let Some(root) = &self.root {
            let edits = self
                .loose
                .iter()
                .filter(|(path, b)| path.ends_with(".donder") && b.dirty())
                .map(|(p, b)| (p.clone(), (b.saved.clone(), b.text.clone())))
                .collect();
            match donder_project_io::recover(root, &edits) {
                Ok(s) => {
                    self.loose.retain(|path, b| {
                        let Some(d) = s.document_id(path).and_then(|id| s.document(id)) else {
                            return true;
                        };
                        if d.dirty() {
                            self.pending_tokens.insert(
                                path.clone(),
                                TextGeneration {
                                    token: b.revision.clone(),
                                    accepted: Some(d.revision()),
                                },
                            );
                        }
                        false
                    });
                    self.workspace = Some(Workspace::new(s));
                    self.diagnostics.clear();
                }
                Err(ds) => {
                    self.diagnostics = ds;
                    return Ok(());
                }
            }
        }
        self.focus_active(mode)
    }
    fn include(&mut self, path: &str) -> Result<()> {
        if self
            .loose
            .iter()
            .any(|(p, b)| p.ends_with(".donder") && b.dirty())
        {
            return Err("Save loose documents before adding imports".into());
        }
        let w = self
            .workspace
            .as_mut()
            .ok_or("Fix project errors before including documents")?;
        w.include_document(path).map_err(msg)?;
        self.loose
            .retain(|p, _| w.session().document_id(p).is_none());
        Ok(())
    }
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentText {
    pub text: String,
    pub document_revision: String,
}
#[derive(Clone, Copy, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) enum ConflictResolution {
    Reload,
    KeepWorkingCopy,
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(run)
        .await
        .map_err(msg)?
}
fn with_preferences(
    host: &Host,
    edit: impl FnOnce(&mut ProjectUi, &mut Preferences) -> Result<()>,
) -> Result<AppSnapshot> {
    let mut prefs = None;
    let snapshot = host.edit(|state| {
        edit(&mut state.project, &mut state.preferences)?;
        state.project.remember(&mut state.preferences);
        prefs = Some(state.preferences.clone());
        Ok(())
    })?;
    let app = host.app.clone();
    host.jobs.submit_after(
        Workflow::Preferences,
        Duration::from_millis(150),
        move |ticket| {
            if ticket.current()
                && let Some(prefs) = prefs
                && let Err(e) = prefs.save()
            {
                let _ = app.state::<Host>().edit(|s| {
                    s.project.status = e;
                    Ok(())
                });
                let _ = crate::AppChanged.emit(&app);
            }
        },
    )?;
    Ok(snapshot)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn open_file(app: AppHandle, path: String) -> Result<AppSnapshot> {
    blocking(move || {
        with_preferences(&app.state::<Host>(), |ui, p| {
            ui.open_file(&path, None, p.settings.editor_view_mode)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn open_object(app: AppHandle, source: Reference) -> Result<AppSnapshot> {
    blocking(move || {
        with_preferences(&app.state::<Host>(), |ui, p| {
            ui.check(EditorViewMode::Gui)?;
            ui.open_file(&source.path, Some(&source.object_key), EditorViewMode::Gui)?;
            p.settings.editor_view_mode = EditorViewMode::Gui;
            Ok(())
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) fn move_tab(host: State<'_, Host>, path: String, to: usize) -> Result<AppSnapshot> {
    with_preferences(&host, |ui, p| {
        let from = ui
            .view
            .tabs
            .iter()
            .position(|f| f == &path)
            .ok_or("Missing tab")?;
        if to >= ui.view.tabs.len() {
            return Err("Invalid tab destination".into());
        }
        ui.open_file(&path, None, p.settings.editor_view_mode)?;
        let tab = ui.view.tabs.remove(from);
        ui.view.tabs.insert(to, tab);
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn document_text(
    app: AppHandle,
    epoch: String,
    path: String,
) -> Result<DocumentText> {
    blocking(move || {
        let host = app.state::<Host>();
        let state = host.lock()?;
        let ui = &state.project;
        ui.require_epoch(&epoch)?;
        Ok(DocumentText {
            text: ui.text(&path)?,
            document_revision: ui.document_revision(&path)?,
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) fn update_document(
    host: State<'_, Host>,
    epoch: String,
    path: String,
    document_revision: String,
    text: String,
) -> Result<AppSnapshot> {
    let snapshot = host.edit(|state| {
        state.project.require_epoch(&epoch)?;
        state.project.update_text(&path, &document_revision, text)
    })?;
    let app = host.app.clone();
    host.jobs.submit_after(
        Workflow::Documents,
        Duration::from_millis(220),
        move |ticket| {
            let _ = app.state::<Host>().edit(|s| {
                if ticket.current() && s.project.epoch() == epoch {
                    s.project.check(s.preferences.settings.editor_view_mode)?;
                }
                Ok(())
            });
            let _ = crate::AppChanged.emit(&app);
        },
    )?;
    Ok(snapshot)
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn save_all(app: AppHandle) -> Result<AppSnapshot> {
    blocking(move || {
        let worker = app.clone();
        app.state::<Host>()
            .jobs
            .request(Workflow::Save, move |_| save::run(&worker, None))
    })
    .await
}

pub(crate) fn after_edit(app: &AppHandle) {
    let host = app.state::<Host>();
    let Ok(s) = host.lock() else { return };
    let p = &s.project;
    if !s.preferences.settings.autosave_project_edits
        || p.saving
        || p.save_error.is_some()
        || p.pending().is_empty()
        || p.workspace.as_ref().is_none_or(|w| !w.buffers().is_empty())
        || !p.conflicts.is_empty()
    {
        return;
    }
    let epoch = p.epoch.clone();
    drop(s);
    let worker = app.clone();
    if let Err(e) =
        host.jobs
            .submit_after(Workflow::Save, Duration::from_millis(400), move |ticket| {
                if ticket.current() {
                    let _ = save::run(&worker, Some(&epoch));
                }
            })
    {
        eprintln!("Cannot start autosave: {e}")
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn reconcile_external_files(app: AppHandle) -> Result<AppSnapshot> {
    blocking(move || {
        app.state::<Host>()
            .edit(|s| s.project.reconcile(s.preferences.settings.editor_view_mode))
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn resolve_external_conflict(
    app: AppHandle,
    epoch: String,
    path: String,
    document_revision: String,
    resolution: ConflictResolution,
) -> Result<AppSnapshot> {
    blocking(move || {
        app.state::<Host>().edit(|s| {
            s.project.require_epoch(&epoch)?;
            if s.project.document_revision(&path)? != document_revision {
                return Err("Outdated conflict decision".into());
            }
            s.project
                .resolve(&path, resolution, s.preferences.settings.editor_view_mode)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn include_document(
    app: AppHandle,
    epoch: String,
    path: String,
) -> Result<AppSnapshot> {
    blocking(move || {
        app.state::<Host>().edit(|s| {
            s.project.require_epoch(&epoch)?;
            s.project.include(&path)?;
            s.project
                .focus_active(s.preferences.settings.editor_view_mode)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) fn update_app_settings(
    host: State<'_, Host>,
    settings: AppSettings,
) -> Result<AppSnapshot> {
    settings.validate()?;
    with_preferences(&host, |ui, p| {
        if p.settings.editor_view_mode != settings.editor_view_mode {
            ui.focus_active(settings.editor_view_mode)?
        }
        p.settings = settings;
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn set_editor_view_mode(
    app: AppHandle,
    mode: EditorViewMode,
) -> Result<AppSnapshot> {
    blocking(move || {
        with_preferences(&app.state::<Host>(), |ui, p| {
            if mode == EditorViewMode::Gui {
                ui.check(mode)?
            }
            ui.focus_active(mode)?;
            p.settings.editor_view_mode = mode;
            Ok(())
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) fn toggle_project_tree(host: State<'_, Host>) -> Result<AppSnapshot> {
    with_preferences(&host, |ui, _| {
        ui.view.layout.sidebar_collapsed = !ui.view.layout.sidebar_collapsed;
        Ok(())
    })
}

#[tauri::command]
#[specta::specta]
pub(crate) fn save_view_state(
    host: State<'_, Host>,
    change: ViewStateChange,
) -> Result<AppSnapshot> {
    with_preferences(&host, |ui, _| ui.view.apply(change))
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn search_project(
    app: AppHandle,
    request: ProjectSearchRequest,
) -> Result<ProjectSearchResponse> {
    blocking(move || {
        let host = app.state::<Host>();
        let files = host.lock()?.project.search_inputs()?;
        files.search(request)
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn create_file(
    app: AppHandle,
    parent: String,
    name: String,
) -> Result<AppSnapshot> {
    blocking(move || {
        with_preferences(&app.state::<Host>(), |ui, p| {
            ui.create(&parent, &name, false, p.settings.editor_view_mode)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn create_directory(
    app: AppHandle,
    parent: String,
    name: String,
) -> Result<AppSnapshot> {
    blocking(move || {
        app.state::<Host>().edit(|s| {
            s.project.create(
                &parent,
                &name,
                true,
                s.preferences.settings.editor_view_mode,
            )
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn plan_delete_path(app: AppHandle, path: String) -> Result<Vec<String>> {
    blocking(move || app.state::<Host>().lock()?.project.plan_delete(&path)).await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn delete_path(
    app: AppHandle,
    path: String,
    revision: String,
) -> Result<AppSnapshot> {
    blocking(move || {
        with_preferences(&app.state::<Host>(), |ui, p| {
            ui.delete(&path, &revision, p.settings.editor_view_mode)
        })
    })
    .await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn plan_workspace_path_change(
    app: AppHandle,
    request: WorkspacePathChange,
) -> Result<WorkspacePathChangePlan> {
    blocking(move || app.state::<Host>().lock()?.project.plan_move(request)).await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn apply_workspace_path_change(
    app: AppHandle,
    request: WorkspacePathChange,
) -> Result<AppSnapshot> {
    blocking(move || {
        with_preferences(&app.state::<Host>(), |ui, p| {
            ui.apply_move(request, p.settings.editor_view_mode)
        })
    })
    .await
}

async fn directory_dialog(title: &'static str) -> Result<Option<String>> {
    blocking(move || {
        Ok(rfd::FileDialog::new()
            .set_title(title)
            .pick_folder()
            .as_deref()
            .map(files::display_path))
    })
    .await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn choose_new_project_parent_directory() -> Result<Option<String>> {
    directory_dialog("New project location").await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn choose_profile_directory() -> Result<Option<String>> {
    directory_dialog("Import xLights or Vixen profile").await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn choose_project_directory() -> Result<Option<String>> {
    directory_dialog("Open project").await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn transition(
    app: AppHandle,
    request: WorkspaceTransition,
    epoch: String,
    revision: String,
    discard: bool,
) -> Result<AppSnapshot> {
    blocking(move || transition::run(&app, request, &epoch, &revision, discard)).await
}

#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentEdit {
    path: String,
    document_revision: String,
    text: String,
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn apply_document_edits(
    app: AppHandle,
    epoch: String,
    edits: Vec<DocumentEdit>,
) -> Result<AppSnapshot> {
    blocking(move || {
        app.state::<Host>().edit(|state| {
            let ui = &mut state.project;
            ui.require_epoch(&epoch)?;
            let mut pending = BTreeMap::new();
            if edits.is_empty() {
                return Err("Empty document batch".into());
            }
            for edit in edits {
                if ui.document_revision(&edit.path)? != edit.document_revision
                    || ui.conflicts.contains_key(&edit.path)
                    || ui.loose.contains_key(&edit.path)
                {
                    return Err(format!("Changed or excluded document {}", edit.path));
                }
                if pending.insert(edit.path, edit.text).is_some() {
                    return Err("Repeated document edit".into());
                }
            }
            let w = ui.workspace.as_mut().ok_or("No admitted project")?;
            w.apply_document_edits(pending).map_err(msg)?;
            ui.pending_tokens.clear();
            ui.focus_active(state.preferences.settings.editor_view_mode)
        })
    })
    .await
}

#[cfg(test)]
mod tests;
