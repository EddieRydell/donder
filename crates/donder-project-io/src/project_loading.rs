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

pub type SourceOverrides = std::collections::BTreeMap<Utf8PathBuf, String>;

pub fn project_source_texts(root: &Utf8Path) -> io::Result<SourceOverrides> {
    analysis::project_file_inventory(root)
        .into_iter()
        .filter(|path| path.extension() == Some("donder"))
        .map(|path| fs::read_to_string(root.join(&path)).map(|text| (path, text)))
        .collect()
}

/// Each document's text during one check, read once: its override, or the
/// file under the project root.
pub(crate) struct SourceTexts {
    root: Utf8PathBuf,
    texts: HashMap<Utf8PathBuf, io::Result<String>>,
}

impl SourceTexts {
    pub(crate) fn new(root: &Utf8Path, overrides: &SourceOverrides) -> Self {
        Self {
            root: root.to_path_buf(),
            texts: overrides
                .iter()
                .map(|(path, text)| (path.clone(), Ok(text.clone())))
                .collect(),
        }
    }

    /// The text of the document at project-relative `path`.
    pub(crate) fn text(&mut self, path: &Utf8Path) -> Result<&str, &io::Error> {
        let root = &self.root;
        self.texts
            .entry(path.to_path_buf())
            .or_insert_with(|| fs::read_to_string(root.join(path)))
            .as_deref()
    }

    /// Whether a document exists at `path`: overridden, read, or on disk.
    pub(crate) fn exists(&self, path: &Utf8Path) -> bool {
        self.texts
            .get(path)
            .map_or_else(|| self.root.join(path).is_file(), |text| text.is_ok())
    }

    /// The paths with text that is not a file's: overrides of documents.
    fn overridden(&self) -> impl Iterator<Item = &Utf8PathBuf> {
        self.texts.keys()
    }
}

/// Check the project at `root`: load it, and diagnose every document. Texts in
/// `overrides` stand in for the files at their paths. `cache` keeps the
/// documents read in earlier checks, so a caller that checks repeatedly, as an
/// editor does after each edit, parses only the documents that changed.
pub fn check_project(
    root: &Utf8Path,
    overrides: &SourceOverrides,
    cache: &mut ProjectCheckCache,
) -> ProjectCheckReport {
    let mut texts = SourceTexts::new(root, overrides);
    let mut diagnostics = Vec::new();
    let mut checked_scripts = IndexSet::new();
    let mut index = crate::ProjectIndex::default();
    let workspace = ProjectWorkspace::new(root).map_err(|message| {
        vec![IoDiagnostic::error(
            PROJECT_ROOT_FILE,
            None,
            IoDiagnosticCode::DonderLoad,
            message,
        )]
    });
    let inventory = analysis::project_file_inventory(root)
        .into_iter()
        .chain(texts.overridden().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    // Every data document is read below anyway, by the load or by the
    // analysis of documents nothing imports; reading them all first spreads
    // the parsing over the cores.
    let ahead = inventory
        .iter()
        .filter(|path| {
            matches!(
                crate::source_document_format(path),
                crate::SourceDocumentFormat::Data
            )
        })
        .filter_map(|path| Some((path.clone(), texts.text(path).ok()?.to_owned())))
        .collect();
    cache.read_ahead(ahead);
    let compiled = match workspace {
        Ok(workspace) => {
            let mut loader = Loader::new(workspace, texts, std::mem::take(cache));
            let result = loader.load();
            checked_scripts = std::mem::take(&mut loader.checked_scripts);
            index.links = loader.links.take().into_iter().collect();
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
            .map(|id| id.path().to_path_buf())
            .collect::<IndexSet<_>>()
    });
    let paths = inventory
        .into_iter()
        .chain(texts.overridden().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    let recovery = analysis::analyze_project_documents(
        root,
        paths,
        &mut texts,
        &checked_scripts,
        active_documents.as_ref(),
        cache,
        &mut diagnostics,
    );
    if let Some(compiled) = &compiled {
        crate::inclusion::unreferenced_documents(compiled, &recovery, &mut diagnostics);
    }
    cache.finish();
    analysis::sort_diagnostics(&mut diagnostics);
    let session = compiled.filter(|_| {
        !diagnostics
            .iter()
            .any(|d| d.severity == IoDiagnosticSeverity::Error)
    });
    ProjectCheckReport {
        session,
        recovery,
        diagnostics,
        index,
    }
}
