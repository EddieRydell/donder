use crate::address::{DocumentId, SourceIdentity};
use crate::diagnostics::LoadError;
use crate::loader::Loader;
use crate::source::{ImportEdge, ProjectSession};
use crate::{
    ExportProjectError, IoDiagnostic, IoDiagnosticCode, IoDiagnosticSeverity, IoRelatedLocation,
    TextRange,
};
use donder_frontend::data::Reference;
use donder_frontend::data::Spanned;
use donder_language::values::Identifier;
use donder_language::{ImportAlias, ImportDeclaration, SourceReference};
use donder_model::ObjectId;
use donder_model::ObjectKind;
use donder_model::TypedId;
use indexmap::IndexMap;

#[derive(Clone, Debug)]
pub(crate) struct ParsedImport {
    pub(crate) declaration: ImportDeclaration,
    pub(crate) range: Option<TextRange>,
    pub(crate) alias_span: donder_frontend::TextSpan,
    pub(crate) source_ranges: Vec<Option<TextRange>>,
}

pub(crate) fn ensure_document_imports_target(
    session: &mut ProjectSession,
    from_document: &DocumentId,
    kind: &ObjectKind,
    reference: &str,
    target_document: DocumentId,
) -> Result<(), ExportProjectError> {
    let from_path = from_document.path();
    let document = session
        .source
        .documents
        .get_mut(from_document)
        .ok_or_else(|| ExportProjectError::InvalidReference {
            path: from_path.to_path_buf(),
            reference: reference.to_string(),
            message: "source document is missing from the source project".to_string(),
        })?;
    if document.format() != crate::SourceDocumentFormat::Data {
        return Err(ExportProjectError::InvalidReference {
            path: from_path.to_path_buf(),
            reference: reference.to_string(),
            message: "Only data documents can declare imports.".into(),
        });
    }
    if document
        .imports
        .iter()
        .any(|edge| edge.targets.contains(&target_document))
    {
        return Ok(());
    }
    let alias = donder_language::unique_name(canonical_reference_alias(*kind), |candidate| {
        document
            .imports
            .iter()
            .any(|import| import.alias.as_str() == candidate)
    });
    document.imports.push(ImportEdge {
        alias: ImportAlias::new(alias.as_str()).map_err(|message| {
            ExportProjectError::InvalidReference {
                path: from_path.to_path_buf(),
                reference: reference.to_string(),
                message,
            }
        })?,
        targets: vec![target_document],
    });
    Ok(())
}

/// Make `id`, a declared object, visible from `from`: its document is
/// imported when it is another one.
pub fn ensure_document_can_reference_object(
    session: &mut ProjectSession,
    from: &DocumentId,
    id: ObjectId,
) -> Result<(), ExportProjectError> {
    let identity = session.address_of(id);
    ensure_document_can_reference_source(session, from, id.kind(), &identity)
}

pub(crate) fn ensure_document_can_reference_source(
    session: &mut ProjectSession,
    from_document: &DocumentId,
    kind: ObjectKind,
    identity: &SourceIdentity,
) -> Result<(), ExportProjectError> {
    validate_reference_target(session, from_document, &kind, identity)?;
    if identity.document_id() == from_document {
        return Ok(());
    }
    ensure_document_imports_target(
        session,
        from_document,
        &kind,
        identity.object(),
        identity.document_id().clone(),
    )
}

/// The alias an import of a document declaring objects of `kind` is given:
/// the kind's plural, `curves` or `fixtures`.
pub(crate) fn canonical_reference_alias(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Script => "scripts",
        ObjectKind::Curve => "curves",
        ObjectKind::Gradient => "gradients",
        ObjectKind::Sequence => "sequences",
        ObjectKind::Console => "consoles",
        ObjectKind::Project => "projects",
        ObjectKind::Controller => "controllers",
        ObjectKind::InputDevice => "devices",
        ObjectKind::Layout => "layouts",
        ObjectKind::FixtureDefinition => "fixtures",
    }
}

pub(crate) fn write_source_reference(
    session: &ProjectSession,
    from_document: &DocumentId,
    kind: ObjectKind,
    identity: &SourceIdentity,
) -> Result<String, ExportProjectError> {
    validate_reference_target(session, from_document, &kind, identity)?;
    if identity.document_id() == from_document {
        return Ok(identity.object().to_string());
    }
    let alias = session
        .source
        .documents
        .get(from_document)
        .into_iter()
        .flat_map(|document| &document.imports)
        .find(|edge| {
            edge.targets
                .iter()
                .any(|target| target == identity.document_id())
        })
        .map(|edge| edge.alias.clone())
        .ok_or_else(|| ExportProjectError::InvalidReference {
            path: from_document.path().to_path_buf(),
            reference: identity.object().to_string(),
            message: format!(
                "no import alias makes the {kind:?} target visible from this document"
            ),
        })?;
    Ok(SourceReference::Qualified {
        alias,
        name: donder_language::values::Identifier::new(identity.object().to_string()).map_err(
            |error| ExportProjectError::InvalidReference {
                path: from_document.path().to_path_buf(),
                reference: identity.object().to_string(),
                message: format!("invalid source identifier: {error:?}"),
            },
        )?,
    }
    .to_string())
}

impl Loader {
    /// The declared object a reference starts with, `name` or `alias.name`,
    /// and the segments that follow it.
    fn resolve_declared<'r>(
        &self,
        document: &DocumentId,
        reference: &'r Reference,
    ) -> Result<(ObjectId, &'r [Spanned<Identifier>]), LoadError> {
        let unresolved = || self.unresolved(document, reference);
        let segments = &reference.segments;
        let first = segments.first().ok_or_else(unresolved)?;
        let scope = self.visible_objects.get(document).ok_or_else(unresolved)?;
        if let (Some(name), Ok(alias)) = (segments.get(1), ImportAlias::new(first.value.as_str()))
            && let Some(object) = scope.get(&SourceReference::Qualified {
                alias,
                name: name.value.clone(),
            })
        {
            if let Some(import) = self.import_locations.get(document).and_then(|imports| {
                imports
                    .iter()
                    .find(|import| import.declaration.alias.as_str() == first.value.as_str())
            }) {
                self.link(
                    document,
                    first.span,
                    crate::index::LinkTarget::Import {
                        document: document.clone(),
                        span: import.alias_span,
                    },
                );
            }
            if let Some(target) = self.declared_target(*object) {
                self.link(document, name.span, target);
            }
            return Ok((*object, &segments[2..]));
        }
        let object = scope
            .get(&SourceReference::Local(first.value.clone()))
            .ok_or_else(unresolved)?;
        if let Some(target) = self.declared_target(*object) {
            self.link(document, first.span, target);
        }
        Ok((*object, &segments[1..]))
    }

    /// A reference to exactly one declared object of `kind`.
    /// The declared object of id type `I` a reference names.
    pub(crate) fn resolve_reference<I: TypedId>(
        &self,
        document: &DocumentId,
        reference: &Reference,
    ) -> Result<I, LoadError> {
        let (object, rest) = self.resolve_declared(document, reference)?;
        if !rest.is_empty() {
            return Err(self.unresolved(document, reference));
        }
        I::try_from(object).map_err(|_| {
            self.invalid(
                document,
                reference.span,
                format!(
                    "`{}` is {}, not {}",
                    reference.text(),
                    kind_name(&object.kind()),
                    kind_name(&I::KIND)
                ),
            )
        })
    }

    pub(crate) fn unresolved(&self, document: &DocumentId, reference: &Reference) -> LoadError {
        crate::diagnostics::invalid_reference(
            document.path().to_path_buf(),
            self.range(document, reference.span),
            reference.text(),
        )
    }

    pub(crate) fn load_imports(
        &mut self,
        document_id: &DocumentId,
        imports: &[ParsedImport],
    ) -> Result<Vec<ImportEdge>, LoadError> {
        self.import_locations
            .insert(document_id.clone(), imports.to_vec());
        let mut edges = Vec::with_capacity(imports.len());
        for import in imports {
            let targets = self.resolve_import(document_id, import)?;
            // Local inventories are indexed before traversal. A revisited
            // document ends traversal; scopes are constructed after all roots.
            for target in &targets {
                if self.quarantined.contains_key(target) && !self.documents.contains_key(target) {
                    continue;
                }
                if let Err(errors) = self.load_document(target) {
                    if !self.editor || *target == self.entrypoint {
                        return Err(errors);
                    }
                    self.quarantine_data_document(target, errors);
                }
            }
            edges.push(ImportEdge {
                alias: import.declaration.alias.clone(),
                targets,
            });
        }
        Ok(edges)
    }

    pub(crate) fn build_document_scopes(&mut self) -> Result<(), LoadError> {
        let document_ids: Vec<_> = self.documents.keys().cloned().collect();
        for document_id in document_ids {
            let Some(document) = self.documents.get(&document_id) else {
                continue;
            };
            let declarations = &self.import_locations[&document_id];
            let mut aliases = IndexMap::new();
            let mut targets = IndexMap::new();
            let mut imported = Vec::new();
            let mut scope_error = None;
            'edges: for (index, edge) in document.imports.iter().enumerate() {
                let location = &declarations[index];
                if let Some(previous) = aliases.insert(edge.alias.clone(), index) {
                    scope_error = Some(import_collision(
                        &document_id,
                        location.range.clone(),
                        format!("duplicate import alias `{}`", edge.alias),
                        declarations[previous].range.clone(),
                        "first import with this alias",
                    ));
                    break;
                }
                let mut names = IndexMap::new();
                for (target_index, target) in edge.targets.iter().enumerate() {
                    let range = target_range(location, target_index);
                    if let Some(previous) = targets.insert(target.clone(), range.clone()) {
                        scope_error = Some(import_collision(
                            &document_id,
                            range,
                            format!(
                                "document `{}` is imported more than once; each target must have one alias",
                                target.path()
                            ),
                            previous,
                            "first import of this document",
                        ));
                        break 'edges;
                    }
                    let Some(target_visible) = self.visible_objects.get(target) else {
                        continue;
                    };
                    for (reference, object) in target_visible {
                        let SourceReference::Local(name) = reference else {
                            continue;
                        };
                        if let Some(previous) = names.insert(name.clone(), range.clone()) {
                            scope_error = Some(import_collision(
                                &document_id,
                                range.clone(),
                                format!(
                                    "duplicate exported object `{}` in import alias `{}`",
                                    name.as_str(),
                                    edge.alias
                                ),
                                previous,
                                "first document exposing this name",
                            ));
                            break 'edges;
                        }
                        imported.push((
                            SourceReference::Qualified {
                                alias: edge.alias.clone(),
                                name: name.clone(),
                            },
                            *object,
                        ));
                    }
                }
            }
            if let Some(errors) = scope_error {
                if !self.editor || document_id == self.entrypoint {
                    return Err(errors);
                }
                self.quarantine_data_document(&document_id, errors);
                continue;
            }
            self.visible_objects
                .get_mut(&document_id)
                .ok_or_else(|| {
                    crate::diagnostics::invalid_document(
                        document_id.path().to_path_buf(),
                        None,
                        "document inventory is missing",
                    )
                })?
                .extend(imported);
        }
        Ok(())
    }

    fn resolve_import(
        &mut self,
        importer: &DocumentId,
        import: &ParsedImport,
    ) -> Result<Vec<DocumentId>, LoadError> {
        let mut targets = Vec::with_capacity(import.declaration.documents.len());
        for (index, path) in import.declaration.documents.iter().enumerate() {
            crate::validate_document_path(path.as_str()).map_err(|message| {
                crate::diagnostics::invalid_document(
                    importer.path().to_path_buf(),
                    target_range(import, index),
                    message,
                )
            })?;
            let target = DocumentId::new(path.clone());
            if self.documents.contains_key(&target) {
                targets.push(target);
                continue;
            }
            self.absolute_document_path(&target)?;
            if (self.detached.is_some() && !self.visible_objects.contains_key(&target))
                || (self.detached.is_none() && !self.texts.exists(target.path()))
            {
                let mut diagnostic = IoDiagnostic::error(
                    importer.path().to_path_buf(),
                    target_range(import, index),
                    IoDiagnosticCode::DonderLoad,
                    format!("local import target does not exist: {path}"),
                );
                diagnostic.fix = Some(crate::IoFix::RemoveImport(path.clone()));
                let error = vec![diagnostic];
                if !self.editor {
                    return Err(error);
                }
                self.quarantine_missing_document(&target, error);
                targets.push(target);
                continue;
            }
            targets.push(target);
        }
        Ok(targets)
    }
}

fn target_range(import: &ParsedImport, index: usize) -> Option<TextRange> {
    import
        .source_ranges
        .get(index)
        .cloned()
        .flatten()
        .or_else(|| import.range.clone())
}

fn import_collision(
    document: &DocumentId,
    range: Option<TextRange>,
    message: String,
    previous: Option<TextRange>,
    description: &str,
) -> LoadError {
    vec![IoDiagnostic {
        path: document.path().to_path_buf(),
        range,
        severity: IoDiagnosticSeverity::Error,
        code: IoDiagnosticCode::DonderLoad,
        message,
        detail: None,
        fix: None,
        related: vec![IoRelatedLocation {
            path: document.path().to_path_buf(),
            range: previous,
            message: description.to_string(),
        }],
    }]
}

fn validate_reference_target(
    session: &ProjectSession,
    from_document: &DocumentId,
    kind: &ObjectKind,
    identity: &SourceIdentity,
) -> Result<(), ExportProjectError> {
    session
        .source
        .documents
        .get(identity.document_id())
        .and_then(|document| {
            document
                .objects
                .iter()
                .find(|object| &object.kind() == kind && object.name.as_str() == identity.object())
        })
        .ok_or_else(|| ExportProjectError::InvalidReference {
            path: from_document.path().to_path_buf(),
            reference: identity.object().to_string(),
            message: "target is missing from its source document".to_string(),
        })?;
    Ok(())
}
/// An object kind as diagnostics name it.
fn kind_name(kind: &ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Project => "a project",
        ObjectKind::Controller => "a controller",
        ObjectKind::InputDevice => "an input device",
        ObjectKind::Layout => "a layout",
        ObjectKind::FixtureDefinition => "a fixture definition",
        ObjectKind::Curve => "a curve",
        ObjectKind::Gradient => "a gradient",
        ObjectKind::Sequence => "a sequence",
        ObjectKind::Console => "a console",
        ObjectKind::Script => "a script",
    }
}
