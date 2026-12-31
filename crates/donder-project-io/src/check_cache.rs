//! Data documents read by earlier project checks. A check reads each data
//! document once. Large unopened sequences on disk only read their short
//! header prefix so hundreds of megabytes of curve data stay out of RAM.
use crate::document::{self, ParsedDocument};
use camino::{Utf8Path, Utf8PathBuf};
use donder_frontend::CheckedDocument;
use donder_frontend::Diagnostic;
use donder_frontend::check_script;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::sync::Arc;
use std::time::SystemTime;

/// Standalone sequence files at or above this byte size are deferred in editor
/// mode until opened, keeping their bodies out of RAM.
pub const MIN_DEFER_BYTES: u64 = 64 * 1024;

/// Maximum bytes read from disk when probing a large sequence's header.
const HEADER_PROBE_BYTES: usize = 16 * 1024;

/// A data document's declarations and every syntax and schema error in it.
#[derive(Debug)]
pub(crate) struct ReadDocument {
    pub(crate) document: ParsedDocument,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// File metadata stamp used to detect disk edits without reading file bodies.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DiskStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl DiskStamp {
    fn of(path: &Utf8Path) -> Option<Self> {
        let meta = fs_err::metadata(path).ok()?;
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

#[derive(Debug)]
enum CachedSource {
    /// Full document text in memory (from an override or a loaded/small file).
    Full {
        text: Arc<String>,
        stamp: Option<DiskStamp>,
    },
    /// Only the header prefix of a deferred on-disk sequence, validated by its
    /// file metadata stamp so the full file is never read until opened.
    DiskHeader {
        stamp: DiskStamp,
        header: Arc<String>,
    },
}

impl CachedSource {
    fn text(&self) -> Arc<String> {
        match self {
            Self::Full { text, .. } => Arc::clone(text),
            Self::DiskHeader { header, .. } => Arc::clone(header),
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Full { text, .. } => text.as_str(),
            Self::DiskHeader { header, .. } => header.as_str(),
        }
    }

    fn is_disk_header(&self) -> bool {
        matches!(self, Self::DiskHeader { .. })
    }
}

/// Readings kept between checks. Entries a check did not use are dropped when
/// it finishes.
#[derive(Debug, Default)]
pub struct ProjectCheckCache {
    requested: std::collections::HashSet<Utf8PathBuf>,
    documents: HashMap<Utf8PathBuf, CachedDocument>,
    scripts: crate::SharedSources,
    compiled: HashMap<Utf8PathBuf, CheckedDocument>,
    pub(crate) previous: Option<Box<donder_model::DonderProject>>,
    pub(crate) sequences: HashMap<Utf8PathBuf, crate::loader::CachedSequence>,
}

#[derive(Debug)]
struct CachedDocument {
    source: CachedSource,
    read: Arc<ReadDocument>,
    used: bool,
}

enum ParseJob {
    Memory {
        path: Utf8PathBuf,
        text: Arc<String>,
        defer: bool,
    },
    DiskHeader {
        path: Utf8PathBuf,
        absolute: Utf8PathBuf,
        stamp: DiskStamp,
    },
    DiskFull {
        path: Utf8PathBuf,
        absolute: Utf8PathBuf,
        stamp: DiskStamp,
    },
}

impl ProjectCheckCache {
    /// Keep opened and edited documents fully checked across text changes.
    pub fn request_document(&mut self, path: &Utf8Path) {
        self.requested.insert(path.to_owned());
    }

    /// A script compiles independently of the importing project. Session
    /// IDs and links are still rebuilt for every changed declaration graph.
    pub(crate) fn check_script(
        &mut self,
        path: &Utf8Path,
        source: &Arc<String>,
    ) -> Result<CheckedDocument, Vec<Diagnostic>> {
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

    /// Return the entry prepared by [`Self::read_ahead`] (either a full text
    /// or a tiny deferred disk header), marking it used.
    pub(crate) fn read_cached(
        &mut self,
        path: &Utf8Path,
    ) -> Option<(Arc<String>, Arc<ReadDocument>)> {
        let cached = self.documents.get_mut(path)?;
        cached.used = true;
        Some((cached.source.text(), Arc::clone(&cached.read)))
    }

    pub(crate) fn is_disk_deferred(&self, path: &Utf8Path) -> bool {
        self.documents
            .get(path)
            .is_some_and(|cached| cached.read.document.deferred() && cached.source.is_disk_header())
    }

    /// The reading of `text`, the current text of the document at `path`.
    pub(crate) fn read(&mut self, path: &Utf8Path, text: &Arc<String>) -> Arc<ReadDocument> {
        if let Some(cached) = self.documents.get_mut(path)
            && let CachedSource::Full { text: old, .. } = &cached.source
            && (Arc::ptr_eq(old, text) || old == text)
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
                source: CachedSource::Full {
                    text: Arc::clone(text),
                    stamp: None,
                },
                read: Arc::clone(&read),
                used: true,
            },
        );
        read
    }

    /// Read-ahead helper for in-memory texts only (used when loading deferred bodies).
    pub(crate) fn read_ahead_texts(
        &mut self,
        documents: crate::SharedSources,
        scripts: crate::SharedSources,
        editor: bool,
    ) {
        self.read_ahead(None, &documents, &[], scripts, editor);
    }

    /// Reuse a resolved body only while the whole declaration graph is
    /// stable. A script, layout, library, import or declaration change can
    /// change both session ids and the source locations stored in links.
    ///
    /// Clean large sequences on disk (`root.is_some()`) are probed using only
    /// their short header prefix + file metadata stamp, avoiding loading
    /// hundreds of megabytes of curve data into RAM.
    pub(crate) fn read_ahead(
        &mut self,
        root: Option<&Utf8Path>,
        overrides: &crate::SharedSources,
        disk_data_paths: &[Utf8PathBuf],
        scripts: crate::SharedSources,
        editor: bool,
    ) {
        let mut all_paths: BTreeSet<&Utf8PathBuf> = BTreeSet::new();
        for path in overrides.keys() {
            if matches!(
                crate::source_document_format(path),
                crate::SourceDocumentFormat::Data
            ) {
                all_paths.insert(path);
            }
        }
        for path in disk_data_paths {
            all_paths.insert(path);
        }

        let mut stable = self.scripts == scripts && self.documents.len() == all_paths.len();
        self.compiled.retain(|path, _| {
            scripts.contains_key(path) && scripts.get(path) == self.scripts.get(path)
        });
        self.scripts = scripts;

        let mut jobs = Vec::new();
        for path in &all_paths {
            if let Some(text) = overrides.get(*path) {
                let (had_old, unchanged, old_deferred) = match self.documents.get(*path) {
                    Some(old) => {
                        let same = match &old.source {
                            CachedSource::Full { text: old_text, .. } => {
                                Arc::ptr_eq(old_text, text) || old_text == text
                            }
                            CachedSource::DiskHeader { .. } => false,
                        };
                        (true, same, old.read.document.deferred())
                    }
                    None => (false, false, false),
                };
                if editor && had_old && !unchanged {
                    self.request_document(path);
                }
                let defer = editor
                    && (text.len() as u64) >= MIN_DEFER_BYTES
                    && path.as_path() != Utf8Path::new(crate::PROJECT_ROOT_FILE)
                    && !self.requested.contains(*path);
                if had_old && unchanged && (defer || !old_deferred) {
                    continue;
                }
                jobs.push(ParseJob::Memory {
                    path: (*path).clone(),
                    text: Arc::clone(text),
                    defer,
                });
                continue;
            }

            let Some(root) = root else {
                continue;
            };
            let absolute = root.join(path);
            let Some(stamp) = DiskStamp::of(&absolute) else {
                continue;
            };
            let defer = editor
                && stamp.len >= MIN_DEFER_BYTES
                && path.as_path() != Utf8Path::new(crate::PROJECT_ROOT_FILE)
                && !self.requested.contains(*path);
            let old = self.documents.get(*path);
            if let Some(old) = old {
                match &old.source {
                    CachedSource::DiskHeader {
                        stamp: old_stamp, ..
                    } if defer && *old_stamp == stamp => continue,
                    CachedSource::Full {
                        stamp: Some(old_stamp),
                        ..
                    } if !defer && *old_stamp == stamp && !old.read.document.deferred() => continue,
                    _ => {}
                }
            }
            if defer {
                jobs.push(ParseJob::DiskHeader {
                    path: (*path).clone(),
                    absolute,
                    stamp,
                });
            } else {
                jobs.push(ParseJob::DiskFull {
                    path: (*path).clone(),
                    absolute,
                    stamp,
                });
            }
        }

        for (path, cached) in parse(jobs) {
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
                    if let Some(text) = overrides.get(&path) {
                        return Some(ParseJob::Memory {
                            path,
                            text: Arc::clone(text),
                            defer: false,
                        });
                    }
                    let absolute = root?.join(&path);
                    let stamp = DiskStamp::of(&absolute)?;
                    Some(ParseJob::DiskFull {
                        path,
                        absolute,
                        stamp,
                    })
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
        self.documents[path].source.as_str()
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

fn parse(jobs: Vec<ParseJob>) -> Vec<(Utf8PathBuf, CachedDocument)> {
    jobs.into_par_iter()
        .filter_map(|job| match job {
            ParseJob::Memory { path, text, defer } => {
                let (document, diagnostics) =
                    if defer && let Some(header) = ParsedDocument::sequence_header(&text) {
                        (header, Vec::new())
                    } else {
                        document::read(&text)
                    };
                Some((
                    path,
                    CachedDocument {
                        source: CachedSource::Full { text, stamp: None },
                        read: Arc::new(ReadDocument {
                            document,
                            diagnostics,
                        }),
                        used: false,
                    },
                ))
            }
            ParseJob::DiskHeader {
                path,
                absolute,
                stamp,
            } => {
                if let Some(prefix) = read_prefix_utf8(&absolute, HEADER_PROBE_BYTES)
                    && let Some((document, end)) = ParsedDocument::sequence_header_prefix(&prefix)
                {
                    let header = Arc::new(prefix[..end].to_string());
                    return Some((
                        path,
                        CachedDocument {
                            source: CachedSource::DiskHeader { stamp, header },
                            read: Arc::new(ReadDocument {
                                document,
                                diagnostics: Vec::new(),
                            }),
                            used: false,
                        },
                    ));
                }
                let text = Arc::new(fs_err::read_to_string(&absolute).ok()?);
                let (document, diagnostics) = document::read(&text);
                Some((
                    path,
                    CachedDocument {
                        source: CachedSource::Full {
                            text,
                            stamp: Some(stamp),
                        },
                        read: Arc::new(ReadDocument {
                            document,
                            diagnostics,
                        }),
                        used: false,
                    },
                ))
            }
            ParseJob::DiskFull {
                path,
                absolute,
                stamp,
            } => {
                let text = Arc::new(fs_err::read_to_string(&absolute).ok()?);
                let (document, diagnostics) = document::read(&text);
                Some((
                    path,
                    CachedDocument {
                        source: CachedSource::Full {
                            text,
                            stamp: Some(stamp),
                        },
                        read: Arc::new(ReadDocument {
                            document,
                            diagnostics,
                        }),
                        used: false,
                    },
                ))
            }
        })
        .collect()
}

fn read_prefix_utf8(path: &Utf8Path, limit: usize) -> Option<String> {
    let file = fs_err::File::open(path).ok()?;
    let mut bytes = Vec::with_capacity(limit.min(4096));
    file.take(limit as u64).read_to_end(&mut bytes).ok()?;
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(error) => {
            let valid_up_to = error.utf8_error().valid_up_to();
            // Only accept truncation if a multi-byte char was split right at the limit.
            if error.utf8_error().error_len().is_none() {
                let mut bytes = error.into_bytes();
                bytes.truncate(valid_up_to);
                String::from_utf8(bytes).ok()
            } else {
                None
            }
        }
    }
}
