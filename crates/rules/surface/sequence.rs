//! The preparation shared by sequences and consoles: the fixtures and cells a
//! show keeps, the prepared targets its clips use, its layers, its global
//! signal graph and its output routes.
use crate::Compiler;
use crate::ProgramConstants;
use crate::ir::{Binding, Module, Site};
use crate::selection::Selection;
use donder_language::ir::Head;
use egg::Id;

use donder_model::{
    AcceptedOperatorInputs, CompositionGraph, CompositionGraphNodeId, CompositionGraphNodeKind,
    FixtureId, LayerId, PixelRouteId, composition_graph_root_dependencies,
};
use donder_runtime::{PreparedShow, ShowBuilder, TargetHandle};
use donder_runtime_types::{
    FixtureGeometry, TargetGeometry, TargetScope, sample_duration_seconds_f32,
};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub(crate) struct Stage {
    geometry: Vec<FixtureGeometry>,
    /// Every fixture and group's ordered parts: a fixture's geometry index
    /// and the run of its cells the target selects.
    targets: IndexMap<FixtureId, Vec<(usize, Range<u32>)>>,
    /// Each selected route's pixels, in the original geometry.
    pub(crate) routes: IndexMap<PixelRouteId, TargetGeometry>,
    /// The cells of each fixture the show keeps.
    cells: Vec<Vec<u32>>,
    has_pixels: bool,
    dependencies: HashSet<CompositionGraphNodeId>,
}

/// Build the show `selected` plays on the project's layout and controllers:
/// its timed clips each at its time, and, for a console, with `route`, its
/// played clips' dormant voices and the routing of its inputs. Without
/// `compact` every cell, layer and clip is kept; with it, only what the
/// selected outputs show.
pub(crate) fn build(
    selected: &Selection<'_>,
    compiler: &mut Compiler,
    route: Option<&crate::console::RoutingPlan<'_>>,
    mut listing: Option<&mut String>,
) -> Result<PreparedShow, crate::CompileError> {
    let compact = selected.compact;
    let show = selected.show;
    let composition = show.composition();
    let operators = show.operators().collect::<Vec<_>>();
    let stage = Stage::new(selected, &composition.graph, &operators);
    let required = stage.required_layers(&composition.graph);
    // A compact show plays clips only in the enabled layers its output
    // depends on.
    let playing: HashSet<_> = composition
        .layers
        .iter()
        .filter(|layer| layer.enabled && required.contains(&layer.id))
        .map(|layer| &layer.id)
        .collect();
    let dropped = |clip: donder_model::AcceptedClip<'_>| {
        compact
            && (!stage.has_pixels
                || !playing.contains(&clip.effect().layer)
                || stage.targets[&clip.clip().target]
                    .iter()
                    .all(|(index, _)| stage.cells[*index].is_empty()))
    };
    let mut prediction = donder_runtime::ShowMemory::default();
    let result = PreparedShow::try_build(show.timing().clone(), |builder| {
        for (index, (id, geometry)) in selected.geometry.iter().enumerate() {
            let geometry = if compact {
                geometry.select(|cell| stage.cells[index].binary_search(&cell).is_ok())
            } else {
                geometry.clone()
            };
            builder.fixture(id.0, geometry);
        }
        let mut live = route.map(|route| crate::console::Live::new(route, builder));
        let mut clips = Clips {
            builder,
            stage: &stage,
            module: Module::default(),
            targets: HashMap::new(),
            layers: composition
                .layers
                .iter()
                .map(|layer| (layer.id.clone(), Vec::new()))
                .collect(),
            sites: Vec::new(),
        };
        for clip in show.clips() {
            let authored = clip.clip();
            let effect = clip.effect();
            let dropped = dropped(clip);
            let timing = clip.timing();
            if dropped && timing.is_some() {
                continue;
            }
            let (target, pixel_count) = clips.target(authored.target, effect.scope);
            let duration = match (timing, &route) {
                (Some((_, duration)), _) => Some(duration),
                (None, Some(route)) => route.fixed_length(authored.id),
                (None, None) => unreachable!("a sequence's clips are timed"),
            };
            let constants = ProgramConstants {
                pixel_count,
                duration_seconds: duration.map(sample_duration_seconds_f32),
            };
            if let Some((start, duration)) = timing {
                let (words, snapshots) = live
                    .as_ref()
                    .map(|live| live.words(clip, &[], clips.builder))
                    .unwrap_or_default();
                clips.add(
                    Binding {
                        invocation: clip.invocation(),
                        constants,
                        live: words,
                    },
                    Site {
                        id: Some(authored.id.0),
                        start,
                        duration,
                        target,
                        snapshots,
                        voice: false,
                    },
                    Some(effect.layer.clone()),
                );
            } else if let Some(live) = &mut live {
                live.voices(&mut clips, clip, constants, target, dropped);
            }
        }
        let Clips {
            mut module,
            mut layers,
            sites,
            ..
        } = clips;
        let mut signals = IndexMap::new();
        for (index, layer) in composition.layers.iter().enumerate() {
            if compact && (!stage.has_pixels || !required.contains(&layer.id)) {
                continue;
            }
            let id = module.add(
                Head::Layer(index, layer.enabled),
                std::mem::take(&mut layers[&layer.id]),
            );
            signals.insert(layer.id.clone(), id);
        }
        let output = if compact && !stage.has_pixels {
            module.add(Head::Black, [])
        } else {
            module.output(show, &stage.dependencies, &signals, |id| {
                live.as_ref()
                    .map_or_else(Vec::new, |live| live.operator_words(show, id))
            })
        };
        // The output, layers and independently addressable clips are roots.
        // A dormant console voice can be observable without a layer edge.
        let root = module.add(
            Head::Show,
            std::iter::once(output)
                .chain(signals.into_values())
                .chain(sites)
                .collect::<Vec<_>>(),
        );
        // Console voice IDs follow the same site order as the show root.
        let timed = live.is_none();
        let reserved = live.map(|live| {
            let mut next = 0;
            let voices = module
                .node(root)
                .children
                .iter()
                .filter_map(|id| {
                    let Head::Clip(_, _, voice) = module.node(*id).head else {
                        return None;
                    };
                    Some(voice.then(|| {
                        let i = next;
                        next += 1;
                        i
                    }))
                })
                .collect::<Vec<_>>();
            live.route(builder, &voices);
            voices
        });
        crate::routing::prepare(builder, selected, &stage);
        let root = module.extract(root, compiler, builder, timed, listing.as_deref_mut())?;
        prediction = module.prediction;
        if let Some(text) = listing {
            module.listing(root, text)
        }
        let (signal, issued) = module.place(root, builder);
        if let Some(reserved) = reserved {
            assert_eq!(reserved, issued);
        }
        Ok(signal)
    });
    compiler.finish();
    if let Ok(show) = &result {
        assert_eq!(prediction.image, show.image_bytes());
        assert_eq!(prediction.workspace, show.workspace_bytes());
    }
    result
}

pub(crate) struct Clips<'s, 'id> {
    pub(crate) builder: &'s mut ShowBuilder<'id>,
    stage: &'s Stage,
    module: Module<'id>,
    targets: HashMap<(FixtureId, bool), TargetHandle<'id>>,
    layers: IndexMap<LayerId, Vec<Id>>,
    sites: Vec<Id>,
}

impl<'id> Clips<'_, 'id> {
    pub(crate) fn add(
        &mut self,
        binding: Binding<'_>,
        site: Site<'id>,
        layer: Option<LayerId>,
    ) -> usize {
        let index = self.sites.len();
        let clip = self.module.clip(binding, site);
        self.sites.push(clip);
        if let Some(layer) = layer {
            self.layers[&layer].push(clip);
        }
        index
    }
    /// `target` in `scope`, and the pixel count its programs may assume.
    pub(crate) fn target(
        &mut self,
        target: FixtureId,
        scope: TargetScope,
    ) -> (TargetHandle<'id>, Option<i32>) {
        let stage = self.stage;
        let members = &stage.targets[&target];
        let builder = &mut *self.builder;
        let handle = *self
            .targets
            .entry((target, scope == TargetScope::PerFixture))
            .or_insert_with(|| {
                builder.target(&TargetGeometry::parts(
                    members
                        .iter()
                        .map(|(index, cells)| (*index, &stage.geometry[*index], cells.clone())),
                    scope,
                ))
            });
        let mut counts = members.iter().map(|(_, cells)| cells.len() as i32);
        let pixel_count = match scope {
            TargetScope::WholeTarget => Some(counts.sum()),
            TargetScope::PerFixture => counts
                .next()
                .filter(|first| counts.all(|count| count == *first)),
        };
        (handle, pixel_count)
    }
}

impl Stage {
    fn new(
        selected: &Selection<'_>,
        graph: &CompositionGraph,
        operators: &[AcceptedOperatorInputs<'_>],
    ) -> Self {
        let geometry = selected
            .geometry
            .iter()
            .map(|(_, geometry)| geometry.clone())
            .collect::<Vec<_>>();
        let indexes = selected
            .geometry
            .iter()
            .enumerate()
            .map(|(index, (id, _))| (*id, index))
            .collect::<IndexMap<_, _>>();
        // Every group denotes its ordered parts, including empty groups.
        let targets = selected
            .layout
            .iter_fixtures()
            .map(|item| {
                let parts = selected.layout.members(item.id);
                let parts = parts
                    .iter()
                    .map(|part| {
                        let index = indexes[&part.fixture];
                        let count = geometry[index].positions().len() as u32;
                        let cells = part.pixels.map_or(0..count, |span| {
                            span.start..span.start.saturating_add(span.count)
                        });
                        (index, cells)
                    })
                    .collect();
                (item.id, parts)
            })
            .collect::<IndexMap<FixtureId, Vec<(usize, Range<u32>)>>>();
        let routes = crate::routing::targets(selected, &geometry, &targets);
        let dependencies = composition_graph_root_dependencies(graph);
        let cells = crate::retention::cells(
            operators,
            &geometry,
            &routes,
            &dependencies,
            selected.compact,
        );
        let has_pixels = cells.iter().any(|cells| !cells.is_empty());
        Self {
            geometry,
            targets,
            routes,
            cells,
            has_pixels,
            dependencies,
        }
    }

    /// The layers the output depends on.
    fn required_layers<'g>(&self, graph: &'g CompositionGraph) -> HashSet<&'g LayerId> {
        graph
            .nodes
            .iter()
            .filter_map(|node| {
                if self.dependencies.contains(&node.id)
                    && let CompositionGraphNodeKind::Layer { layer_id } = &node.kind
                {
                    Some(layer_id)
                } else {
                    None
                }
            })
            .collect()
    }
}
