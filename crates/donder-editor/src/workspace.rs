use donder_model::{
    data::{Declaration, Id},
    edit::{Changes, Edit, Repair},
};
use donder_project_io::{
    Diagnostics, DocumentId, ExternalChange, ProjectSession, Resolution, SaveError, State,
};
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

/// Selection is stored by name in a single snapshot. Ordinals sent to a
/// client are interpreted only in the revision that produced them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Focus {
    pub object: Option<Id>,
    pub clips: Vec<String>,
    pub playhead: f64,
    pub range: Option<[f64; 2]>,
    pub visible: Option<[f64; 2]>,
}

impl Focus {
    fn reconcile(&mut self, session: &ProjectSession) {
        let Some(id) = self.object else {
            self.clips.clear();
            return;
        };
        if session.owner(id).is_none() {
            *self = Self::default();
            return;
        }
        let clips = match session.project.objects.get(&id).map(AsRef::as_ref) {
            Some(Declaration::Sequence(s)) => &s.clips,
            Some(Declaration::Console(c)) => &c.clips,
            _ => {
                self.clips.clear();
                return;
            }
        };
        self.clips.retain(|n| clips.iter().any(|c| &c.name.0 == n));
    }
}

#[derive(Clone)]
struct Snapshot {
    data: Arc<ProjectSession>,
    focus: Focus,
}

/// A confirmation owns the already validated candidate. Dropping it cancels
/// the operation, and a later edit invalidates it even if we then undo.
pub struct Proposal {
    revision: String,
    next: Snapshot,
    repairs: Vec<Repair>,
    pub(crate) selection: Option<crate::dto::SequenceSelection>,
}

impl Proposal {
    /// Selection in the proposed ordering, published only after acceptance.
    pub fn selection(&self) -> Option<&crate::dto::SequenceSelection> {
        self.selection.as_ref()
    }

    pub fn repairs(&self) -> &[Repair] {
        &self.repairs
    }
}

pub struct Workspace {
    current: Snapshot,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    revision: String,
    buffers: BTreeMap<String, String>,
    diagnostics: Diagnostics,
    save_error: Option<String>,
    instance: Uuid,
    generation: usize,
}

fn token() -> String {
    Uuid::new_v4().simple().to_string()
}
fn invalid(reason: &str) -> SaveError {
    SaveError::Invalid(reason.to_owned())
}

impl Workspace {
    pub fn new(data: ProjectSession) -> Self {
        Self {
            current: Snapshot {
                data: Arc::new(data),
                focus: Focus::default(),
            },
            undo: vec![],
            redo: vec![],
            revision: token(),
            buffers: BTreeMap::new(),
            diagnostics: vec![],
            save_error: None,
            instance: Uuid::new_v4(),
            generation: 0,
        }
    }
    pub fn snapshot(&self) -> Arc<ProjectSession> {
        self.current.data.clone()
    }
    pub fn session(&self) -> &ProjectSession {
        &self.current.data
    }
    pub fn revision(&self) -> &str {
        &self.revision
    }
    pub fn focus(&self) -> &Focus {
        &self.current.focus
    }
    pub fn history(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }
    pub fn buffers(&self) -> &BTreeMap<String, String> {
        &self.buffers
    }
    pub fn diagnostics(&self) -> &Diagnostics {
        &self.diagnostics
    }
    pub fn save_error(&self) -> Option<&str> {
        self.save_error.as_deref()
    }

    pub fn require(&self, revision: &str) -> Result<(), SaveError> {
        if revision != self.revision {
            return Err(invalid("Stale revision. Read the latest editor context."));
        }
        Ok(())
    }
    fn ready(&self) -> Result<(), SaveError> {
        if self.buffers.is_empty() {
            Ok(())
        } else {
            Err(invalid("Apply or discard pending text before editing."))
        }
    }
    pub fn invalidate(&mut self) {
        self.revision = token();
    }

    /// Sample the live viewport for context and preview queries. Observing
    /// transport movement does not change the selected edit targets.
    pub fn observe_timeline(
        &mut self,
        playhead: f64,
        range: Option<[f64; 2]>,
        visible: Option<[f64; 2]>,
    ) {
        self.current.focus.playhead = playhead;
        self.current.focus.range = range;
        self.current.focus.visible = visible;
    }

    pub fn set_focus(&mut self, focus: Focus) -> Result<(), SaveError> {
        let mut opened = None;
        if let Some(id) = focus.object {
            let doc = self
                .session()
                .owner(id)
                .and_then(|d| self.session().document(d))
                .ok_or_else(|| invalid("Unknown declaration"))?;
            if doc.state == State::Deferred {
                let mut data = self.session().clone();
                if let Err(errors) = data.demand(id) {
                    self.diagnostics = errors;
                    return Err(invalid("Cannot open this declaration. See problems."));
                }
                opened = Some(Arc::new(data));
            }
        }
        let mut checked = focus.clone();
        checked.reconcile(opened.as_deref().unwrap_or_else(|| self.session()));
        if checked != focus {
            return Err(invalid("Invalid selection"));
        }
        if let Some(session) = opened {
            self.current.data = session;
        }
        if self.current.focus != focus {
            self.current.focus = focus;
            self.invalidate();
        }
        Ok(())
    }

    /// One private candidate per batch. Helpers mutate this candidate in
    /// place, including any document operations accompanying the edits.
    pub fn propose(
        &self,
        revision: &str,
        operation: impl FnOnce(&mut ProjectSession, &mut Focus) -> Result<Changes, SaveError>,
    ) -> Result<Proposal, SaveError> {
        self.require(revision)?;
        self.ready()?;
        let mut data = self.session().clone();
        let mut focus = self.focus().clone();
        let changes = operation(&mut data, &mut focus)?;
        focus.reconcile(&data);
        Ok(Proposal {
            selection: None,
            revision: self.revision.clone(),
            next: Snapshot {
                data: Arc::new(data),
                focus,
            },
            repairs: if changes.needs_approval() {
                changes.repairs
            } else {
                vec![]
            },
        })
    }

    pub fn edits(&self, revision: &str, edits: &[Edit]) -> Result<Proposal, SaveError> {
        if edits.is_empty() {
            return Err(invalid("Empty edit batch"));
        }
        self.propose(revision, |data, _| data.apply(edits))
    }

    pub fn accept(&mut self, proposal: Proposal, approve_repairs: bool) -> Result<(), SaveError> {
        self.require(&proposal.revision)?;
        if !approve_repairs && !proposal.repairs.is_empty() {
            return Err(invalid(
                "Dependent changes need confirmation in the editor.",
            ));
        }
        self.publish(proposal.next);
        Ok(())
    }

    fn publish(&mut self, next: Snapshot) {
        self.undo.push(std::mem::replace(&mut self.current, next));
        self.redo.clear();
        self.diagnostics.clear();
        self.invalidate();
    }

    pub fn undo(&mut self) -> Result<(), SaveError> {
        self.step(false)
    }
    pub fn redo(&mut self) -> Result<(), SaveError> {
        self.step(true)
    }
    fn step(&mut self, forward: bool) -> Result<(), SaveError> {
        self.ready()?;
        let (from, to) = if forward {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let mut next = from
            .last()
            .cloned()
            .ok_or_else(|| invalid("No history in that direction"))?;
        Arc::make_mut(&mut next.data).rebase_saved(&self.current.data)?;
        from.pop();
        to.push(std::mem::replace(&mut self.current, next));
        self.invalidate();
        Ok(())
    }

    pub fn buffer(&mut self, path: String, text: Option<String>) -> Result<(), SaveError> {
        if self.session().document_id(&path).is_none() {
            return Err(invalid("Unknown document"));
        }
        if let Some(text) = text {
            self.buffers.insert(path, text);
        } else {
            self.buffers.remove(&path);
        }
        self.diagnostics.clear();
        self.invalidate();
        Ok(())
    }
    /// Commit a checked language edit as a single step. Reject a conflicting
    /// or malformed batch without changing any existing working buffers.
    pub fn apply_document_edits(
        &mut self,
        edits: BTreeMap<String, String>,
    ) -> Result<(), SaveError> {
        let mut buffers = self.buffers.clone();
        buffers.extend(edits);
        let data = self.session().with_text(&buffers).map_err(|issues| {
            invalid(
                &issues
                    .into_iter()
                    .map(|d| format!("{}: {}", d.path, d.message))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })?;
        let mut focus = self.focus().clone();
        focus.reconcile(&data);
        self.buffers.clear();
        self.publish(Snapshot {
            data: Arc::new(data),
            focus,
        });
        Ok(())
    }
    pub fn apply_text(&mut self) -> Result<(), &Diagnostics> {
        if self.buffers.is_empty() {
            return Ok(());
        }
        match self.session().with_text(&self.buffers) {
            Ok(data) => {
                let mut focus = self.focus().clone();
                focus.reconcile(&data);
                self.buffers.clear();
                self.publish(Snapshot {
                    data: Arc::new(data),
                    focus,
                });
                Ok(())
            }
            Err(errors) => {
                self.diagnostics = errors;
                Err(&self.diagnostics)
            }
        }
    }

    pub fn include_document(&mut self, path: &str) -> Result<(), SaveError> {
        self.ready()?;
        let data = self.session().including(path).map_err(|errors| {
            self.diagnostics = errors;
            invalid("Cannot include this document. See problems.")
        })?;
        self.publish(Snapshot {
            data: Arc::new(data),
            focus: self.focus().clone(),
        });
        Ok(())
    }
    pub fn reload(&mut self, paths: &[String]) -> Result<(), SaveError> {
        self.ready()?;
        let data = self.session().reload(paths).map_err(|errors| {
            self.diagnostics = errors;
            invalid("Could not load external changes. See problems.")
        })?;
        // An older save completion cannot restore a pre-reload baseline.
        self.generation += 1;
        let mut focus = self.focus().clone();
        focus.reconcile(&data);
        self.publish(Snapshot {
            data: Arc::new(data),
            focus,
        });
        Ok(())
    }

    /// Resolve the exact observation shown by the host. A successful reload
    /// supersedes only its own pending buffer, and can be undone.
    pub fn resolve_external(
        &mut self,
        revision: &str,
        change: &ExternalChange,
        resolution: Resolution,
    ) -> Result<(), SaveError> {
        self.require(revision)?;
        let data = self
            .session()
            .resolve_external(change, resolution)
            .map_err(|errors| {
                self.diagnostics = errors;
                invalid("Could not resolve the external change. See problems.")
            })?;
        self.generation += 1;
        if resolution == Resolution::Reload {
            let mut focus = self.focus().clone();
            focus.reconcile(&data);
            self.buffers.remove(change.path());
            self.publish(Snapshot {
                data: Arc::new(data),
                focus,
            });
        } else {
            self.current.data = Arc::new(data);
            self.invalidate();
        }
        Ok(())
    }

    /// Hand a snapshot to the host's serial save worker. A newer accepted
    /// edit may arrive while this worker is syncing files.
    pub fn prepare_save(&self, documents: Vec<DocumentId>) -> Result<Save, SaveError> {
        self.save_request(Some(documents))
    }

    /// Save all pending changes, including document removals whose IDs
    /// no longer occur in the list of live project documents.
    pub fn prepare_save_all(&self) -> Result<Save, SaveError> {
        self.save_request(None)
    }

    fn save_request(&self, documents: Option<Vec<DocumentId>>) -> Result<Save, SaveError> {
        self.ready()?;
        Ok(Save {
            instance: self.instance,
            generation: self.generation,
            data: self.snapshot(),
            documents,
        })
    }
    pub fn finish_save(&mut self, saved: Saved) -> Result<Vec<String>, SaveError> {
        if self.instance != saved.instance || self.generation != saved.generation {
            return Err(invalid("Obsolete save completion"));
        }
        self.generation += 1;
        // A stale job may have actually replaced files. Incorporate only
        // their disk baseline, never its old accepted edits or selection.
        Arc::make_mut(&mut self.current.data).rebase_saved(&saved.data)?;
        self.save_error = saved.result.as_ref().err().map(ToString::to_string);
        self.invalidate();
        saved.result
    }
}

pub struct Save {
    instance: Uuid,
    generation: usize,
    data: Arc<ProjectSession>,
    documents: Option<Vec<DocumentId>>,
}
pub struct Saved {
    instance: Uuid,
    generation: usize,
    data: ProjectSession,
    result: Result<Vec<String>, SaveError>,
}
impl Save {
    pub fn run(self) -> Saved {
        let mut data = Arc::unwrap_or_clone(self.data);
        let result = match self.documents {
            Some(ids) => data.save_subset(&ids),
            None => data.save(),
        };
        Saved {
            instance: self.instance,
            generation: self.generation,
            data,
            result,
        }
    }
}
