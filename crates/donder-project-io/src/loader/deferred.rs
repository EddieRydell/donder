//! Load additional shows beside the accepted project. Their captured
//! sources are immutable. Other shows, including unsaved edits, keep
//! their typed values, ids and playback inputs.
use super::*;
use crate::project_loading::SourceTexts;
use crate::{IoDiagnostic, SharedSources};

impl ProjectSession {
    /// Load the requested bodies atomically. On failure the accepted session
    /// is untouched and the errors point into the original source buffers.
    pub fn load_sequences(
        &mut self,
        paths: &[Utf8PathBuf],
    ) -> Result<Vec<IoDiagnostic>, Vec<IoDiagnostic>> {
        self.load_sequences_with_mode(paths, false)
    }

    fn load_sequences_with_mode(
        &mut self,
        paths: &[Utf8PathBuf],
        editor: bool,
    ) -> Result<Vec<IoDiagnostic>, Vec<IoDiagnostic>> {
        let mut texts = SharedSources::new();
        for path in paths {
            let Some(entry) = self.deferred.get(path) else {
                continue;
            };
            let text = match entry {
                Some(text) => Arc::clone(text),
                None => {
                    let absolute = self.source.project_root().join(path);
                    match fs_err::read_to_string(&absolute) {
                        Ok(text) => Arc::new(text),
                        Err(error) => {
                            return Err(crate::diagnostics::read_error(&absolute, &error));
                        }
                    }
                }
            };
            texts.insert(path.clone(), text);
        }
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let mut loader = Loader::new(
            self.source.workspace.clone(),
            SourceTexts::new(self.workspace(), &texts),
            ProjectCheckCache::default(),
            editor,
        );
        loader.attach(self, self.source.documents.keys().cloned());
        let result = loader.load_bodies(self, texts);
        let mut diagnostics = loader.diagnostics.take();
        match result {
            Ok(project) => {
                self.project = project;
                self.source.referenced_assets = loader.referenced_assets.take();
                for (script_doc, declared, _) in loader.synthesized_scripts {
                    if let Some(source_doc) = self.source.documents.get_mut(&script_doc)
                        && !source_doc
                            .objects
                            .iter()
                            .any(|existing| existing.name() == declared.name())
                    {
                        source_doc.objects.push(declared);
                    }
                }
                for path in paths {
                    self.deferred.remove(path);
                }
                Ok(diagnostics)
            }
            Err(errors) => {
                diagnostics.extend(errors);
                Err(diagnostics)
            }
        }
    }

    /// Editor-mode deferred sequence loading: any sequence that fails to load
    /// or validate is moved from `deferred` to `quarantined` so the rest of
    /// the project stays valid and editable. Per-clip parameter mismatches and
    /// renamed script references stay loaded as red clips rather than
    /// quarantining the sequence.
    pub fn load_sequences_quarantining(
        &mut self,
        paths: &[Utf8PathBuf],
    ) -> (Vec<Utf8PathBuf>, Vec<IoDiagnostic>) {
        match self.load_sequences_with_mode(paths, true) {
            Ok(warnings) => (Vec::new(), warnings),
            Err(_) => {
                let mut failed = Vec::new();
                let mut diagnostics = Vec::new();
                for path in paths {
                    if !self.deferred.contains_key(path) {
                        continue;
                    }
                    match self.load_sequences_with_mode(std::slice::from_ref(path), true) {
                        Ok(warnings) => diagnostics.extend(warnings),
                        Err(errors) => {
                            let doc_id = DocumentId::new(path.clone());
                            let objects = self
                                .source
                                .documents
                                .shift_remove(&doc_id)
                                .map(|doc| {
                                    doc.objects()
                                        .iter()
                                        .map(|declared| crate::RecoveryObject {
                                            kind: declared.kind(),
                                            name: declared.name().clone(),
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            self.deferred.remove(path);
                            self.quarantined.insert(
                                doc_id,
                                crate::QuarantinedDocument {
                                    path: path.clone(),
                                    format: crate::source_document_format(path),
                                    objects,
                                    diagnostics: errors.clone(),
                                    missing: false,
                                },
                            );
                            failed.push(path.clone());
                            diagnostics.extend(errors);
                        }
                    }
                }
                (failed, diagnostics)
            }
        }
    }
}

impl Loader {
    /// Resolve a clipboard or deferred document against existing declarations.
    pub(super) fn attach(
        &mut self,
        session: &ProjectSession,
        paths: impl Iterator<Item = DocumentId>,
    ) {
        *self.interner.borrow_mut() = Interner::of(session);
        let layout = session.address_of(session.project().root().layout);
        self.layout = Some(layout);
        self.detached = Some(session.project.clone());
        for item in &session.project.layout().object().fixtures {
            self.fixtures
                .entry(item.name.clone())
                .or_insert((item.id, NO_SPAN));
        }
        self.quarantined = session.quarantined.clone();
        for path in paths {
            let Some(source) = session.source.documents.get(&path) else {
                continue;
            };
            if source.format() == crate::SourceDocumentFormat::Script {
                self.attached_script_docs.insert(path.clone());
            }
            self.visible_objects.insert(
                path,
                source
                    .objects()
                    .iter()
                    .map(|object| (SourceReference::Local(object.name().clone()), object.id()))
                    .collect(),
            );
        }
        self.referenced_assets = RefCell::new(session.source.referenced_assets.clone());
    }

    fn load_bodies(
        &mut self,
        session: &ProjectSession,
        texts: SharedSources,
    ) -> Result<DonderProject, LoadError> {
        let documents: Vec<_> = session
            .source
            .documents
            .keys()
            .filter(|id| texts.contains_key(id.path()))
            .cloned()
            .collect();
        self.cache
            .read_ahead_texts(texts, SharedSources::new(), false);
        let mut objects = Vec::new();
        for document in documents {
            let absolute = self.absolute_document_path(&document)?;
            self.load_data(&document, &absolute)?;
            let original = &session.source.documents[&document];
            if &self.documents[&document] != original {
                return Err(self.invalid(
                    &document,
                    NO_SPAN,
                    "The sequence declaration changed before it was loaded.",
                ));
            }
            objects.push((document, original.objects()[0].id()));
        }
        self.build_document_scopes()?;
        let mut project = self.project_data(session.project.root().clone());
        let mut sequences = self.resolve_sequences(&objects, &project);
        let mut resolver = DomainResolver {
            loader: self,
            project: &mut project,
        };
        for (document, object) in objects {
            let ObjectId::Sequence(id) = object else {
                unreachable!("only standalone sequences are deferred")
            };
            if let Some(body) = sequences.remove(&id) {
                let value = body.commit(&mut resolver, &document)?;
                resolver.project.sequences.insert(id, value);
            } else {
                resolver.resolve::<donder_model::Sequence>(id)?;
            }
        }
        self.data.clear();
        self.cache.release_bodies();
        let next_id = u32::try_from(self.interner.borrow().addresses.len())
            .unwrap_or_else(|_| unreachable!("a project has fewer than 2^32 objects"));
        session
            .project
            .with_sequences_and_scripts(project.sequences, project.scripts, next_id)
            .map_err(|error| self.validation_error(&error))
    }
}
