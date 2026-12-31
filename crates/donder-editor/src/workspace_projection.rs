use std::collections::BTreeMap;

use camino::{Utf8Path, Utf8PathBuf};

use crate::dto::{
    ObjectKind, WorkspaceEntry, WorkspaceEntryKind, WorkspaceEntryPlainRole, WorkspaceEntryRole,
    WorkspaceOperation,
};
use donder_project_io::{ProjectRecovery, ProjectSession, SourceDocumentFormat};

fn canonical_relative_path(path: &Utf8Path) -> Utf8PathBuf {
    Utf8PathBuf::from(path.as_str().replace(std::path::MAIN_SEPARATOR, "/"))
}

/// Every file and folder under `root`, with each document and its folders.
fn workspace_paths<'a>(
    mut paths: BTreeMap<Utf8PathBuf, WorkspaceEntryKind>,
    documents: impl Iterator<Item = &'a Utf8Path>,
) -> BTreeMap<Utf8PathBuf, WorkspaceEntryKind> {
    for document in documents {
        let document = canonical_relative_path(document);
        let mut current = Utf8PathBuf::new();
        for component in document.components() {
            let camino::Utf8Component::Normal(part) = component else {
                continue;
            };
            current = canonical_relative_path(&current.join(part));
            let kind = if current == document {
                WorkspaceEntryKind::File
            } else {
                WorkspaceEntryKind::Directory
            };
            paths.entry(current.clone()).or_insert(kind);
        }
    }
    paths
}

/// What a document is to the explorer: its format and its first object.
struct DocumentRole {
    format: SourceDocumentFormat,
    first_object: Option<ObjectKind>,
}

fn role(
    path: &Utf8Path,
    kind: WorkspaceEntryKind,
    document: Option<DocumentRole>,
    audio_extensions: &[&str],
) -> WorkspaceEntryRole {
    let plain = WorkspaceEntryRole::Entry;
    if kind == WorkspaceEntryKind::Directory {
        return plain(WorkspaceEntryPlainRole::Directory);
    }
    if path == Utf8Path::new(donder_project_io::PROJECT_ROOT_FILE) {
        return plain(WorkspaceEntryPlainRole::Entrypoint);
    }
    match document {
        Some(DocumentRole {
            first_object: Some(kind),
            ..
        }) => WorkspaceEntryRole::Object(kind),
        Some(DocumentRole {
            format: SourceDocumentFormat::Script,
            ..
        }) => WorkspaceEntryRole::Object(ObjectKind::Script),
        Some(_) => plain(WorkspaceEntryPlainRole::File),
        None if path.extension().is_some_and(|extension| {
            audio_extensions
                .iter()
                .any(|audio| extension.eq_ignore_ascii_case(audio))
        }) =>
        {
            plain(WorkspaceEntryPlainRole::Audio)
        }
        None => plain(WorkspaceEntryPlainRole::File),
    }
}

fn entry(
    path: Utf8PathBuf,
    kind: WorkspaceEntryKind,
    role: WorkspaceEntryRole,
    operations: Vec<WorkspaceOperation>,
    operation_explanation: Option<String>,
) -> WorkspaceEntry {
    WorkspaceEntry {
        name: path
            .file_name()
            .map(ToString::to_string)
            .unwrap_or_else(|| path.to_string()),
        parent: path.parent().map(Utf8Path::to_string).unwrap_or_default(),
        path: canonical_relative_path(&path).to_string(),
        kind,
        role,
        operations,
        operation_explanation,
    }
}

const ROOT_FIXED: &str = "project.data.donder must remain at the project root.";

pub fn workspace_entries(
    session: &ProjectSession,
    paths: BTreeMap<Utf8PathBuf, WorkspaceEntryKind>,
    audio_extensions: &[&str],
) -> Vec<WorkspaceEntry> {
    let documents = session
        .source()
        .documents()
        .keys()
        .chain(
            session
                .quarantined()
                .iter()
                .filter(|(_, entry)| !entry.missing)
                .map(|(id, _)| id),
        )
        .map(|id| id.path());
    workspace_paths(paths, documents)
        .into_iter()
        .map(|(path, kind)| {
            let doc_id = donder_project_io::DocumentId::new(path.clone());
            let document = session
                .source()
                .documents()
                .get(&doc_id)
                .map(|document| DocumentRole {
                    format: document.format(),
                    first_object: document
                        .objects()
                        .first()
                        .map(|object| object.kind().into()),
                })
                .or_else(|| {
                    session
                        .quarantined()
                        .get(&doc_id)
                        .map(|document| DocumentRole {
                            format: document.format,
                            first_object: document.objects.first().map(|object| object.kind.into()),
                        })
                });
            let role = role(&path, kind, document, audio_extensions);
            let fixed = role == WorkspaceEntryRole::Entry(WorkspaceEntryPlainRole::Entrypoint);
            let mut operations = vec![match kind {
                WorkspaceEntryKind::Directory => WorkspaceOperation::Create,
                WorkspaceEntryKind::File => WorkspaceOperation::Open,
            }];
            if !fixed {
                operations.extend([
                    WorkspaceOperation::Rename,
                    WorkspaceOperation::Move,
                    WorkspaceOperation::Delete,
                ]);
            }
            let explanation = fixed.then(|| ROOT_FIXED.to_string());
            entry(path, kind, role, operations, explanation)
        })
        .collect()
}

pub fn recovery_workspace_entries(
    recovery: &ProjectRecovery,
    paths: BTreeMap<Utf8PathBuf, WorkspaceEntryKind>,
    audio_extensions: &[&str],
) -> Vec<WorkspaceEntry> {
    let documents = recovery.documents.keys().map(Utf8PathBuf::as_path);
    workspace_paths(paths, documents)
        .into_iter()
        .map(|(path, kind)| {
            let document = recovery.documents.get(&path).map(|document| DocumentRole {
                format: document.format,
                first_object: document.objects.first().map(|object| object.kind.into()),
            });
            let role = role(&path, kind, document, audio_extensions);
            let fixed = role == WorkspaceEntryRole::Entry(WorkspaceEntryPlainRole::Entrypoint);
            let operations = match kind {
                WorkspaceEntryKind::File => vec![WorkspaceOperation::Open],
                WorkspaceEntryKind::Directory => Vec::new(),
            };
            let explanation = if fixed {
                ROOT_FIXED
            } else {
                "Project-model operations are disabled until project errors are fixed."
            };
            entry(path, kind, role, operations, Some(explanation.to_string()))
        })
        .collect()
}
