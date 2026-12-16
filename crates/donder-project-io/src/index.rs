//! Where each reference in the project's data documents points, recorded while
//! loading resolves them: the language server's definitions, references and
//! renames. Script declarations are named, not located, and the server finds
//! them in its script analysis.
use crate::address::DocumentId;
use donder_language::compiler::TextSpan;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectIndex {
    pub(crate) deferred: Vec<DocumentId>,
    documents: indexmap::IndexMap<DocumentId, std::sync::Arc<DocumentLinks>>,
}

/// One name in a data document and the object it names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Link {
    pub document: DocumentId,
    pub span: TextSpan,
    pub target: LinkTarget,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LinkTarget {
    /// A name declared in a data document: a declaration, an item, a port.
    Data {
        document: DocumentId,
        span: TextSpan,
    },
    /// An import's alias.
    Import {
        document: DocumentId,
        span: TextSpan,
    },
    /// An effect or operator, or one of its members.
    Script {
        document: DocumentId,
        declaration: String,
        member: ScriptMember,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ScriptMember {
    Declaration,
    Param(String),
    Option { param: String, option: String },
    Input(String),
}

/// Most names in a show point to the same few scripts, parameters,
/// layers and fixtures. Keep their owned paths and names once per file.
#[derive(Clone, Debug, Default, PartialEq)]
struct DocumentLinks {
    targets: indexmap::IndexSet<LinkTarget>,
    uses: Vec<Occurrence>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Occurrence {
    start: usize,
    length: u32,
    target: u32,
}

impl Occurrence {
    fn span(self) -> TextSpan {
        TextSpan {
            start: self.start,
            end: self.start + self.length as usize,
        }
    }
}

impl ProjectIndex {
    /// Standalone declarations with no body links in this check.
    pub fn deferred_documents(&self) -> &[DocumentId] {
        &self.deferred
    }

    pub(crate) fn record(&mut self, document: &DocumentId, span: TextSpan, target: LinkTarget) {
        if !self.documents.contains_key(document) {
            self.documents.insert(document.clone(), Default::default());
        }
        let links = std::sync::Arc::make_mut(&mut self.documents[document]);
        let (id, _) = links.targets.insert_full(target);
        links.uses.push(Occurrence {
            start: span.start,
            length: u32::try_from(span.end - span.start)
                .unwrap_or_else(|_| unreachable!("a name fits in 32 bits")),
            target: u32::try_from(id)
                .unwrap_or_else(|_| unreachable!("a document has fewer than 2^32 targets")),
        });
    }

    pub(crate) fn extend(&mut self, other: Self) {
        self.documents.extend(other.documents);
    }

    pub(crate) fn finish(&mut self) {
        for links in self.documents.values_mut() {
            if let Some(links) = std::sync::Arc::get_mut(links) {
                links.uses.sort_unstable();
                links.uses.dedup();
                links.uses.shrink_to_fit();
            }
        }
    }

    /// The link whose name covers the offset, including the end of a name.
    pub fn link_at(&self, document: &DocumentId, offset: usize) -> Option<Link> {
        let links = self.documents.get(document)?;
        // Name tokens in a file do not overlap.
        let index = links.uses.partition_point(|item| item.span().end < offset);
        let item = links.uses.get(index)?;
        (item.start <= offset).then(|| Link {
            document: document.clone(),
            span: item.span(),
            target: links.targets[item.target as usize].clone(),
        })
    }

    /// Every link to the given target.
    pub fn links_to<'a>(&'a self, target: &'a LinkTarget) -> impl Iterator<Item = Link> + 'a {
        self.documents
            .iter()
            .filter_map(move |(document, links)| {
                Some((document, links, links.targets.get_index_of(target)?))
            })
            .flat_map(move |(document, links, id)| {
                links
                    .uses
                    .iter()
                    .filter(move |item| item.target as usize == id)
                    .map(move |item| Link {
                        document: document.clone(),
                        span: item.span(),
                        target: target.clone(),
                    })
            })
    }
}
