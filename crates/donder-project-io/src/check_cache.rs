//! Data documents read by earlier project checks. A check reads each data
//! document once, and a later check reuses the reading of every document whose
//! text is unchanged, so an edit to one document parses only that document.
use crate::document::{self, ParsedDocument};
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::compiler::Diagnostic;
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
}

#[derive(Debug)]
struct CachedDocument {
    text: String,
    read: Arc<ReadDocument>,
    used: bool,
}

impl ProjectCheckCache {
    /// The reading of `text`, the current text of the document at `path`.
    pub(crate) fn read(&mut self, path: &Utf8Path, text: &str) -> Arc<ReadDocument> {
        if let Some(cached) = self.documents.get_mut(path)
            && cached.text == text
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
                text: text.to_string(),
                read: Arc::clone(&read),
                used: true,
            },
        );
        read
    }

    /// Read every one of `documents`, paths with their current texts, that
    /// this cache does not already hold, spread over the cores. Readings a
    /// check then does not use are dropped by [`Self::finish`] as usual.
    pub(crate) fn read_ahead(&mut self, documents: Vec<(Utf8PathBuf, String)>) {
        let fresh = documents
            .into_iter()
            .filter(|(path, text)| {
                self.documents
                    .get(path)
                    .is_none_or(|cached| &cached.text != text)
            })
            .collect::<Vec<_>>();
        let workers = std::thread::available_parallelism()
            .map_or(1, |count| count.get())
            .min(fresh.len());
        if workers <= 1 {
            return;
        }
        let next = std::sync::atomic::AtomicUsize::new(0);
        let read = std::thread::scope(|scope| {
            let handles = (0..workers)
                .map(|_| {
                    let (next, fresh) = (&next, &fresh);
                    scope.spawn(move || {
                        let mut done = Vec::new();
                        loop {
                            let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some((_, text)) = fresh.get(index) else {
                                return done;
                            };
                            let (document, diagnostics) = document::read(text);
                            done.push((
                                index,
                                ReadDocument {
                                    document,
                                    diagnostics,
                                },
                            ));
                        }
                    })
                })
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .flat_map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
                })
                .collect::<Vec<_>>()
        });
        let mut fresh = fresh.into_iter().map(Some).collect::<Vec<_>>();
        for (index, reading) in read {
            let Some((path, text)) = fresh[index].take() else {
                unreachable!("each document is read once")
            };
            self.documents.insert(
                path,
                CachedDocument {
                    text,
                    read: Arc::new(reading),
                    used: false,
                },
            );
        }
    }

    pub(crate) fn finish(&mut self) {
        self.documents
            .retain(|_, cached| std::mem::take(&mut cached.used));
    }
}
