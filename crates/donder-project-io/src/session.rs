//! A session keeps ownership and the captured sources outside the model.
//! Loading has two passes. A document is visible before any import is followed.
use crate::{codec, data};
use donder_frontend::syntax::{Diagnostic as Local, Span};
use donder_model::{
    Problem, Project,
    data::{Id, Target},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

mod binding;
mod clipboard;
mod edit;
mod load;
mod orphans;
mod prepare;
mod resources;
mod save;
mod text;
pub use load::{load, load_documents, recover};
pub(crate) use save::write_file;
pub use save::{SaveError, encode};
pub use text::{ExternalChange, Resolution};
pub const ROOT: &str = "project.data.donder";
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct DocumentId(pub usize);
#[derive(Clone, Debug)]
pub struct Import {
    pub alias: String,
    pub documents: Vec<DocumentId>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Script,
    Data,
    Deferred,
}
#[derive(Clone)]
pub struct Document {
    pub path: String,
    pub declarations: Vec<Id>,
    pub imports: Vec<Import>,
    pub state: State,
    source: Arc<str>,
    // False after a typed change until the next print at a text or save boundary.
    source_current: bool,
    dirty: bool,
    revision: u64,
}
fn fresh_revision() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}
impl Document {
    /// Opaque identity for matching an editor buffer to its accepted document.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    // Vacant slots retain identity numbering across removal and text edits.
    fn vacant() -> Self {
        Self {
            path: String::new(),
            declarations: vec![],
            imports: vec![],
            state: State::Data,
            source: Arc::from(""),
            source_current: false,
            dirty: false,
            revision: fresh_revision(),
        }
    }
    fn changed(&mut self) {
        self.source_current = false;
        self.mark_dirty();
    }
    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.revision = fresh_revision();
    }
    fn capture(&self, created: bool) -> Capture {
        Capture {
            created,
            bytes: self.source.clone(),
            revision: self.revision,
        }
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn dirty(&self) -> bool {
        self.dirty
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Code {
    Read,
    Syntax,
    Duplicate,
    Name,
    Import,
    Type,
    Validation,
    MissingAsset,
    UnreachableDocument,
    AssetConversion,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    Error,
    Warning,
}
#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Position {
    pub line: usize,
    pub character: usize,
}
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub path: String,
    pub code: Code,
    pub severity: Severity,
    pub start: Position,
    pub end: Position,
    pub message: String,
    pub fix: Option<String>,
    pub related: Vec<(String, Position)>,
}
pub type Diagnostics = Vec<Diagnostic>;
fn at(text: &str, offset: usize) -> Position {
    let before = &text[..text.floor_char_boundary(offset.min(text.len()))];
    Position {
        line: before.bytes().filter(|&c| c == b'\n').count(),
        character: before
            .rsplit('\n')
            .next()
            .unwrap_or("")
            .encode_utf16()
            .count(),
    }
}
fn diagnostic(path: &str, text: &str, code: Code, d: Local) -> Diagnostic {
    Diagnostic {
        path: path.into(),
        code,
        severity: Severity::Error,
        start: at(text, d.span.start),
        end: at(text, d.span.end),
        message: d.message,
        fix: d.fix,
        related: vec![],
    }
}
fn local(span: Span, s: impl Into<String>) -> Local {
    Local {
        span,
        message: s.into(),
        fix: None,
    }
}
fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', '<', '>', '\r', '\n', '\0', ':'])
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}
pub(crate) fn valid_name(s: &str) -> bool {
    s.starts_with(|ch: char| ch.is_ascii_lowercase())
        && s.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && !matches!(s, "none" | "import" | "from" | "true" | "false")
}
#[derive(Clone)]
struct Address {
    doc: DocumentId,
    span: Span,
    kind: Target,
}
#[derive(Clone)]
struct Capture {
    // Undo removes paths created by saving a new document or a move.
    // Merely importing a file already on disk never takes ownership of it.
    created: bool,
    bytes: Arc<str>,
    // Snapshots share the token until their typed or textual content changes.
    revision: u64,
}
#[derive(Clone)]
pub struct ProjectSession {
    pub project: Project,
    root: PathBuf,
    documents: Vec<Document>,
    owners: Vec<Address>,
    paths: BTreeMap<String, DocumentId>,
    // Last accepted bytes on disk, independent of working text and typed edits.
    saved: BTreeMap<String, Capture>,
    retired: BTreeMap<String, DocumentId>,
    together: Vec<BTreeSet<DocumentId>>,
    pub warnings: Diagnostics,
    assets: BTreeMap<Id, Vec<(String, Span)>>,
}
impl ProjectSession {
    pub fn pending_removals(&self) -> impl Iterator<Item = &str> {
        self.retired.keys().map(String::as_str)
    }
    pub fn documents(&self) -> impl Iterator<Item = (DocumentId, &Document)> {
        self.documents
            .iter()
            .enumerate()
            .filter(|(_, d)| !d.path.is_empty())
            .map(|(i, d)| (DocumentId(i), d))
    }
    pub fn document(&self, id: DocumentId) -> Option<&Document> {
        self.documents.get(id.0).filter(|d| !d.path.is_empty())
    }
    pub fn document_id(&self, path: &str) -> Option<DocumentId> {
        self.paths.get(path).copied()
    }
    pub fn owner(&self, id: Id) -> Option<DocumentId> {
        self.project.names.get(&id)?;
        self.owners.get(id.0).map(|a| a.doc)
    }
    pub fn path(&self) -> &Path {
        &self.root
    }
    pub fn find(&self, kind: Target, name: &str) -> Option<Id> {
        self.project
            .names
            .iter()
            .find(|(i, n)| self.owners[i.0].kind == kind && *n == name)
            .map(|(&id, _)| id)
    }
    fn issue(&self, owner: Id, p: Problem) -> Diagnostics {
        let a = &self.owners[owner.0];
        let d = &self.documents[a.doc.0];
        vec![diagnostic(
            &d.path,
            &d.source,
            Code::Validation,
            local(a.span, p.message),
        )]
    }
    fn validation(&self, p: Problem) -> Diagnostics {
        let owner = if p.owner.0 < self.owners.len() {
            p.owner
        } else {
            self.project.root
        };
        self.issue(owner, p)
    }
}
