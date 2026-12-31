//! Sequence documents resolve independently after imports and the layout are
//! known. Workers produce local asset ids and indexes. Commit in declaration
//! order to preserve ids, diagnostic order and the first failing reference.
use super::*;
use donder_model::{
    AssetId, CompositionGraphNodeKind, ParamValue, Sequence, SequenceAudio, SequenceId,
};
use rayon::prelude::*;
use std::collections::HashMap;

#[derive(Debug)]
pub(super) struct AssetRequest {
    pub(super) span: TextSpan,
    pub(super) kind: resolve::AssetKind,
    pub(super) path: String,
}

/// A typed body with its local asset slots. Asset paths must be checked on
/// every load, even when no source changed.
#[derive(Debug)]
pub(crate) struct CachedSequence {
    sequence: Sequence,
    requests: Vec<AssetRequest>,
    links: ProjectIndex,
}

pub(super) struct ResolvedSequence {
    sequence: Result<Sequence, LoadError>,
    requests: Vec<AssetRequest>,
    links: ProjectIndex,
    diagnostics: Vec<crate::IoDiagnostic>,
}

impl Loader {
    pub(super) fn resolve_sequences(
        &mut self,
        objects: &[(DocumentId, ObjectId)],
        project: &ProjectData,
    ) -> HashMap<SequenceId, ResolvedSequence> {
        // A mixed document has one shared index and one set of asset warnings.
        // When broken scripts are present in editor mode, resolve sequentially
        // so synthesized broken script definitions can register cleanly.
        let mut ready = HashMap::new();
        if !self.quarantined.is_empty() {
            return ready;
        }
        let jobs = objects
            .iter()
            .filter_map(|(doc, object)| {
                let ObjectId::Sequence(id) = object else {
                    return None;
                };
                if self.documents[doc].objects().len() != 1 {
                    return None;
                }
                if let Some(cached) = self.cache.sequences.remove(doc.path()) {
                    ready.insert(
                        *id,
                        ResolvedSequence {
                            sequence: Ok(cached.sequence),
                            requests: cached.requests,
                            links: cached.links,
                            diagnostics: Vec::new(),
                        },
                    );
                    return None;
                }
                Some((doc, *id))
            })
            .collect::<Vec<_>>();
        if jobs.is_empty() {
            return ready;
        }
        let Self {
            workspace,
            editor,
            detached,
            layout,
            fixtures,
            data,
            visible_objects,
            import_locations,
            ..
        } = &*self;
        let editor = *editor;
        let interner = self.interner.borrow().clone();
        let template = self.project_data(project.root.clone());
        let batch = jobs.len().div_ceil(rayon::current_num_threads() * 4);
        let resolved = jobs
            .par_chunks(batch)
            .flat_map_iter(|chunk| {
                let mut loader = Loader::new(
                    workspace.clone(),
                    crate::project_loading::SourceTexts::new(workspace, &Default::default()),
                    ProjectCheckCache::default(),
                    editor,
                );
                loader.parallel_worker = true;
                loader.layout = layout.clone();
                loader.detached = detached.clone();
                loader.fixtures = fixtures.clone();
                loader.data = data.clone();
                loader.interner = RefCell::new(interner.clone());
                let mut local = template.clone();
                chunk.iter().map(move |&(doc, id)| {
                    loader
                        .visible_objects
                        .insert(doc.clone(), visible_objects[doc].clone());
                    loader
                        .import_locations
                        .insert(doc.clone(), import_locations[doc].clone());
                    loader.asset_requests.replace(Some(Vec::new()));
                    let sequence = DomainResolver {
                        loader: &mut loader,
                        project: &mut local,
                    }
                    .resolve::<Sequence>(id)
                    .map(|()| {
                        local
                            .sequences
                            .shift_remove(&id)
                            .unwrap_or_else(|| unreachable!("resolved sequence"))
                    });
                    let mut links = loader.links.take();
                    links.finish();
                    let diagnostics = loader.diagnostics.take();
                    (
                        id,
                        ResolvedSequence {
                            sequence,
                            requests: loader.asset_requests.take().unwrap_or_default(),
                            links,
                            diagnostics,
                        },
                    )
                })
            })
            .collect::<Vec<_>>();
        for (id, result) in resolved {
            // In editor mode, let a failing parallel sequence fall back to the
            // sequential resolver so missing script names can be synthesized on
            // the main loader with deterministic IDs.
            if editor && result.sequence.is_err() {
                continue;
            }
            ready.insert(id, result);
        }
        ready
    }
}

impl ResolvedSequence {
    pub(super) fn commit(
        self,
        resolver: &mut DomainResolver<'_>,
        document: &DocumentId,
    ) -> Result<Sequence, LoadError> {
        resolver
            .loader
            .links
            .borrow_mut()
            .extend(self.links.clone());
        let mut ids = Vec::with_capacity(self.requests.len());
        let mut params = false;
        for request in &self.requests {
            params |= !matches!(request.kind, resolve::AssetKind::Audio);
            ids.push(resolver.asset(document, request.span, request.kind, &request.path)?);
        }
        for diagnostic in &self.diagnostics {
            crate::diagnostics::push_diagnostic(
                &mut resolver.loader.diagnostics.borrow_mut(),
                diagnostic.clone(),
            );
        }
        let mut sequence = self.sequence?;
        if self.diagnostics.is_empty() {
            resolver.loader.cache.sequences.insert(
                document.path().to_owned(),
                CachedSequence {
                    sequence: sequence.clone(),
                    requests: self.requests,
                    links: self.links,
                },
            );
        }
        if let SequenceAudio::Asset(id) = &mut sequence.audio {
            *id = ids[id.0 as usize - 1].clone();
        }
        if params {
            for clip in &mut sequence.composition.clips {
                if clip
                    .effect()
                    .is_some_and(|effect| effect.params.values().any(has_asset))
                    && let Some(effect) = Arc::make_mut(clip).effect_mut()
                {
                    for param in effect.params.values_mut() {
                        rebase(param, &ids);
                    }
                }
            }
            for node in &mut sequence.composition.graph.nodes {
                if let CompositionGraphNodeKind::Operator(operator) = &mut node.kind {
                    for param in operator.params.values_mut() {
                        rebase(param, &ids);
                    }
                }
            }
        }
        Ok(sequence)
    }
}

fn rebase(value: &mut ParamValue, ids: &[AssetId]) {
    match value {
        ParamValue::Font(Some(font)) => font.file = ids[font.file.0 as usize - 1].clone(),
        ParamValue::Image(Some(image)) => image.file = ids[image.file.0 as usize - 1].clone(),
        ParamValue::Array(values) => values.iter_mut().for_each(|v| rebase(v, ids)),
        ParamValue::Enum { fields, .. } => fields.values_mut().for_each(|v| rebase(v, ids)),
        _ => {}
    }
}

fn has_asset(value: &ParamValue) -> bool {
    match value {
        ParamValue::Font(Some(_)) | ParamValue::Image(Some(_)) => true,
        ParamValue::Array(values) => values.iter().any(has_asset),
        ParamValue::Enum { fields, .. } => fields.values().any(has_asset),
        _ => false,
    }
}
