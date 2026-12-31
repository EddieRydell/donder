//! The documents the server knows: the client's open texts over the project's
//! files on disk, and the last check of the project they form.
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use camino::{Utf8Path, Utf8PathBuf};
use donder_project_io::DocumentId;
use donder_project_io::{
    IoDiagnostic, PROJECT_ROOT_FILE, ProjectCheckCache, ProjectCheckReport, ProjectIndex,
    ProjectSession, SharedSources, check_shared_project,
};
use indexmap::IndexMap;

use crate::document::Document;
use crate::text::{file_uri, uri_path};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Data,
    Script,
    Other,
}

pub(crate) fn kind(uri: &str) -> Kind {
    let path = uri.split(['?', '#']).next().unwrap_or(uri);
    if path.ends_with(donder_frontend::data::DATA_DOCUMENT_SUFFIX) {
        Kind::Data
    } else if path.ends_with(donder_frontend::data::SCRIPT_SUFFIX) {
        Kind::Script
    } else {
        Kind::Other
    }
}

/// Whether a project-relative path is a Donder document, data or script,
/// which the project check reads.
fn is_source(relative: &Utf8Path) -> bool {
    relative
        .as_str()
        .ends_with(donder_frontend::data::SCRIPT_SUFFIX)
}

/// A host that keeps its own copies of project documents and checks the
/// project itself, as the desktop does with its working copies. The server
/// then never checks: it publishes the host's latest check.
pub trait DocumentSource: Send {
    /// A document's text, by project-relative path.
    fn text(&self, relative: &Utf8Path) -> Option<String>;
    /// Whether a document exists without loading its text into memory.
    fn exists(&self, relative: &Utf8Path) -> bool {
        self.text(relative).is_some()
    }
    /// The host's latest project check.
    fn check(&self) -> Option<Arc<ProjectCheck>>;
}

/// A project check and the document texts it read over disk.
#[derive(Clone)]
pub struct ProjectCheck {
    root: Utf8PathBuf,
    pub(crate) diagnostics: Vec<IoDiagnostic>,
    index: ProjectIndex,
    deferred: HashMap<DocumentId, OnceLock<ProjectIndex>>,
    script_indexes: Arc<Mutex<HashMap<DocumentId, Arc<ProjectIndex>>>>,
    complete: OnceLock<Result<ProjectIndex, String>>,
    texts: Arc<SharedSources>,
    session: Option<Arc<ProjectSession>>,
}

impl ProjectCheck {
    /// The check `report` of the project at `root` with `texts` over disk.
    pub fn new(
        root: &Utf8Path,
        texts: Arc<SharedSources>,
        diagnostics: Vec<IoDiagnostic>,
        index: ProjectIndex,
        session: Option<Arc<ProjectSession>>,
    ) -> Self {
        Self {
            root: root.to_path_buf(),
            diagnostics,
            deferred: index
                .deferred_documents()
                .iter()
                .cloned()
                .map(|document| (document, OnceLock::new()))
                .collect(),
            script_indexes: Arc::default(),
            complete: OnceLock::new(),
            index,
            texts,
            session,
        }
    }

    pub(crate) fn session(&self) -> Option<&ProjectSession> {
        self.session.as_deref()
    }

    /// Update the accepted session when deferred shows load without a full recheck.
    pub fn set_session(&mut self, session: Option<Arc<ProjectSession>>) {
        self.session = session;
    }

    /// Opening a deferred show can add diagnostics without a text change.
    pub fn set_diagnostics(&mut self, diagnostics: &[IoDiagnostic]) {
        self.diagnostics.clear();
        self.diagnostics.extend_from_slice(diagnostics);
    }

    /// Targeted cross-deferred index for a script symbol (used by `F2` rename
    /// and Find References): only resolves deferred sequences that import
    /// `script` rather than the entire project.
    pub(crate) fn index_for_script(
        &self,
        script: &DocumentId,
    ) -> Result<Arc<ProjectIndex>, String> {
        if self.deferred.is_empty() {
            return Ok(Arc::new(self.index.clone()));
        }
        if let Ok(cache) = self.script_indexes.lock()
            && let Some(existing) = cache.get(script)
        {
            return Ok(Arc::clone(existing));
        }
        let Some(session) = self.session.as_deref() else {
            return self.complete_index().map(|idx| Arc::new(idx.clone()));
        };
        let importers = donder_project_io::deferred_importers_of(session, script.path());
        let index = if importers.is_empty() {
            Arc::new(self.index.clone())
        } else {
            let mut cache = ProjectCheckCache::default();
            for path in &importers {
                cache.request_document(path);
            }
            let report =
                donder_project_io::check_editor_project(&self.root, &self.texts, &mut cache);
            Arc::new(report.index)
        };
        if let Ok(mut cache) = self.script_indexes.lock() {
            cache.insert(script.clone(), Arc::clone(&index));
        }
        Ok(index)
    }

    /// Navigation in a newly opened file needs only that show's links.
    pub(crate) fn index_for(&self, document: &DocumentId) -> &ProjectIndex {
        if let Some(Ok(index)) = self.complete.get() {
            return index;
        }
        let Some(cell) = self.deferred.get(document) else {
            return &self.index;
        };
        cell.get_or_init(|| {
            let mut cache = ProjectCheckCache::default();
            cache.request_document(document.path());
            donder_project_io::check_editor_project(&self.root, &self.texts, &mut cache).index
        })
    }

    /// A cross-file rename must never use only the visible shows' links.
    pub(crate) fn complete_index(&self) -> Result<&ProjectIndex, String> {
        if self.deferred.is_empty() {
            return Ok(&self.index);
        }
        self.complete
            .get_or_init(|| {
                let report = check_shared_project(
                    &self.root,
                    &self.texts,
                    &mut ProjectCheckCache::default(),
                );
                if report.session.is_none() {
                    let problem = report
                        .diagnostics
                        .iter()
                        .find(|item| {
                            item.severity == donder_project_io::IoDiagnosticSeverity::Error
                        })
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    return Err(format!(
                        "Cannot find all references until the project is valid. {problem}"
                    ));
                }
                Ok(report.index)
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

/// Who checks the project.
pub(crate) enum Checker {
    /// The server, after edits, reusing what earlier checks read.
    Own(Box<ProjectCheckCache>),
    /// The host, which also supplies the documents the client has not opened.
    Host(Arc<dyn DocumentSource + Sync>),
}

impl Default for Checker {
    fn default() -> Self {
        Self::Own(Box::default())
    }
}

#[derive(Default)]
pub(crate) struct Workspace {
    pub checker: Checker,
    pub root: Option<Utf8PathBuf>,
    /// Open documents by URI.
    pub open: IndexMap<String, Arc<Document>>,
    /// Documents read for requests, by URI, until the files may have changed.
    read: RefCell<HashMap<String, Arc<Document>>>,
    pub check: Option<Arc<ProjectCheck>>,
    pub stale: bool,
    /// Documents with published diagnostics, to clear when they have none.
    pub published: BTreeSet<String>,
}

impl Workspace {
    pub(crate) fn with_checker(checker: Checker) -> Self {
        Self {
            checker,
            ..Self::default()
        }
    }

    /// The project-relative path of a URI inside the project.
    pub(crate) fn relative(&self, uri: &str) -> Option<Utf8PathBuf> {
        let path = uri_path(uri)?;
        let relative = path.strip_prefix(self.root.as_ref()?).ok()?;
        // Project-relative paths separate with `/` on every platform.
        Some(Utf8PathBuf::from(
            relative
                .components()
                .map(|component| component.as_str())
                .collect::<Vec<_>>()
                .join("/"),
        ))
    }

    /// The URI of a project-relative path, as the client spelled it when the
    /// document is open.
    pub(crate) fn uri(&self, relative: &Utf8Path) -> Option<String> {
        if let Some(uri) = self
            .open
            .keys()
            .find(|uri| self.relative(uri).as_deref() == Some(relative))
        {
            return Some(uri.clone());
        }
        file_uri(&self.root.as_ref()?.join(relative))
    }

    pub(crate) fn document_uri(&self, document: &DocumentId) -> Option<String> {
        self.uri(document.path())
    }

    pub(crate) fn document_id(&self, uri: &str) -> Option<DocumentId> {
        self.check.as_ref()?;
        Some(DocumentId::new(self.relative(uri)?))
    }

    /// Whether a document exists without reading and caching unopened files.
    pub(crate) fn has_document(&self, uri: &str) -> bool {
        if self.open.contains_key(uri) || self.read.borrow().contains_key(uri) {
            return true;
        }
        let host_exists = match &self.checker {
            Checker::Host(source) => self
                .relative(uri)
                .is_some_and(|relative| source.exists(&relative)),
            Checker::Own(_) => false,
        };
        host_exists || uri_path(uri).is_some_and(|path| path.is_file())
    }

    /// A document: the client's when open, otherwise the host's or the disk's.
    pub(crate) fn document(&self, uri: &str) -> Option<Arc<Document>> {
        if let Some(document) = self.open.get(uri) {
            return Some(Arc::clone(document));
        }
        if let Some(document) = self.read.borrow().get(uri) {
            return Some(Arc::clone(document));
        }
        let host = match &self.checker {
            Checker::Host(source) => self
                .relative(uri)
                .and_then(|relative| source.text(&relative)),
            Checker::Own(_) => None,
        };
        let text = host.or_else(|| fs_err::read_to_string(uri_path(uri)?).ok())?;
        let document = Arc::new(Document::new(kind(uri), text));
        self.read
            .borrow_mut()
            .insert(uri.to_string(), Arc::clone(&document));
        Some(document)
    }

    pub(crate) fn project_document(&self, document: &DocumentId) -> Option<Arc<Document>> {
        self.document(&self.document_uri(document)?)
    }

    /// Files may have changed outside the client.
    pub(crate) fn files_changed(&mut self) {
        self.read.get_mut().clear();
        self.stale = true;
    }

    /// Take the latest check: the host's, or a new one of the open texts
    /// when edits made the last one stale. Returns whether it changed.
    pub(crate) fn refresh(&mut self) -> bool {
        let texts = matches!(self.checker, Checker::Own(_))
            .then(|| self.open_texts())
            .filter(|_| self.stale);
        match &mut self.checker {
            Checker::Host(source) => {
                // A check of another project, such as the one being closed,
                // is not this session's.
                let latest = source
                    .check()
                    .filter(|check| self.root.as_deref().is_some_and(|root| root == check.root));
                let changed = match (&latest, &self.check) {
                    (Some(latest), Some(current)) => !Arc::ptr_eq(latest, current),
                    (latest, current) => latest.is_some() != current.is_some(),
                };
                self.check = latest;
                if changed {
                    self.read.get_mut().clear();
                }
                changed
            }
            Checker::Own(cache) => {
                let Some(texts) = texts else {
                    return false;
                };
                self.stale = false;
                self.read.get_mut().clear();
                let Some(root) = self.root.clone() else {
                    self.check = None;
                    return true;
                };
                let ProjectCheckReport {
                    session,
                    diagnostics,
                    index,
                    ..
                } = check_shared_project(&root, &texts, cache);
                self.check = Some(Arc::new(ProjectCheck::new(
                    &root,
                    Arc::new(texts),
                    diagnostics,
                    index,
                    session.map(Arc::new),
                )));
                true
            }
        }
    }

    /// The open documents' texts, by project-relative path.
    fn open_texts(&self) -> SharedSources {
        self.open
            .iter()
            .filter_map(|(uri, document)| {
                let relative = self.relative(uri)?;
                is_source(&relative).then(|| (relative, Arc::new(document.text().to_string())))
            })
            .collect()
    }

    /// The last check, when every open document still has the text it
    /// checked, so its index locates names in the current texts.
    pub(crate) fn current_check(&self) -> Option<&ProjectCheck> {
        let check = self.check.as_deref()?;
        self.open
            .iter()
            .all(|(uri, document)| match self.relative(uri) {
                Some(relative) if is_source(&relative) => check
                    .texts
                    .get(&relative)
                    .is_some_and(|text| text.as_str() == document.text()),
                _ => true,
            })
            .then_some(check)
    }

    /// The project's diagnostics, by URI.
    pub(crate) fn project_diagnostics(&self) -> IndexMap<String, Vec<IoDiagnostic>> {
        let mut grouped = IndexMap::<String, Vec<IoDiagnostic>>::new();
        if let Some(check) = &self.check {
            for diagnostic in &check.diagnostics {
                if let Some(uri) = self.uri(&diagnostic.path) {
                    grouped.entry(uri).or_default().push(diagnostic.clone());
                }
            }
        }
        grouped
    }

    /// Whether a URI belongs to the checked project.
    pub(crate) fn in_project(&self, uri: &str) -> bool {
        self.relative(uri).is_some()
    }

    /// The project root holding `path`: its nearest ancestor with a root
    /// document.
    pub(crate) fn find_root(path: &Utf8Path) -> Option<Utf8PathBuf> {
        path.ancestors()
            .skip(1)
            .find(|directory| directory.join(PROJECT_ROOT_FILE).is_file())
            .map(Utf8Path::to_path_buf)
    }
}
