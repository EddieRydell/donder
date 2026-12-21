//! Boundary for explicit working text and external file updates. Callers own
//! pending (possibly invalid) text until a replacement session is accepted.
use super::*;
use std::io;
/// Observation carried from conflict notification to the user's decision.
/// A replacement is authorized only for this exact disk and document state.
#[derive(Clone)]
pub struct ExternalChange {
    root: PathBuf,
    path: String,
    disk: Option<Arc<str>>,
    saved: Option<u64>,
    working: Option<u64>,
}
impl ExternalChange {
    pub fn path(&self) -> &str {
        &self.path
    }
    pub fn source(&self) -> Option<&str> {
        self.disk.as_deref()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Reload,
    KeepWorkingCopy,
}

fn issue(path: &str, message: impl Into<String>) -> Diagnostics {
    vec![diagnostic(
        path,
        "",
        Code::Read,
        local(Span::default(), message),
    )]
}
impl ProjectSession {
    /// Return captured text, or serialize a typed edit on demand. Never
    /// serialize an unloaded body.
    pub fn text(&self, id: DocumentId) -> Result<String, SaveError> {
        let d = self
            .document(id)
            .ok_or_else(|| SaveError::Invalid("Unknown document".into()))?;
        if !d.source_current {
            self.print(d)
        } else {
            Ok(d.source.to_string())
        }
    }

    pub(super) fn read_path(&self, path: &str) -> io::Result<String> {
        let file = fs_err::canonicalize(self.root.join(path))?;
        if !file.starts_with(&self.root) {
            return Err(io::Error::other("Document leaves the project root"));
        }
        fs_err::read_to_string(file)
    }
    pub(super) fn disk_text(&self, path: &str) -> Result<Option<String>, SaveError> {
        match self.read_path(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SaveError::Write(self.root.join(path), e)),
        }
    }

    pub(super) fn unchanged(&self, path: &str) -> Result<bool, SaveError> {
        Ok(self.disk_text(path)?.as_deref() == self.saved.get(path).map(|s| s.bytes.as_ref()))
    }

    pub fn external_changes(&self) -> Result<Vec<String>, SaveError> {
        Ok(self
            .external_conflicts()?
            .into_iter()
            .map(|c| c.path)
            .collect())
    }

    /// Capture both overwritten and deleted files. Changes are observations
    /// only, never authorization to discard edits or overwrite newer bytes.
    pub fn external_conflicts(&self) -> Result<Vec<ExternalChange>, SaveError> {
        let mut changed = vec![];
        if self.root.as_os_str().is_empty() {
            return Ok(changed);
        }
        for path in self.paths.keys().chain(self.retired.keys()) {
            let disk = self.disk_text(path)?;
            let saved = self.saved.get(path);
            if disk.as_deref() != saved.map(|s| s.bytes.as_ref()) {
                changed.push(ExternalChange {
                    root: self.root.clone(),
                    path: path.clone(),
                    disk: disk.map(Arc::from),
                    saved: saved.map(|s| s.revision),
                    working: self.paths.get(path).map(|id| self.documents[id.0].revision),
                });
            }
        }
        Ok(changed)
    }

    /// Capture even an unchanged file before an explicit discard.
    pub fn observe_document(&self, path: &str) -> Result<ExternalChange, SaveError> {
        let id = self
            .document_id(path)
            .ok_or_else(|| SaveError::Invalid("Unknown document".into()))?;
        Ok(ExternalChange {
            root: self.root.clone(),
            path: path.to_owned(),
            disk: self.disk_text(path)?.map(Arc::from),
            saved: self.saved.get(path).map(|s| s.revision),
            working: Some(self.documents[id.0].revision),
        })
    }
    /// A resolved working copy still needs an explicit save. Recheck the
    /// observed bytes here and verify them again in the ordinary save path.
    pub fn resolve_external(
        &self,
        change: &ExternalChange,
        resolution: Resolution,
    ) -> Result<Self, Diagnostics> {
        let path = &change.path;
        let id = self.document_id(path);
        if self.root != change.root
            || change.working != id.map(|i| self.documents[i.0].revision)
            || change.saved != self.saved.get(path).map(|s| s.revision)
            || self
                .disk_text(path)
                .map_err(|e| issue(path, e.to_string()))?
                .as_deref()
                != change.source()
        {
            return Err(issue(
                path,
                "The file changed again. Review the latest conflict.",
            ));
        }
        if resolution == Resolution::Reload {
            let text = change.source().ok_or_else(|| {
                issue(
                    path,
                    "The file was deleted. Keep the working copy to recreate it.",
                )
            })?;
            return self.replace_buffers(&BTreeMap::from([(path.clone(), text.to_owned())]), true);
        }
        let mut next = self.clone();
        if let Some(id) = id {
            if next.documents[id.0].state == State::Deferred {
                next.demand(next.documents[id.0].declarations[0])?;
            }
            next.documents[id.0].mark_dirty();
        }
        if let Some(bytes) = &change.disk {
            next.saved.insert(
                path.clone(),
                Capture {
                    created: false,
                    bytes: bytes.clone(),
                    revision: fresh_revision(),
                },
            );
        } else {
            next.saved.remove(path);
            next.retired.remove(path);
        }
        Ok(next)
    }

    /// Rebuild a complete candidate from an explicit text edit, retaining
    /// each file's saved baseline for later stale-write detection.
    pub fn with_text(&self, edits: &BTreeMap<String, String>) -> Result<Self, Diagnostics> {
        self.replace_buffers(edits, false)
    }
    /// Refresh only named clean documents from disk. Invalid text is a
    /// rejection; both the accepted session and the file stay available.
    pub fn reload(&self, paths: &[String]) -> Result<Self, Diagnostics> {
        if self.root.as_os_str().is_empty() {
            return Err(issue(ROOT, "No project directory"));
        }
        let mut edits = BTreeMap::new();
        for path in paths {
            let doc = self
                .document_id(path)
                .and_then(|id| self.document(id))
                .ok_or_else(|| issue(path, "Unknown document"))?;
            if doc.dirty {
                return Err(issue(path, "Unsaved changes conflict with reload"));
            }
            let source = self
                .read_path(path)
                .map_err(|e| issue(path, e.to_string()))?;
            edits.insert(path.clone(), source);
        }
        self.replace_buffers(&edits, true)
    }
    fn replace_buffers(
        &self,
        edits: &BTreeMap<String, String>,
        external: bool,
    ) -> Result<Self, Diagnostics> {
        for path in edits.keys() {
            if !valid_path(path) || !path.ends_with(".donder") || self.retired.contains_key(path) {
                return Err(issue(path, "Invalid working copy path"));
            }
        }
        let mut next = load::read(self.root.clone(), Some(self), &|path| {
            if let Some(text) = edits.get(path) {
                return Ok(text.clone());
            }
            if let Some(id) = self.document_id(path) {
                return self.text(id).map_err(io::Error::other);
            }
            if self.root.as_os_str().is_empty() || self.retired.contains_key(path) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("Missing document <{path}>"),
                ));
            }
            self.read_path(path)
        })?;
        for path in edits.keys() {
            if !next.paths.contains_key(path) {
                return Err(issue(path, "Edited document is unreachable"));
            }
        }
        for (_, d) in self.documents() {
            if d.dirty && !next.paths.contains_key(&d.path) {
                return Err(issue(&d.path, "Edit makes an unsaved document unreachable"));
            }
        }
        next.together.clone_from(&self.together);
        next.retired.clone_from(&self.retired);
        // Becoming unreachable by text is not a request to delete a file.
        // Keep its baseline so undo can readmit it without creating it anew.
        for (path, capture) in &self.saved {
            if !next.paths.contains_key(path) {
                next.saved.insert(path.clone(), capture.clone());
            }
        }
        let mut changed = Vec::new();
        let mut demand = Vec::new();
        for (i, d) in next
            .documents
            .iter_mut()
            .enumerate()
            .filter(|(_, d)| !d.path.is_empty())
        {
            let edited = edits.contains_key(&d.path);
            if edited && d.state == State::Deferred {
                demand.extend_from_slice(&d.declarations);
            }
            if !edited && let Some(old) = self.paths.get(&d.path).and_then(|id| self.document(*id))
            {
                // Neither the source nor the saved version of a sibling
                // changed when another document was checked.
                d.revision = old.revision;
                d.dirty = old.dirty;
                if let Some(saved) = self.saved.get(&d.path) {
                    next.saved.insert(d.path.clone(), saved.clone());
                } else {
                    next.saved.remove(&d.path);
                }
                continue;
            }
            if external && edited {
                continue;
            }
            if let Some(saved) = self.saved.get(&d.path) {
                next.saved.insert(d.path.clone(), saved.clone());
                d.dirty = d.source != saved.bytes;
                if !d.dirty {
                    d.revision = saved.revision;
                }
            } else if self.paths.contains_key(&d.path) || edited {
                next.saved.remove(&d.path);
                d.dirty = true;
            }
            if d.dirty && edited {
                changed.push(DocumentId(i));
            }
        }
        for id in demand {
            next.demand(id)?;
        }
        next.couple(changed);
        Ok(next)
    }
}
