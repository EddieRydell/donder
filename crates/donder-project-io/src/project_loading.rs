use crate::diagnostics::push_diagnostic;
use crate::loader::Loader;
use crate::{
    IoDiagnostic, IoDiagnosticCode, IoDiagnosticSeverity, PROJECT_ROOT_FILE, ProjectCheckCache,
    ProjectCheckReport, ProjectWorkspace, analysis,
};
use camino::{Utf8Path, Utf8PathBuf};
use fs_err as fs;
use indexmap::IndexSet;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;

type TextMap = std::collections::BTreeMap<Utf8PathBuf, String>;

/// Immutable buffers shared by an editor, its checker and its language server.
pub type SharedSources = std::collections::BTreeMap<Utf8PathBuf, Arc<String>>;

/// Texts read from disk. They can be edited as overrides or frozen into a
/// snapshot without copying the file contents.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SourceOverrides(TextMap);

impl<const N: usize> From<[(Utf8PathBuf, String); N]> for SourceOverrides {
    fn from(items: [(Utf8PathBuf, String); N]) -> Self {
        Self(items.into())
    }
}
impl std::ops::Deref for SourceOverrides {
    type Target = TextMap;
    fn deref(&self) -> &TextMap {
        &self.0
    }
}
impl std::ops::DerefMut for SourceOverrides {
    fn deref_mut(&mut self) -> &mut TextMap {
        &mut self.0
    }
}
impl<'a> IntoIterator for &'a SourceOverrides {
    type Item = (&'a Utf8PathBuf, &'a String);
    type IntoIter = std::collections::btree_map::Iter<'a, Utf8PathBuf, String>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}
impl From<SourceOverrides> for Arc<SharedSources> {
    fn from(disk: SourceOverrides) -> Self {
        Arc::new(
            disk.0
                .into_iter()
                .map(|(path, text)| (path, Arc::new(text)))
                .collect(),
        )
    }
}

pub fn project_source_texts(root: &Utf8Path) -> io::Result<SourceOverrides> {
    use rayon::prelude::*;
    // Preserve inventory order, including which unreadable file is reported.
    let paths = analysis::project_file_inventory(root)
        .into_iter()
        .filter(|path| path.extension() == Some("donder"))
        .collect::<Vec<_>>();
    paths
        .into_par_iter()
        .map(|path| fs::read_to_string(root.join(&path)).map(|text| (path, text)))
        .collect::<Vec<_>>()
        .into_iter()
        .collect::<io::Result<_>>()
        .map(SourceOverrides)
}

/// Read project source files needed eagerly in the desktop editor: all scripts,
/// the project root, and small data documents (`< MIN_DEFER_BYTES`). Large
/// unopened sequence files stay on disk until opened or edited.
pub fn project_editor_source_texts(root: &Utf8Path) -> io::Result<SourceOverrides> {
    use rayon::prelude::*;
    let root_file = Utf8Path::new(PROJECT_ROOT_FILE);
    let paths = analysis::project_file_inventory(root)
        .into_iter()
        .filter(|path| {
            if path.extension() != Some("donder") {
                return false;
            }
            if path.as_path() == root_file
                || crate::source_document_format(path) != crate::SourceDocumentFormat::Data
            {
                return true;
            }
            fs::metadata(root.join(path))
                .map(|meta| meta.len() < crate::check_cache::MIN_DEFER_BYTES)
                .unwrap_or(true)
        })
        .collect::<Vec<_>>();
    paths
        .into_par_iter()
        .map(|path| fs::read_to_string(root.join(&path)).map(|text| (path, text)))
        .collect::<Vec<_>>()
        .into_iter()
        .collect::<io::Result<_>>()
        .map(SourceOverrides)
}

/// Agent operations may only address portable project files. Never follow a
/// link into another directory, including when creating a new document.
pub fn check_source_path(root: &Utf8Path, relative: &Utf8Path) -> Result<(), String> {
    crate::validate_document_path(relative.as_str())?;
    let mut path = root.to_owned();
    for part in relative.components() {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_symlink() || !(meta.is_file() || meta.is_dir()) => {
                return Err(format!("Unsupported source path: {relative}"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(())
}

pub fn agent_sources(root: &Utf8Path) -> Result<SharedSources, String> {
    let mut sources = SharedSources::new();
    for path in analysis::project_file_inventory(root)
        .into_iter()
        .filter(|path| path.extension() == Some("donder"))
    {
        check_source_path(root, &path)?;
        let text = fs::read_to_string(root.join(&path)).map_err(|e| e.to_string())?;
        sources.insert(path, Arc::new(text));
    }
    Ok(sources)
}

/// Each document's text during one check, read once: its override, or the
/// file under the project root.
pub(crate) struct SourceTexts {
    root: Utf8PathBuf,
    disk: bool,
    texts: HashMap<Utf8PathBuf, io::Result<Arc<String>>>,
}

impl SourceTexts {
    pub(crate) fn new(workspace: &ProjectWorkspace, overrides: &SharedSources) -> Self {
        Self {
            root: workspace.root.clone(),
            disk: workspace.tree().is_none(),
            texts: overrides
                .iter()
                .map(|(path, text)| (path.clone(), Ok(text.clone())))
                .collect(),
        }
    }

    /// The text of the document at project-relative `path`.
    pub(crate) fn shared(&mut self, path: &Utf8Path) -> Result<&Arc<String>, &io::Error> {
        let root = &self.root;
        self.texts
            .entry(path.to_path_buf())
            .or_insert_with(|| {
                if self.disk {
                    fs::read_to_string(root.join(path)).map(Arc::new)
                } else {
                    Err(io::ErrorKind::NotFound.into())
                }
            })
            .as_ref()
    }

    /// Whether a document exists at `path`: overridden, read, or on disk.
    pub(crate) fn exists(&self, path: &Utf8Path) -> bool {
        self.texts.get(path).map_or_else(
            || self.disk && self.root.join(path).is_file(),
            |text| text.is_ok(),
        )
    }

    /// The paths with text that is not a file's: overrides of documents.
    fn overridden(&self) -> impl Iterator<Item = &Utf8PathBuf> {
        self.texts.keys()
    }
}

/// Check the project at `root`: load it, and diagnose every document. Texts in
/// `overrides` stand in for the files at their paths. `cache` keeps the
/// readings and resolved shows that remain valid across checks.
pub fn check_project(
    root: &Utf8Path,
    overrides: &TextMap,
    cache: &mut ProjectCheckCache,
) -> ProjectCheckReport {
    let shared = overrides
        .iter()
        .map(|(path, text)| (path.clone(), Arc::new(text.clone())))
        .collect();
    check_shared_project(root, &shared, cache)
}

/// Check a snapshot without duplicating its source text.
pub fn check_shared_project(
    root: &Utf8Path,
    overrides: &SharedSources,
    cache: &mut ProjectCheckCache,
) -> ProjectCheckReport {
    check(root, overrides, cache, false, None)
}

/// Desktop check. Index large standalone shows by declaration until opened.
/// Full project checks continue to validate every body.
pub fn check_editor_project(
    root: &Utf8Path,
    overrides: &SharedSources,
    cache: &mut ProjectCheckCache,
) -> ProjectCheckReport {
    check(root, overrides, cache, true, None)
}

pub fn check_workspace(
    workspace: ProjectWorkspace,
    overrides: &SharedSources,
    cache: &mut ProjectCheckCache,
) -> ProjectCheckReport {
    let root = workspace.root.clone();
    check(&root, overrides, cache, false, Some(workspace))
}
fn check(
    root: &Utf8Path,
    overrides: &SharedSources,
    cache: &mut ProjectCheckCache,
    editor: bool,
    mount: Option<ProjectWorkspace>,
) -> ProjectCheckReport {
    let mut texts = SourceTexts {
        root: root.to_owned(),
        disk: mount.as_ref().is_none_or(|w| w.tree().is_none()),
        texts: overrides
            .iter()
            .map(|(p, t)| (p.clone(), Ok(t.clone())))
            .collect(),
    };
    let mut diagnostics = Vec::new();
    let mut checked_scripts = IndexSet::new();
    let mut index = crate::ProjectIndex::default();
    let workspace = mount
        .map_or_else(|| ProjectWorkspace::new(root), Ok)
        .map_err(|message| {
            vec![IoDiagnostic::error(
                PROJECT_ROOT_FILE,
                None,
                IoDiagnosticCode::DonderLoad,
                message,
            )]
        });
    let disk = if !texts.disk {
        Default::default()
    } else {
        analysis::project_file_inventory(root)
    };
    let inventory = disk
        .into_iter()
        .chain(texts.overridden().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    // Spread parsing across cores. In editor mode, large clean data documents
    // on disk are probed by header prefix + metadata stamp so hundreds of
    // megabytes of sequence bodies never enter RAM until opened.
    let disk_data_paths: Vec<Utf8PathBuf> = inventory
        .iter()
        .filter(|path| {
            matches!(
                crate::source_document_format(path),
                crate::SourceDocumentFormat::Data
            ) && !overrides.contains_key(*path)
        })
        .cloned()
        .collect();
    let scripts = inventory
        .iter()
        .filter(|path| crate::source_document_format(path) == crate::SourceDocumentFormat::Script)
        .filter_map(|path| Some((path.clone(), Arc::clone(texts.shared(path).ok()?))))
        .collect();
    let disk_root = texts.disk.then_some(root);
    cache.read_ahead(disk_root, overrides, &disk_data_paths, scripts, editor);
    let compiled = match workspace {
        Ok(workspace) => {
            let mut loader = Loader::new(workspace, texts, std::mem::take(cache), editor);
            let result = loader.load();
            checked_scripts = std::mem::take(&mut loader.checked_scripts);
            index = loader.links.take();
            index.finish();
            for diagnostic in loader.diagnostics.take() {
                push_diagnostic(&mut diagnostics, diagnostic);
            }
            (texts, *cache) = loader.into_texts_and_cache();
            result
        }
        Err(errors) => Err(errors),
    };
    let compiled = compiled
        .map_err(|errors| {
            for diagnostic in errors {
                push_diagnostic(&mut diagnostics, diagnostic);
            }
        })
        .ok();
    let active_documents = compiled.as_ref().map(|compiled| {
        compiled
            .source
            .documents
            .keys()
            .chain(compiled.quarantined.keys())
            .map(|id| id.path().to_path_buf())
            .collect::<IndexSet<_>>()
    });
    let recovery = analysis::analyze_project_documents(
        root,
        inventory,
        &mut texts,
        &checked_scripts,
        active_documents.as_ref(),
        cache,
        &mut diagnostics,
    );
    if let Some(compiled) = &compiled {
        crate::inclusion::unreferenced_documents(compiled, &recovery, &mut diagnostics);
    }
    if editor {
        index.deferred = cache.deferred_documents();
    }
    cache.finish(
        compiled
            .as_ref()
            .is_some_and(|session| session.quarantined.is_empty()),
    );
    analysis::sort_diagnostics(&mut diagnostics);
    let session = if editor {
        compiled
    } else {
        compiled.filter(|_| {
            !diagnostics
                .iter()
                .any(|d| d.severity == IoDiagnosticSeverity::Error)
        })
    };
    ProjectCheckReport {
        session,
        recovery,
        diagnostics,
        index,
    }
}
