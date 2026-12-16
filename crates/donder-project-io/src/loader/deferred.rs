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
        let texts: SharedSources = paths
            .iter()
            .filter_map(|path| Some((path.clone(), self.deferred.get(path)?.clone())))
            .collect();
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let mut loader = Loader::new(
            self.source.workspace.clone(),
            SourceTexts::new(self.source.project_root(), &texts),
            ProjectCheckCache::default(),
        );
        loader.attach(self, self.source.documents.keys().cloned());
        let result = loader.load_bodies(self, texts);
        let mut diagnostics = loader.diagnostics.take();
        match result {
            Ok(project) => {
                self.project = project;
                self.source.referenced_assets = loader.referenced_assets.take();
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
        for path in paths {
            let Some(source) = session.source.documents.get(&path) else {
                continue;
            };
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
        self.cache.read_ahead(texts, SharedSources::new(), false);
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
            let body = sequences
                .remove(&id)
                .unwrap_or_else(|| unreachable!("standalone sequence resolved"));
            let value = body.commit(&mut resolver, &document)?;
            resolver.project.sequences.insert(id, value);
        }
        self.data.clear();
        self.cache.release_bodies();
        session
            .project
            .with_sequences(project.sequences)
            .map_err(|error| self.validation_error(&error))
    }
}
