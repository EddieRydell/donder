//! Bind the desktop's active declaration to the shared editing transaction.
use crate::{AppSnapshot, DesktopState, Host, Result};
use donder_editor::{
    Proposal, Workspace,
    dto::{GuiDocument, GuiEdit, GuiProblem, SequenceGuiEdit, SequenceSelection},
    matching::SequenceClipMatchRequest,
    projection::SequenceClipDetails,
};
use donder_model::{
    data::{Declaration, Id, Path as AssetPath, Sequence, Target},
    edit::{Edit, Item, Site},
};
use donder_project_io::{ProjectSession, SaveError};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::State;
use tauri_plugin_clipboard_manager::ClipboardExt;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GuiDocumentRequest {
    pub project_revision: String,
    pub path: String,
    pub object_key: String,
}

#[derive(Clone, Copy, Serialize, Type)]
#[serde(rename_all = "camelCase")]
enum ObjectKind {
    Project,
    Layout,
    Fixture,
    Controller,
    InputDevice,
    Console,
    Sequence,
    Curve,
    Gradient,
}
#[derive(Clone, Serialize, Type)]
struct GuiObject {
    key: String,
    kind: ObjectKind,
}
#[derive(Clone, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DocumentDescriptor {
    gui_objects: Vec<GuiObject>,
}
#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GuiView {
    project_revision: String,
    request: GuiDocumentRequest,
    document: GuiDocument,
}

impl DesktopState {
    pub(crate) fn descriptor(&self) -> (Option<DocumentDescriptor>, Option<GuiDocumentRequest>) {
        let (Some(w), Some(path)) = (&self.project.workspace, self.project.active_file()) else {
            return (None, None);
        };
        let s = w.session();
        let Some(d) = s.document_id(path).and_then(|id| s.document(id)) else {
            return (None, None);
        };
        let mut selected = None;
        let mut gui_objects = Vec::new();
        for &id in &d.declarations {
            let kind = match s.project.target(id) {
                Some(Target::Project) => ObjectKind::Project,
                Some(Target::Layout) => ObjectKind::Layout,
                Some(Target::Controller) => ObjectKind::Controller,
                Some(Target::InputDevice) => ObjectKind::InputDevice,
                Some(Target::Console) => ObjectKind::Console,
                Some(Target::Sequence) => ObjectKind::Sequence,
                Some(Target::FixtureDefinition) => ObjectKind::Fixture,
                Some(Target::Curve) => ObjectKind::Curve,
                Some(Target::Gradient) => ObjectKind::Gradient,
                None if d.state == donder_project_io::State::Deferred => ObjectKind::Sequence,
                _ => continue,
            };
            let key = s.project.names[&id].clone();
            if w.focus().object == Some(id) {
                selected = Some(GuiDocumentRequest {
                    project_revision: w.revision().into(),
                    path: path.into(),
                    object_key: key.clone(),
                });
            }
            gui_objects.push(GuiObject { key, kind });
        }
        (Some(DocumentDescriptor { gui_objects }), selected)
    }
    fn active(&self, r: &GuiDocumentRequest) -> Result<(&Workspace, Id)> {
        let (w, id) = self.document(r)?;
        if w.focus().object != Some(id) {
            return Err("This declaration is no longer active".into());
        }
        Ok((w, id))
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) fn get_gui_document(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
) -> Result<GuiView> {
    let state = host.lock()?;
    let (w, id) = state.active(&request)?;
    let document = w.gui_document(id).map_err(|e| e.to_string())?;
    Ok(GuiView {
        project_revision: w.revision().into(),
        request,
        document,
    })
}

#[derive(Serialize, Type)]
pub(crate) struct ClipDetails {
    details: Vec<SequenceClipDetails>,
}

#[tauri::command]
#[specta::specta]
pub(crate) fn get_sequence_clip_details(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    ids: Vec<usize>,
) -> Result<ClipDetails> {
    let state = host.lock()?;
    let (w, id) = state.document(&request)?;
    Ok(ClipDetails {
        details: w.clip_details(id, &ids).map_err(|e| e.to_string())?,
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn match_sequence_clips(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    query: SequenceClipMatchRequest,
) -> Result<SequenceSelection> {
    let state = host.lock()?;
    let (w, id) = state.document(&request)?;
    w.match_clips(id, &query).map_err(|e| e.to_string())
}

#[derive(Serialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum GuiChange {
    Document { document: Box<GuiDocument> },
    Unchanged,
}
#[derive(Serialize, Type)]
pub(crate) struct GuiEditUpdate {
    snapshot: AppSnapshot,
    change: GuiChange,
    selection: Option<SequenceSelection>,
    created: Vec<String>,
}
#[derive(Serialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum GuiEditResult {
    Applied { update: Box<GuiEditUpdate> },
    Confirm { token: String, changes: Vec<String> },
    Refused { problem: GuiProblem },
    Canceled,
}
pub(crate) struct Pending {
    token: String,
    proposal: Proposal,
}

fn clip_names(s: &ProjectSession, id: Id) -> Vec<&str> {
    let clips = match s.project.get(id) {
        Ok(Declaration::Sequence(d)) => &d.clips,
        Ok(Declaration::Console(d)) => &d.clips,
        _ => return vec![],
    };
    clips.iter().map(|c| c.name.0.as_str()).collect()
}

impl Host {
    fn publish(&self, proposal: Proposal, approved: bool) -> Result<GuiEditResult> {
        let mut change = GuiChange::Unchanged;
        let mut selection = proposal.selection().cloned();
        let mut created = Vec::new();
        let snapshot = self.edit(|state| {
            let w = state.project.workspace.as_mut().ok_or("Open a project")?;
            let old = w.snapshot();
            let previous = w.focus().object;
            w.accept(proposal, approved).map_err(|e| e.to_string())?;
            if let Some(id) = w.focus().object {
                if previous == Some(id) {
                    let before = clip_names(&old, id);
                    let after = clip_names(w.session(), id);
                    if before != after {
                        let previous = before
                            .iter()
                            .copied()
                            .collect::<std::collections::BTreeSet<_>>();
                        let mut focus = w.focus().clone();
                        let added = after
                            .iter()
                            .filter(|n| !previous.contains(**n))
                            .map(|n| n.to_string())
                            .collect::<Vec<_>>();
                        if !added.is_empty() {
                            created.clone_from(&added);
                            focus.clips = added;
                        }
                        let ids = after
                            .iter()
                            .enumerate()
                            .filter_map(|(i, n)| {
                                focus.clips.iter().any(|name| name == n).then_some(i + 1)
                            })
                            .collect();
                        selection = Some(SequenceSelection::Clips { ids });
                        w.set_focus(focus).map_err(|e| e.to_string())?;
                    }
                }
                let prior = mark_names(&old, id);
                created.extend(
                    mark_names(w.session(), id)
                        .into_iter()
                        .filter(|n| !prior.contains(n))
                        .map(String::from),
                );
                change = GuiChange::Document {
                    document: Box::new(w.gui_document(id).map_err(|e| e.to_string())?),
                };
            }
            state.project.sync_focus();
            Ok(())
        })?;
        Ok(GuiEditResult::Applied {
            update: Box::new(GuiEditUpdate {
                snapshot,
                change,
                selection,
                created,
            }),
        })
    }
    fn propose(
        &self,
        r: &GuiDocumentRequest,
        edits: &[GuiEdit],
        make: impl FnOnce(&Workspace, Id) -> std::result::Result<Proposal, SaveError>,
    ) -> Result<GuiEditResult> {
        let mut state = self.lock()?;
        let (w, id) = state.active(r)?;
        let proposal = match make(w, id) {
            Ok(p) => p,
            Err(error) => {
                return Ok(GuiEditResult::Refused {
                    problem: w.gui_problem(edits, &error),
                });
            }
        };
        if !proposal.repairs().is_empty() {
            let token = Uuid::new_v4().to_string();
            let changes = proposal
                .repairs()
                .iter()
                .map(|r| {
                    let owner = w
                        .session()
                        .project
                        .names
                        .get(&r.site.owner)
                        .map_or("Project", String::as_str);
                    format!("{owner} ({})", r.reason)
                })
                .collect();
            state.pending = Some(Pending {
                token: token.clone(),
                proposal,
            });
            return Ok(GuiEditResult::Confirm { token, changes });
        }
        drop(state);
        self.publish(proposal, false)
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) fn confirm_edit(
    host: State<'_, Host>,
    token: String,
    approve: bool,
) -> Result<GuiEditResult> {
    let pending = host
        .lock()?
        .pending
        .take_if(|p| p.token == token)
        .ok_or("Confirmation expired")?;
    if !approve {
        return Ok(GuiEditResult::Canceled);
    }
    host.publish(pending.proposal, true)
}
#[tauri::command]
#[specta::specta]
pub(crate) fn check_gui_edit(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    edit: GuiEdit,
) -> Result<Option<GuiProblem>> {
    let state = host.lock()?;
    let (w, _) = state.active(&request)?;
    let batch = [edit];
    Ok(w.gui_edits(&request.project_revision, &batch)
        .err()
        .map(|e| w.gui_problem(&batch, &e)))
}
#[tauri::command]
#[specta::specta]
pub(crate) fn apply_gui_edit(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    edit: GuiEdit,
) -> Result<GuiEditResult> {
    let batch = [edit];
    host.propose(&request, &batch, |w, _| {
        w.gui_edits(&request.project_revision, &batch)
    })
}
fn history(host: &Host, forward: bool) -> Result<AppSnapshot> {
    host.edit(|s| {
        let w = s.project.workspace.as_mut().ok_or("Open a project")?;
        if forward { w.redo() } else { w.undo() }.map_err(|e| e.to_string())?;
        s.project.sync_focus();
        Ok(())
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn undo_active_edit(host: State<'_, Host>) -> Result<AppSnapshot> {
    history(&host, false)
}
#[tauri::command]
#[specta::specta]
pub(crate) fn redo_active_edit(host: State<'_, Host>) -> Result<AppSnapshot> {
    history(&host, true)
}

fn copy(host: &Host, request: &GuiDocumentRequest, selection: &SequenceSelection) -> Result<()> {
    let text = host
        .lock()?
        .active(request)?
        .0
        .copy_selection(selection)
        .map_err(|e| e.to_string())?;
    host.app
        .clipboard()
        .write_text(text)
        .map_err(|e| e.to_string())
}
#[tauri::command]
#[specta::specta]
pub(crate) fn copy_sequence_selection(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    selection: SequenceSelection,
) -> Result<GuiEditResult> {
    copy(&host, &request, &selection)?;
    Ok(GuiEditResult::Applied {
        update: Box::new(GuiEditUpdate {
            snapshot: host.lock()?.snapshot()?,
            change: GuiChange::Unchanged,
            created: vec![],
            selection: Some(selection),
        }),
    })
}
#[tauri::command]
#[specta::specta]
pub(crate) fn cut_sequence_selection(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    selection: SequenceSelection,
) -> Result<GuiEditResult> {
    copy(&host, &request, &selection)?;
    apply_gui_edit(
        host,
        request,
        GuiEdit::Sequence {
            edit: SequenceGuiEdit::DeleteSelection { selection },
        },
    )
}
#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PasteAt {
    lane: Option<usize>,
    time_seconds: f64,
}
#[tauri::command]
#[specta::specta]
pub(crate) fn paste_sequence(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    at: PasteAt,
) -> Result<GuiEditResult> {
    let text = host
        .app
        .clipboard()
        .read_text()
        .map_err(|e| e.to_string())?;
    host.propose(&request, &[], |w, id| {
        let mut mapping = Vec::new();
        if let Some(lane) = at.lane {
            let targets = w.sequence_view(id)?.composition.targets;
            for (i, name) in w
                .session()
                .clipboard_targets(id, &text)?
                .into_iter()
                .enumerate()
            {
                let target = targets.get(lane.saturating_add(i)).ok_or_else(|| {
                    SaveError::Invalid("Paste extends beyond the last lane".into())
                })?;
                mapping.push((name, target.label.clone()));
            }
        }
        w.paste(&request.project_revision, &text, at.time_seconds, &mapping)
    })
}

async fn choose(host: &Host, extensions: &[&str]) -> Result<Option<String>> {
    let root = host
        .lock()?
        .project
        .root()
        .ok_or("Open a project")?
        .to_owned();
    let Some(file) = rfd::AsyncFileDialog::new()
        .set_directory(&root)
        .add_filter("Media", extensions)
        .pick_file()
        .await
    else {
        return Ok(None);
    };
    let path = fs_err::canonicalize(file.path()).map_err(|e| e.to_string())?;
    let file = path
        .strip_prefix(&root)
        .map_err(|_| "Choose a file inside the project folder")?;
    Ok(Some(file.to_string_lossy().replace('\\', "/")))
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn choose_image_file(host: State<'_, Host>) -> Result<Option<String>> {
    choose(&host, &["jpg", "jpeg", "png", "bmp", "webp", "gif"]).await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn choose_font_file(host: State<'_, Host>) -> Result<Option<String>> {
    choose(&host, &["ttf", "otf"]).await
}
#[tauri::command]
#[specta::specta]
pub(crate) async fn choose_sequence_audio(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
) -> Result<GuiEditResult> {
    let Some(path) = choose(&host, &["mp3", "ogg", "flac", "wav"]).await? else {
        return Ok(GuiEditResult::Canceled);
    };
    host.propose(&request, &[], |w, id| {
        let Ok(Declaration::Sequence(s)) = w.session().project.get(id) else {
            return Err(SaveError::Invalid("Expected sequence".into()));
        };
        let next = Sequence {
            audio: Some(AssetPath(path)),
            ..s.clone()
        };
        w.edits(
            &request.project_revision,
            &[Edit::Put(
                Site::object(id),
                Item::Object(Declaration::Sequence(next)),
            )],
        )
    })
}

fn mark_names(s: &ProjectSession, id: Id) -> Vec<&str> {
    let marks = match s.project.get(id) {
        Ok(Declaration::Sequence(d)) => &d.marks,
        Ok(Declaration::Console(d)) => &d.marks,
        _ => return vec![],
    };
    marks.iter().map(|m| m.name.0.as_str()).collect()
}
impl DesktopState {
    pub(crate) fn selected_clips(&self) -> Vec<usize> {
        let Some(w) = &self.project.workspace else {
            return vec![];
        };
        let Some(id) = w.focus().object else {
            return vec![];
        };
        if w.focus().clips.is_empty() {
            return vec![];
        }
        let names = clip_names(w.session(), id);
        w.focus()
            .clips
            .iter()
            .filter_map(|n| names.iter().position(|x| x == n).map(|i| i + 1))
            .collect()
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) fn sync_authoring(
    host: State<'_, Host>,
    request: GuiDocumentRequest,
    ids: Vec<usize>,
    visible: Option<[f64; 2]>,
) -> Result<AppSnapshot> {
    let mut state = host.lock()?;
    state.active(&request)?;
    let audio = state.audio.snapshot();
    let w = state.project.workspace.as_mut().ok_or("Open a project")?;
    w.command(donder_editor::Command::Select {
        revision: request.project_revision,
        ids,
    })
    .map_err(|e| e.to_string())?;
    w.observe_timeline(
        audio.position_seconds,
        audio.range.map(|r| [r.start_seconds, r.end_seconds]),
        visible,
    );
    state.snapshot()
}
