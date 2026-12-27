#![deny(unsafe_code)]
#[cfg(target_arch = "wasm32")]
mod preview;
#[cfg(target_arch = "wasm32")]
pub use preview::Preview;
mod files;
pub use files::SelectedFolder;
mod language;
mod services;
pub use services::FseqExport;

use camino::{Utf8Path, Utf8PathBuf};
use donder_editor::dto::{
    AppSettings, GuiDocumentChange, GuiDocumentRequest, GuiEdit, WorkspaceEntryKind,
    WorkspaceLayoutState,
};
use donder_editor::{
    affected_paths, apply_edit, check_edit, generated_source_texts, project_gui_document, refusal,
};
use donder_project_io::DocumentTextCache;
use serde_json::Value;

struct Pending {
    assets: BTreeMap<Utf8PathBuf, String>,
    request: GuiDocumentRequest,
    changes: Vec<GuiEdit>,
}

use donder_editor::source_commands::{Command, Outcome, revision};
use donder_language::time::sample_time_from_frame;
use donder_model::{ObjectId, Retain, SequenceId, ShowId};
use donder_project_io::{
    MemoryTree, ProjectCheckCache, ProjectSession, ProjectWorkspace, SharedSources,
    check_workspace, validate_document_path,
};
use donder_runtime::ShowPlayback;
use serde_json::json;
use std::{collections::BTreeMap, sync::Arc};
use wasm_bindgen::prelude::*;

fn sequences(session: &ProjectSession) -> impl Iterator<Item = (SequenceId, &str)> {
    session
        .source()
        .documents()
        .values()
        .flat_map(|doc| doc.objects())
        .filter_map(|object| match object.id() {
            ObjectId::Sequence(id) => Some((id, object.name().as_str())),
            _ => None,
        })
}

struct Playback {
    name: String,
    rate: u32,
    frames: u32,
    image: Vec<u8>,
    player: ShowPlayback,
}

/// Lives in a dedicated browser worker. Never receives host filesystem paths.
#[wasm_bindgen]
pub struct Editor {
    language: language::Language,
    cache: ProjectCheckCache,
    blobs: BTreeMap<String, Arc<[u8]>>,
    staged: BTreeMap<Utf8PathBuf, String>,
    session: Option<ProjectSession>,
    sources: SharedSources,
    playback: Option<Playback>,
    history: donder_editor::EditHistory<(SharedSources, ProjectSession)>,
    pending: Option<Pending>,
    text_cache: DocumentTextCache,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            language: language::Language::default(),
            cache: ProjectCheckCache::default(),
            blobs: BTreeMap::new(),
            staged: BTreeMap::new(),
            session: None,
            sources: SharedSources::default(),
            playback: None,
            history: donder_editor::EditHistory::new(12),
            pending: None,
            text_cache: DocumentTextCache::default(),
        }
    }
}

#[wasm_bindgen]
impl Editor {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&mut self, documents: &str) -> Result<String, String> {
        self.mount(documents, "{}", "[]")
    }

    pub fn tools() -> String {
        Command::tools().to_string()
    }

    pub fn command(&mut self, name: &str, args: &str) -> Result<String, String> {
        match Command::parse(name, args)?.run(&self.sources)? {
            Outcome::Result(value) => Ok(value.to_string()),
            Outcome::Validate(candidate) => self.accept(candidate),
            Outcome::Check => {
                let report = check_workspace(
                    self.session()?.workspace().clone(),
                    &self.sources,
                    &mut self.cache,
                );
                Ok(json!({"revision":revision(&self.sources),"valid":report.session.is_some(),"diagnostics":report.diagnostics}).to_string())
            }
        }
    }

    pub fn documents(&self) -> Result<String, String> {
        serde_json::to_string(&self.sources).map_err(|e| e.to_string())
    }

    pub fn undo(&mut self) -> Result<String, String> {
        let (sources, session) = self.history.pop_undo().ok_or("Nothing to undo.")?;
        self.pending = None;
        self.history.push_redo((
            std::mem::replace(&mut self.sources, sources),
            self.session.replace(session).ok_or("No project.")?,
        ));
        self.playback = None;
        self.summary(&[])
    }

    pub fn redo(&mut self) -> Result<String, String> {
        let (sources, session) = self.history.pop_redo().ok_or("Nothing to redo.")?;
        self.history.push_undo_from_redo((
            std::mem::replace(&mut self.sources, sources),
            self.session.replace(session).ok_or("No project.")?,
        ));
        self.pending = None;
        self.playback = None;
        self.summary(&[])
    }

    pub fn workspace(&self) -> Result<String, String> {
        let session = self.session()?;
        let tree = self.tree()?;
        let mut paths: BTreeMap<_, _> = tree
            .paths()
            .map(|p| {
                (
                    p.clone(),
                    if tree.directories.contains(p) {
                        WorkspaceEntryKind::Directory
                    } else {
                        WorkspaceEntryKind::File
                    },
                )
            })
            .collect();
        for file in tree.paths() {
            for parent in file.ancestors().skip(1).filter(|p| !p.as_str().is_empty()) {
                paths
                    .entry(parent.to_owned())
                    .or_insert(WorkspaceEntryKind::Directory);
            }
        }
        let mut entries =
            donder_editor::workspace_entries(session, paths, &["wav", "mp3", "flac", "ogg"]);
        for entry in &mut entries {
            if tree.assets.contains_key(Utf8Path::new(&entry.path)) {
                entry
                    .operations
                    .retain(|op| !matches!(op, donder_editor::dto::WorkspaceOperation::Open));
            }
        }
        let descriptors: BTreeMap<_, _> = self
            .sources
            .keys()
            .map(|path| {
                (
                    path.as_str(),
                    donder_editor::descriptor_for_path(session, path),
                )
            })
            .collect();
        Ok(json!({"assets":tree.assets,"directories":tree.directories,"settings":AppSettings::default(),"layout":WorkspaceLayoutState::default(),"entries":entries,"descriptors":descriptors}).to_string())
    }

    pub fn inspect(&self, request: &str) -> Result<String, String> {
        let value: Value = serde_json::from_str(request).map_err(|e| e.to_string())?;
        let request: GuiDocumentRequest =
            serde_json::from_value(value["request"].clone()).map_err(|e| e.to_string())?;
        let session = self.session()?;
        let result = if let Some(ids) = value.get("clipIds") {
            let ids: Vec<u32> = serde_json::from_value(ids.clone()).map_err(|e| e.to_string())?;
            json!(donder_editor::sequence_clip_details(
                session, &request, &ids
            )?)
        } else if let Some(query) = value.get("query") {
            json!(donder_editor::matching_sequence_clips(
                session,
                &request,
                &serde_json::from_value(query.clone()).map_err(|e| e.to_string())?
            )?)
        } else if let Some(edit) = value.get("check") {
            json!(check_edit(
                session,
                &request,
                serde_json::from_value(edit.clone()).map_err(|e| e.to_string())?
            ))
        } else {
            json!(project_gui_document(Some(session), &request))
        };
        Ok(result.to_string())
    }

    pub fn edit(&mut self, expected: &str, request: &str, edits: &str) -> Result<String, String> {
        if expected != revision(&self.sources) {
            return Err("Stale revision.".into());
        }
        let request = serde_json::from_str(request).map_err(|e| e.to_string())?;
        let edits = serde_json::from_str(edits).map_err(|e| e.to_string())?;
        self.apply_batch(request, edits, false)
    }
    pub fn confirm(&mut self, request: &str) -> Result<String, String> {
        let pending = self.pending.take().ok_or("No pending change.")?;
        if serde_json::to_value(&pending.request).map_err(|e| e.to_string())?
            != serde_json::from_str::<Value>(request).map_err(|e| e.to_string())?
        {
            return Err("The selection changed.".into());
        }
        self.staged = pending.assets;
        self.apply_batch(pending.request, pending.changes, true)
    }
    pub fn state(&self) -> Result<String, String> {
        self.summary(&[])
    }

    pub fn compile(&mut self, name: &str) -> Result<String, String> {
        self.playback = None;
        let session = self.session.as_ref().ok_or("Open a project first.")?;
        let (id, _) = sequences(session)
            .find(|(_, n)| *n == name)
            .ok_or("Unknown sequence.")?;
        let show = session
            .project()
            .show(ShowId::Sequence(id), Retain::All)
            .map_err(|e| e.to_string())?;
        let prepared = donder_compiler::Compiler::default()
            .compile(show.program())
            .map_err(|e| e.to_string())?;
        let rate = prepared.frame_rate();
        let frames = prepared.frame_count();
        let fixtures: Vec<_> = prepared
            .fixtures()
            .iter()
            .map(|f| {
                let label = session
                    .project()
                    .layout()
                    .object()
                    .fixture(donder_model::FixtureId(f.id))
                    .map(|fixture| fixture.name.as_str());
                json!({"name":label, "pixels":f.pixel_count})
            })
            .collect();
        self.playback = Some(Playback {
            name: name.to_owned(),
            rate,
            frames,
            image: prepared.encode(),
            player: prepared.into_playback(),
        });
        Ok(json!({"rate":rate,"frames":frames,"fixtures":fixtures}).to_string())
    }

    /// Render one visible clip with the desktop renderer. Limit each transfer to 16 MiB.
    pub fn raster(&mut self, name: &str, id: u32, max_rows: u32) -> Result<Vec<u8>, String> {
        if self.playback.as_ref().is_none_or(|p| p.name != name) {
            self.compile(name)?;
        }
        let prepared = self
            .playback
            .as_ref()
            .ok_or("No sequence.")?
            .player
            .prepared();
        let clip = prepared.clip(id).ok_or("Missing clip.")?;
        let columns = clip.raster_frames().len();
        if columns == 0 || columns > 4 * 1024 * 1024 {
            return Err("Unsupported raster length.".into());
        }
        let max_rows = max_rows.min((4 * 1024 * 1024 / columns) as u32);
        let raster = donder_runtime::render_clip_raster(prepared, id, max_rows, &|| true)
            .ok_or("Missing clip.")?;
        let mut bytes = Vec::with_capacity(8 + raster.pixels_rgba.len());
        bytes.extend(raster.columns.to_le_bytes());
        bytes.extend(raster.rows.to_le_bytes());
        bytes.extend_from_slice(&raster.pixels_rgba);
        Ok(bytes)
    }

    pub fn image(&self) -> Result<Vec<u8>, String> {
        Ok(self
            .playback
            .as_ref()
            .ok_or("Compile a sequence first.")?
            .image
            .clone())
    }

    /// Same per-fixture RGB samples as the CLI render command.
    pub fn frame(&mut self, frame: u32) -> Result<Vec<u8>, String> {
        let playback = self.playback.as_mut().ok_or("Compile a sequence first.")?;
        if frame >= playback.frames {
            return Err("Frame outside the sequence.".into());
        }
        let time = sample_time_from_frame(frame, playback.rate).map_err(|_| "Invalid frame.")?;
        Ok(playback
            .player
            .evaluate(time)
            .fixtures()
            .flat_map(|fixture| fixture.pixels.iter().flat_map(|color| color.to_bytes()))
            .collect())
    }
}

impl Editor {
    fn session(&self) -> Result<&ProjectSession, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "Open a project first.".to_string())
    }

    fn apply_batch(
        &mut self,
        request: GuiDocumentRequest,
        edits: Vec<GuiEdit>,
        confirmed: bool,
    ) -> Result<String, String> {
        self.pending = None;
        let assets = std::mem::take(&mut self.staged);
        let before = self.session()?;
        let mut candidate = before.clone();
        let mut paths = affected_paths(before, &request).map_err(|e| format!("{e:?}"))?;
        let mut tree = self.tree()?.clone();
        tree.assets.extend(assets.clone());
        candidate.mount(tree)?;
        let mut deleted = Vec::new();
        let mut selection = None;
        let mut created = Vec::new();
        for edit in &edits {
            match apply_edit(&mut candidate, &request, edit.clone()) {
                Ok(outcome) => {
                    if let Some(id) = outcome.deleted.and_then(|d| d.document) {
                        deleted.push(id.path().to_owned());
                    }
                    selection = outcome.selection;
                    created.extend(outcome.created);
                }
                Err(error) => {
                    let problem = refusal(before, &candidate, &request, edit.site(), error);
                    return Ok(json!({"change":GuiDocumentChange::Refused{problem}}).to_string());
                }
            }
        }
        paths.extend(affected_paths(&candidate, &request).map_err(|e| format!("{e:?}"))?);
        let changes = donder_editor::repair_changes(before, &candidate.take_repairs());
        if !confirmed && !changes.is_empty() {
            self.pending = Some(Pending {
                request,
                changes: edits,
                assets,
            });
            return Ok(json!({"change":GuiDocumentChange::NeedsConfirmation{changes}}).to_string());
        }
        self.derive(&mut candidate)?;
        let document = project_gui_document(Some(&candidate), &request);
        let mut sources = self.sources.clone();
        for path in deleted {
            sources.remove(&path);
        }
        let texts = generated_source_texts(&candidate, &paths, &mut self.text_cache)?;
        for (path, text) in texts {
            sources.insert(path.into(), Arc::new(text));
        }
        let mut tree = candidate
            .workspace()
            .tree()
            .ok_or("Missing workspace")?
            .clone();
        tree.set_documents(&sources);
        candidate.mount(tree)?;
        self.commit(sources, candidate);
        Ok(json!({"change":GuiDocumentChange::Document{document},"selection":selection,"created":created}).to_string())
    }

    fn summary(&self, diagnostics: &[String]) -> Result<String, String> {
        let session = self.session.as_ref().ok_or("Open a project first.")?;
        let names = sequences(session).map(|(_, name)| name).collect::<Vec<_>>();
        let history = self.history.state();
        Ok(json!({"revision":revision(&self.sources),"sequences":names,"diagnostics":diagnostics,"canUndo":history.can_undo,"canRedo":history.can_redo}).to_string())
    }

    fn commit(&mut self, sources: SharedSources, session: ProjectSession) {
        self.pending = None;
        let prior = std::mem::replace(&mut self.sources, sources);
        if let Some(previous) = self.session.replace(session) {
            self.history.push_undo((prior, previous));
        }
        self.playback = None;
    }

    fn accept(&mut self, sources: SharedSources) -> Result<String, String> {
        self.accept_in(sources, self.tree()?.clone())
    }
    fn accept_in(
        &mut self,
        sources: SharedSources,
        mut tree: MemoryTree,
    ) -> Result<String, String> {
        tree.set_documents(&sources);
        let report = check_workspace(ProjectWorkspace::memory(tree)?, &sources, &mut self.cache);
        let diagnostics = report
            .diagnostics
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        let mut session = report.session.ok_or_else(|| diagnostics.join("\n"))?;
        self.derive(&mut session)?;
        self.commit(sources, session);
        self.summary(&diagnostics)
    }
}
