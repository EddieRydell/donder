//! Data documents read by earlier project checks. A check reads each data
//! document once. Large shows are kept as typed data instead of retaining a
//! second, decoded tree of every clip.
use crate::document::{self, ParsedDocument};
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::compiler::Diagnostic;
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
    documents: HashMap<Utf8PathBuf, CachedDocument>,
    scripts: crate::SharedSources,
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
    /// The reading of `text`, the current text of the document at `path`.
    pub(crate) fn read(&mut self, path: &Utf8Path, text: &Arc<String>) -> Arc<ReadDocument> {
        if let Some(cached) = self.documents.get_mut(path)
            && &cached.text == text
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
    ) {
        let mut stable = self.scripts == scripts && self.documents.len() == documents.len();
        self.scripts = scripts;
        let fresh = documents
            .iter()
            .filter(|(path, text)| {
                self.documents
                    .get(*path)
                    .is_none_or(|old| &old.text != *text)
            })
            .map(|(path, text)| (path.clone(), Arc::clone(text)))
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
                matches!(one.2, document::Declaration::Sequence(_))
                    && matches!(two.2, document::Declaration::Sequence(_))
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
                .filter_map(|(path, _)| Some((path.clone(), Arc::clone(documents.get(&path)?))))
                .collect();
            self.documents.extend(parse(invalidated));
        }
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

fn parse(documents: Vec<(Utf8PathBuf, Arc<String>)>) -> Vec<(Utf8PathBuf, CachedDocument)> {
    documents
        .into_par_iter()
        .map(|(path, text)| {
            let (document, diagnostics) = document::read(&text);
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
