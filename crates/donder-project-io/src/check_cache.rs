//! Data documents read by earlier project checks. A check reads each data
//! document once. Large shows are kept as typed data instead of retaining a
//! second, decoded tree of every clip.
use crate::document::{self, ParsedDocument};
use camino::{Utf8Path, Utf8PathBuf};
use donder_compiler::elaborate::check_script;
use donder_language::checked::CheckedDefinition;
use donder_language::script::Diagnostic;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::collections::HashMap;
use std::sync::Arc;

/// A data document's declarations and every syntax and schema error in it.
#[derive(Debug)]
pub(crate) struct ReadDocument {
    pub(crate) document: ParsedDocument,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Readings kept between checks. Entries a check did not use are dropped when
/// it finishes.
#[derive(Debug, Default)]
pub struct ProjectCheckCache {
    requested: std::collections::HashSet<Utf8PathBuf>,
    documents: HashMap<Utf8PathBuf, CachedDocument>,
    scripts: crate::SharedSources,
    compiled: HashMap<Utf8PathBuf, Vec<CheckedDefinition>>,
    pub(crate) previous: Option<Box<donder_model::DonderProject>>,
    pub(crate) sequences: HashMap<Utf8PathBuf, crate::loader::CachedSequence>,
}

#[derive(Debug)]
struct CachedDocument {
    text: Arc<String>,
    read: Arc<ReadDocument>,
    used: bool,
}

impl ProjectCheckCache {
    /// Keep opened and edited documents fully checked across text changes.
    pub fn request_document(&mut self, path: &Utf8Path) {
        self.requested.insert(path.to_owned());
    }

    /// A script compiles independently of the importing project. Session
    /// IDs and links are still rebuilt for every changed declaration graph.
    pub(crate) fn compile(
        &mut self,
        path: &Utf8Path,
        source: &Arc<String>,
    ) -> Result<Vec<CheckedDefinition>, Vec<Diagnostic>> {
        if self.scripts.get(path) != Some(source) {
            return check_script(source);
        }
        if let Some(definitions) = self.compiled.get(path) {
            return Ok(definitions.clone());
        }
        let definitions = check_script(source)?;
        self.compiled.insert(path.to_owned(), definitions.clone());
        Ok(definitions)
    }

    /// The reading of `text`, the current text of the document at `path`.
    pub(crate) fn read(&mut self, path: &Utf8Path, text: &Arc<String>) -> Arc<ReadDocument> {
        if let Some(cached) = self.documents.get_mut(path)
            && (Arc::ptr_eq(&cached.text, text) || &cached.text == text)
        {
            cached.used = true;
            return Arc::clone(&cached.read);
        }
        let (document, diagnostics) = document::read(text);
        let read = Arc::new(ReadDocument {
            document,
            diagnostics,
        });
        self.documents.insert(
            path.to_path_buf(),
            CachedDocument {
                text: Arc::clone(text),
                read: Arc::clone(&read),
                used: true,
            },
        );
        read
    }

    /// Reuse a resolved body only while the whole declaration graph is
    /// stable. A script, layout, library, import or declaration change can
    /// change both session ids and the source locations stored in links.
    pub(crate) fn read_ahead(
        &mut self,
        documents: crate::SharedSources,
        scripts: crate::SharedSources,
        editor: bool,
    ) {
        let mut stable = self.scripts == scripts && self.documents.len() == documents.len();
        self.compiled.retain(|path, _| {
            scripts.contains_key(path) && scripts.get(path) == self.scripts.get(path)
        });
        self.scripts = scripts;
        // Small files cost little to check and give immediate diagnostics.
        const MIN_DEFER_BYTES: usize = 64 * 1024;
        let fresh = documents
            .iter()
            .filter_map(|(path, text)| {
                let old = self.documents.get(path);
                let unchanged =
                    old.is_some_and(|old| Arc::ptr_eq(&old.text, text) || old.text == *text);
                if editor && old.is_some() && !unchanged {
                    self.request_document(path);
                }
                let defer = editor
                    && text.len() >= MIN_DEFER_BYTES
                    && path != Utf8Path::new(crate::PROJECT_ROOT_FILE)
                    && !self.requested.contains(path);
                if self
                    .documents
                    .get(path)
                    .is_some_and(|old| unchanged && (defer || !old.read.document.deferred()))
                {
                    return None;
                }
                Some((path.clone(), Arc::clone(text), defer))
            })
            .collect();
        for (path, cached) in parse(fresh) {
            let old = self.documents.insert(path.clone(), cached);
            stable &= old.is_some_and(|old| {
                let before = &old.read.document;
                let after = &self.documents[&path].read.document;
                let [one] = before.declarations.as_slice() else {
                    return false;
                };
                let [two] = after.declarations.as_slice() else {
                    return false;
                };
                one.2.kind() == donder_model::ObjectKind::Sequence
                    && two.2.kind() == donder_model::ObjectKind::Sequence
                    && one.0.value == two.0.value
                    && before.imports == after.imports
            });
            self.sequences.remove(&path);
        }
        if !stable {
            self.previous = None;
            let invalidated = self
                .sequences
                .drain()
                .filter_map(|(path, _)| {
                    Some((path.clone(), Arc::clone(documents.get(&path)?), false))
                })
                .collect();
            self.documents.extend(parse(invalidated));
        }
    }

    pub(crate) fn deferred_documents(&self) -> Vec<crate::DocumentId> {
        let mut documents: Vec<_> = self
            .documents
            .iter()
            .filter(|(_, cached)| cached.used && cached.read.document.deferred())
            .map(|(path, _)| crate::DocumentId::new(path.clone()))
            .collect();
        documents.sort_by(|a, b| a.path().cmp(b.path()));
        documents
    }

    pub(crate) fn sequence_text(&self, path: &Utf8Path) -> &str {
        self.documents[path].text.as_str()
    }

    /// Resolution no longer needs the decoded clip and mark lists. Keep
    /// only the declarations for scopes and recovery. A failing validation
    /// reads the offending file again for the precise member location.
    pub(crate) fn release_bodies(&mut self) {
        let docs = &mut self.documents;
        let sequences = &self.sequences;
        use rayon::prelude::*;
        docs.par_iter_mut().for_each(|(path, cached)| {
            if sequences.contains_key(path)
                && let Some(read) = Arc::get_mut(&mut cached.read)
                && let [(_, _, document::Declaration::Sequence(sequence))] =
                    read.document.declarations.as_mut_slice()
            {
                sequence.clips = Vec::new();
                sequence.marks = Vec::new();
            }
        });
    }

    pub(crate) fn finish(&mut self, valid: bool) {
        if !valid {
            self.previous = None;
            self.sequences.clear();
        }
        self.documents.retain(|path, cached| {
            std::mem::take(&mut cached.used)
                && (self.sequences.contains_key(path)
                    || !cached
                        .read
                        .document
                        .declarations
                        .iter()
                        .any(|(_, _, decl)| matches!(decl, document::Declaration::Sequence(_))))
        });
    }
}

fn parse(documents: Vec<(Utf8PathBuf, Arc<String>, bool)>) -> Vec<(Utf8PathBuf, CachedDocument)> {
    documents
        .into_par_iter()
        .map(|(path, text, defer)| {
            let (document, diagnostics) =
                if defer && let Some(header) = ParsedDocument::sequence_header(&text) {
                    (header, Vec::new())
                } else {
                    document::read(&text)
                };
            let read = Arc::new(ReadDocument {
                document,
                diagnostics,
            });
            (
                path,
                CachedDocument {
                    text,
                    read,
                    used: false,
                },
            )
        })
        .collect()
}
