use crate::address::{DeclaredObject, DocumentId, SourceIdentity};
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::values::Identifier;
use donder_model::AssetId;
use donder_model::DonderProject;
use donder_model::ObjectId;
use donder_model::ObjectKind;
use indexmap::{IndexMap, IndexSet};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceDocumentFormat {
    /// `*.data.donder`: declarations the GUI edits.
    Data,
    /// `*.donder`: effects and operators.
    Script,
    Other,
}

pub fn source_document_format(path: &Utf8Path) -> SourceDocumentFormat {
    let Some(file_name) = path.file_name() else {
        return SourceDocumentFormat::Other;
    };
    if file_name.ends_with(donder_frontend::data::DATA_DOCUMENT_SUFFIX) {
        SourceDocumentFormat::Data
    } else if file_name.ends_with(donder_frontend::data::SCRIPT_SUFFIX) {
        SourceDocumentFormat::Script
    } else {
        SourceDocumentFormat::Other
    }
}

/// A document that failed to load in editor mode and was isolated beside the
/// valid project so the rest of the project stays usable in the GUI.
#[derive(Clone, Debug, PartialEq)]
pub struct QuarantinedDocument {
    pub path: Utf8PathBuf,
    pub format: SourceDocumentFormat,
    /// Declarations recovered from syntax before failure, if any.
    pub objects: Vec<crate::RecoveryObject>,
    /// Why this document could not be loaded.
    pub diagnostics: Vec<crate::IoDiagnostic>,
    /// True when an import named this path, but the file does not exist on disk.
    pub missing: bool,
}

/// The source inventory declares every typed object once. In an editor
/// session it can also reserve ids for standalone sequence declarations
/// whose bodies have not yet been admitted, and track quarantined documents
/// that failed to load so healthy documents stay editable without overwriting
/// broken files on disk.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSession {
    pub(crate) project: DonderProject,
    pub(crate) source: SourceProject,
    /// Deferred standalone sequences. `None` keeps clean on-disk sequences out
    /// of RAM until opened; `Some(text)` retains in-memory overrides.
    pub(crate) deferred: std::collections::BTreeMap<Utf8PathBuf, Option<std::sync::Arc<String>>>,
    pub(crate) quarantined: IndexMap<DocumentId, QuarantinedDocument>,
}

impl ProjectSession {
    pub fn deferred_sequences(&self) -> impl ExactSizeIterator<Item = &Utf8PathBuf> {
        self.deferred.keys()
    }

    pub fn is_deferred(&self, path: &Utf8Path) -> bool {
        self.deferred.contains_key(path)
    }

    pub fn quarantined(&self) -> &IndexMap<DocumentId, QuarantinedDocument> {
        &self.quarantined
    }

    pub fn is_quarantined(&self, path: &Utf8Path) -> bool {
        self.quarantined
            .contains_key(&DocumentId::new(path.to_path_buf()))
    }

    pub fn has_quarantined(&self) -> bool {
        !self.quarantined.is_empty()
    }

    pub fn project(&self) -> &DonderProject {
        &self.project
    }

    pub fn source(&self) -> &SourceProject {
        &self.source
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceProject {
    pub(crate) workspace: crate::ProjectWorkspace,
    pub(crate) entrypoint: DocumentId,
    pub(crate) documents: IndexMap<DocumentId, SourceDocument>,
    pub(crate) referenced_assets: Vec<ReferencedAsset>,
}

impl SourceProject {
    /// The project's root document.
    pub fn entrypoint(&self) -> &DocumentId {
        &self.entrypoint
    }

    pub fn documents(&self) -> &IndexMap<DocumentId, SourceDocument> {
        &self.documents
    }

    pub fn referenced_assets(&self) -> &[ReferencedAsset] {
        &self.referenced_assets
    }

    /// Register a new project-owned data document declaring `objects`. The
    /// session edit inserts their typed values beside it.
    pub(crate) fn add_data_document(
        &mut self,
        path: Utf8PathBuf,
        objects: Vec<(ObjectId, Identifier)>,
    ) -> Result<DocumentId, String> {
        crate::validate_relative_path(path.as_str())?;
        if objects.is_empty() {
            return Err("A new source document must contain an object.".to_string());
        }
        let document = self.project_document(path.clone());
        if self.documents.contains_key(&document) || self.workspace.exists(&path) {
            return Err("Source document already exists.".to_string());
        }
        let objects = objects
            .into_iter()
            .map(|(id, name)| DeclaredObject::new(id, name))
            .collect();
        let source = SourceDocument::data(Vec::new(), objects)?;
        self.documents.insert(document.clone(), source);
        Ok(document)
    }

    /// Register a new named object in an existing project-owned data document.
    /// The session edit inserts its typed value beside it.
    pub(crate) fn add_object(
        &mut self,
        document: &DocumentId,
        id: ObjectId,
        prefix: &str,
    ) -> Result<SourceIdentity, String> {
        Identifier::new(prefix.to_string())
            .map_err(|_| "Invalid source object prefix.".to_string())?;
        let (_, document, source) = self
            .documents
            .get_full_mut(document)
            .ok_or_else(|| "Source document was not found.".to_string())?;
        if source.format() != SourceDocumentFormat::Data || matches!(id.kind(), ObjectKind::Script)
        {
            return Err("This object requires a data document.".to_string());
        }
        let name = (1_u32..)
            .map(|index| {
                if index == 1 {
                    prefix.to_owned()
                } else {
                    format!("{prefix}_{index}")
                }
            })
            .find(|key| {
                source
                    .objects
                    .iter()
                    .all(|object| object.name.as_str() != key)
            })
            .and_then(|key| Identifier::new(key).ok())
            .ok_or_else(|| "No source object identifiers remain.".to_string())?;
        source.objects.push(DeclaredObject::new(id, name.clone()));
        Ok(SourceIdentity::from_document(
            document.clone(),
            name.as_str().to_string(),
        ))
    }

    /// Declare `id` as `name`; refused when its document already declares
    /// that name. References print the new name when their documents are saved.
    pub(crate) fn rename_object(&mut self, id: ObjectId, name: Identifier) -> Result<(), String> {
        let source = self
            .documents
            .values_mut()
            .find(|source| source.objects.iter().any(|object| object.id == id))
            .ok_or_else(|| "The object is not declared.".to_string())?;
        if source
            .objects
            .iter()
            .any(|object| object.id != id && object.name == name)
        {
            return Err(format!("This file already declares {}.", name.as_str()));
        }
        for object in &mut source.objects {
            if object.id == id {
                object.name = name.clone();
            }
        }
        Ok(())
    }

    /// Stop declaring `id`. The session edit removes its typed object beside
    /// it.
    pub(crate) fn remove_object(&mut self, id: ObjectId) {
        for source in self.documents.values_mut() {
            source.objects.retain(|object| object.id != id);
        }
    }

    pub fn project_root(&self) -> &Utf8Path {
        &self.workspace.root
    }
    pub fn absolute_path(&self, document: &DocumentId) -> Utf8PathBuf {
        self.workspace.root.join(document.path())
    }
    pub fn document_for_workspace_path(&self, path: &Utf8Path) -> Option<DocumentId> {
        crate::validate_relative_path(path.as_str()).ok()?;
        let document = DocumentId::new(path.to_owned());
        self.documents.contains_key(&document).then_some(document)
    }
    pub fn project_document(&self, path: Utf8PathBuf) -> DocumentId {
        DocumentId::new(path)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SourceDocument {
    pub(crate) imports: Vec<ImportEdge>,
    pub(crate) objects: Vec<DeclaredObject>,
    /// A script's text, kept exactly; the GUI never rewrites code. A data
    /// document has none: saving prints it from typed state.
    script: Option<std::sync::Arc<str>>,
}

impl SourceDocument {
    /// A data document with its imports and the objects it declares.
    pub(crate) fn data(
        imports: Vec<ImportEdge>,
        objects: Vec<DeclaredObject>,
    ) -> Result<Self, String> {
        Self::new(imports, objects, None)
    }

    /// A script with its text and the definitions it declares.
    pub(crate) fn script(objects: Vec<DeclaredObject>, source: String) -> Result<Self, String> {
        Self::new(Vec::new(), objects, Some(source.into()))
    }

    fn new(
        imports: Vec<ImportEdge>,
        objects: Vec<DeclaredObject>,
        script: Option<std::sync::Arc<str>>,
    ) -> Result<Self, String> {
        let mut object_ids = IndexSet::new();
        for object in &objects {
            if !object_ids.insert(object.name.clone()) {
                return Err(format!(
                    "duplicate source object `{}`",
                    object.name.as_str()
                ));
            }
            let definition = matches!(object.kind(), ObjectKind::Script);
            if definition != script.is_some() {
                return Err(format!(
                    "source object `{}` is not valid in this document kind",
                    object.name.as_str()
                ));
            }
        }
        Ok(Self {
            imports,
            objects,
            script,
        })
    }

    pub fn imports(&self) -> &[ImportEdge] {
        &self.imports
    }

    pub fn objects(&self) -> &[DeclaredObject] {
        &self.objects
    }

    /// `Data` or `Script`.
    pub fn format(&self) -> SourceDocumentFormat {
        match self.script {
            Some(_) => SourceDocumentFormat::Script,
            None => SourceDocumentFormat::Data,
        }
    }

    /// A script's text.
    pub(crate) fn script_source(&self) -> Option<&str> {
        self.script.as_deref()
    }
}

/// An import: its alias and the documents it names, in order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportEdge {
    pub(crate) alias: donder_language::ImportAlias,
    pub(crate) targets: Vec<DocumentId>,
}

impl ImportEdge {
    pub fn alias(&self) -> &str {
        self.alias.as_str()
    }

    pub fn targets(&self) -> &[DocumentId] {
        &self.targets
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferencedAsset {
    pub id: AssetId,
    pub relative_path: Utf8PathBuf,
    location: AssetLocation,
    pub referenced_by: BTreeSet<DocumentId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum AssetLocation {
    Available(Utf8PathBuf),
    Missing(Utf8PathBuf),
}

impl ReferencedAsset {
    /// The resolved path when the asset is available, or its expected path
    /// when it is missing.
    pub fn absolute_path(&self) -> &Utf8Path {
        match &self.location {
            AssetLocation::Available(path) | AssetLocation::Missing(path) => path,
        }
    }

    /// The resolved path only when the asset was available as the project was
    /// loaded or edited.
    pub fn available_path(&self) -> Option<&Utf8Path> {
        match &self.location {
            AssetLocation::Available(path) => Some(path),
            AssetLocation::Missing(_) => None,
        }
    }

    /// Whether the asset was available as the project was loaded or edited.
    pub fn is_available(&self) -> bool {
        self.available_path().is_some()
    }

    /// Why the asset is unavailable, or `None` when it can be read.
    pub fn unavailable_reason(&self) -> Option<&'static str> {
        match &self.location {
            AssetLocation::Available(_) => None,
            AssetLocation::Missing(_) => Some("the asset file is missing"),
        }
    }

    pub(crate) fn relocate(&mut self, path: Utf8PathBuf) {
        self.location = match &self.location {
            AssetLocation::Available(_) => AssetLocation::Available(path),
            AssetLocation::Missing(_) => AssetLocation::Missing(path),
        };
    }
}

/// Why a file cannot be referenced as an asset.
#[derive(Debug)]
pub enum AssetError {
    /// The path is not a project-relative path.
    Path(String),
    /// The file cannot be read; the error names it.
    Read(std::io::Error),
    /// The path names no file inside the project.
    Outside,
}

impl std::fmt::Display for AssetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Path(message) => f.write_str(message),
            Self::Read(error) => error.fmt(f),
            Self::Outside => f.write_str("the asset is not a file inside the project"),
        }
    }
}

/// Reference the file at `path`, relative to the project `root`, from
/// `document`. An asset already referenced at that path gains the document; a
/// new one takes the next id. A missing file is retained as unavailable.
pub(crate) fn reference_asset(
    assets: &mut Vec<ReferencedAsset>,
    workspace: &crate::ProjectWorkspace,
    document: &DocumentId,
    path: &str,
) -> Result<AssetId, AssetError> {
    crate::validate_relative_path(path).map_err(AssetError::Path)?;
    let relative = Utf8PathBuf::from(path);
    if let Some(existing) = assets
        .iter_mut()
        .find(|asset| asset.relative_path == relative)
    {
        existing.referenced_by.insert(document.clone());
        return Ok(existing.id.clone());
    }
    let location = asset_location(workspace, &relative)?;
    let id = AssetId(assets.iter().map(|asset| asset.id.0).max().unwrap_or(0) + 1);
    assets.push(ReferencedAsset {
        id: id.clone(),
        relative_path: relative,
        location,
        referenced_by: BTreeSet::from([document.clone()]),
    });
    Ok(id)
}

impl ProjectSession {
    /// The asset a sequence's audio names.
    pub fn audio_asset(&self, audio: &donder_model::SequenceAudio) -> Option<&ReferencedAsset> {
        let donder_model::SequenceAudio::Asset(id) = audio else {
            return None;
        };
        self.asset(id)
    }

    /// The asset `id` names.
    pub fn asset(&self, id: &AssetId) -> Option<&ReferencedAsset> {
        self.source
            .referenced_assets
            .iter()
            .find(|asset| asset.id == *id)
    }
}

fn asset_location(
    workspace: &crate::ProjectWorkspace,
    path: &Utf8Path,
) -> Result<AssetLocation, AssetError> {
    match workspace.resolved(path) {
        Ok(Some(path)) => Ok(AssetLocation::Available(path)),
        Ok(None) => Ok(AssetLocation::Missing(workspace.root.join(path))),
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(AssetError::Outside),
        Err(e) => Err(AssetError::Read(e)),
    }
}
impl ReferencedAsset {
    pub(crate) fn resolve(&mut self, workspace: &crate::ProjectWorkspace) -> Result<(), String> {
        self.location =
            asset_location(workspace, &self.relative_path).map_err(|e| e.to_string())?;
        Ok(())
    }
}
