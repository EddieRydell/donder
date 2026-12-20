//! Sequence items on the system clipboard, as project-language text: a data
//! document beside the project's that declares one `Sequence` holding them,
//! with the imports its references need. Copying prints it with the
//! canonical printer; pasting reads it as the loader reads any document.
use crate::address::DocumentId;
use crate::loader::Loader;
use crate::{ExportProjectError, ProjectCheckCache, ProjectSession};
use camino::Utf8PathBuf;
use donder_language::values::Identifier;
use donder_model::{Sequence, SequenceId};

/// The name the clipboard's sequence is declared under.
const DECLARED: &str = "clipboard";

/// `sequence` as the text of a document of its own, which refers to the
/// project's objects through imports.
pub fn write_sequence_clipboard(
    session: &ProjectSession,
    sequence: Sequence,
) -> Result<String, String> {
    let mut session = session.clone();
    let document = clipboard_document(&session);
    let name = Identifier::new(DECLARED.to_string()).map_err(|error| format!("{error:?}"))?;
    let id = SequenceId(session.new_id());
    session
        .source
        .add_data_document(document.path().to_owned(), vec![(id.into(), name.clone())])?;
    let addresses = session.addresses();
    let mut targets = std::collections::BTreeSet::new();
    sequence.for_each_reference(id, &mut |_, target| {
        targets.insert(&addresses[&target]);
    });
    let encode = || -> Result<String, ExportProjectError> {
        for target in targets {
            let kind = session.declared_kind(target);
            crate::imports::ensure_document_can_reference_source(
                &mut session,
                &document,
                kind,
                target,
            )?;
        }
        let encoder = crate::document::encode::Encoder {
            session: &session,
            addresses: &addresses,
            document: &document,
        };
        let imports =
            crate::document::save::data_imports(&document, &session.source.documents[&document])?;
        let mut data = encoder.sequence(&sequence)?;
        data.clips = sequence
            .composition
            .clips
            .iter()
            .map(|clip| encoder.clip(&sequence.composition, clip))
            .collect::<Result<_, _>>()?;
        Ok(crate::document::write(
            imports,
            &[(name, crate::document::Declaration::Sequence(data))],
            &[],
        ))
    };
    encode().map_err(|error| error.to_string())
}

/// Resolve against the current session. Plain clipboard text is ignored.
pub fn read_sequence_clipboard(
    session: &ProjectSession,
    text: &str,
) -> Result<Option<Sequence>, String> {
    let mut overrides = crate::SharedSources::new();
    let text = std::sync::Arc::new(text.to_owned());
    let document = clipboard_document(session);
    overrides.insert(document.path().to_path_buf(), text.clone());
    let mut cache = ProjectCheckCache::default();
    let read = cache.read(document.path(), &text);
    if !read.diagnostics.is_empty()
        || !matches!(
            read.document.declarations.as_slice(),
            [(_, _, crate::document::Declaration::Sequence(_))]
        )
    {
        return Ok(None);
    }
    let mut loader = Loader::new(
        session.source.workspace.clone(),
        crate::project_loading::SourceTexts::new(session.source.project_root(), &overrides),
        cache,
    );
    loader
        .detached_sequence(session, &document, &read.document.imports)
        .map(Some)
        .map_err(|errors| {
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        })
}

/// A path beside the project's documents that none of them, and no file,
/// has.
fn clipboard_document(session: &ProjectSession) -> DocumentId {
    let path = |stem: &str| {
        Utf8PathBuf::from(format!(
            "{stem}{}",
            donder_frontend::data::DATA_DOCUMENT_SUFFIX
        ))
    };
    let stem = donder_language::unique_name(DECLARED, |stem| {
        let path = path(stem);
        session
            .source
            .documents
            .contains_key(&DocumentId::new(path.clone()))
            || session.source.project_root().join(&path).exists()
    });
    DocumentId::new(path(stem.as_str()))
}
