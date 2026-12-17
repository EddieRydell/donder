//! The preparation shared by sequences and consoles: the fixtures and cells a
//! show keeps, the prepared targets its clips use, its layers, its global
//! signal graph and its output routes.
use crate::programs::Programs;
use crate::selection::Selection;
use crate::{Compiler, composition};
use crate::{LiveWords, ProgramConstants};
use donder_language::script::Invocation;
use donder_model::{
    AcceptedOperatorInputs, CompositionGraph, CompositionGraphNodeId, CompositionGraphNodeKind,
    FixtureId, LayerId, PixelRouteId, composition_graph_root_dependencies,
};
use donder_runtime::{ClipHandle, PreparedShow, ShowBuilder, TargetHandle};
use donder_runtime_types::{
    BoundProgram, FixtureGeometry, TargetGeometry, TargetScope, sample_duration_seconds_f32,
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
) -> PreparedShow {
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
    // Resolve layer support without allocating a second copy of the timeline.
    // In a console each retained untimed clip contributes at least one voice.
    let mut active = HashSet::new();
    for clip in show.clips() {
        if active.len() == playing.len() {
            break;
        }
        let layer = &clip.effect().layer;
        if playing.contains(layer) && !dropped(clip) {
            active.insert(layer);
        }
    }
    PreparedShow::build(show.timing().clone(), |builder| {
        for (index, (id, geometry)) in selected.geometry.iter().enumerate() {
            let geometry = if compact {
                geometry.select(|cell| stage.cells[index].binary_search(&cell).is_ok())
            } else {
                geometry.clone()
            };
            builder.fixture(id.0, geometry);
        }
        let mut live = route.map(|route| crate::console::Live::new(route, builder));
        let signals = if compact && !stage.has_pixels {
            None
        } else {
            composition::SignalPlan::build(show, &stage.dependencies, &active, &|node| {
                live.as_ref()
                    .map_or_else(Vec::new, |live| live.operator_words(show, node))
            })
        };
        let mut clips = Clips {
            builder,
            stage: &stage,
            programs: Programs::new(compiler),
            targets: HashMap::new(),
            layers: composition
                .layers
                .iter()
                .map(|layer| (&layer.id, Vec::new()))
                .collect(),
        };
        // Defer binding a sequence until every use has contributed to the
        // price of its shared code. Console voices have no known play time.
        let mut pending = Vec::new();
        for clip in show.clips() {
            let authored = clip.clip();
            let authored_target = authored.target;
            let effect = clip.effect();
            // A dropped played clip keeps its voices, so commands still
            // address them, but plays in no layer.
            let dropped = dropped(clip);
            let timing = clip.timing();
            if dropped && timing.is_some() {
                continue;
            }
            let (target, pixel_count) = clips.target(authored_target, effect.scope);
            let duration = match (timing, &route) {
                (Some((_, duration)), _) => Some(duration),
                (None, Some(route)) => route.fixed_length(authored.id),
                (None, None) => unreachable!("validation keeps a sequence's clips timed"),
            };
            let constants = ProgramConstants {
                pixel_count,
                duration_seconds: duration.map(sample_duration_seconds_f32),
            };
            match (timing, &mut live) {
                (Some((start, duration)), None) => {
                    let pixels: usize = stage.targets[&authored_target]
                        .iter()
                        .map(|(_, cells)| cells.len())
                        .sum();
                    let strips = pixels.div_ceil(donder_runtime_types::bytecode::STRIP);
                    let weight = f64::from(duration.as_ticks()) * strips as f64;
                    let request = clips
                        .programs
                        .request(clip.invocation(), constants, &[], weight);
                    pending.push((request, authored.id, start, duration, target, &effect.layer));
                }
                (Some((start, duration)), Some(live)) => {
                    let (words, snapshots) = live.words(clip, &[], clips.builder);
                    let program = clips.lower(clip.invocation(), constants, &words);
                    let handle =
                        clips
                            .builder
                            .clip(Some(authored.id.0), &program, start, duration, target);
                    for (automation, word) in snapshots {
                        clips.builder.snapshot(handle, automation, word);
                    }
                    if !dropped {
                        clips.layer(&effect.layer, handle);
                    }
                }
                (None, Some(live)) => live.voices(&mut clips, clip, constants, target, dropped),
                (None, None) => unreachable!("validation keeps a sequence's clips timed"),
            }
        }
        clips.programs.select();
        for (request, id, start, duration, target, layer) in pending {
            let program = clips.programs.resolve(request);
            let handle = clips
                .builder
                .clip(Some(id.0), program, start, duration, target);
            clips.layer(layer, handle);
        }
        let Clips {
            builder,
            layers: layer_clips,
            ..
        } = clips;
        let layers = composition
            .layers
            .iter()
            .filter(|layer| !compact || stage.has_pixels && required.contains(&layer.id))
            .map(|layer| {
                (
                    &layer.id,
                    builder.layer(layer.enabled, layer_clips[&layer.id].iter().copied()),
                )
            })
            .collect::<IndexMap<_, _>>();
        let root = signals.and_then(|plan| plan.emit(builder, &layers));
        if let Some(live) = live {
            live.route(builder);
        }
        crate::routing::prepare(builder, selected, &stage);
        root
    })
}

/// Placing a show's clips: their targets, programs and layers.
pub(crate) struct Clips<'s, 'id> {
    pub(crate) builder: &'s mut ShowBuilder<'id>,
    stage: &'s Stage,
    programs: Programs<'s>,
    /// Clips on one target share its prepared geometry.
    targets: HashMap<(FixtureId, bool), TargetHandle<'id>>,
    layers: IndexMap<&'s LayerId, Vec<ClipHandle<'id>>>,
}

impl<'id> Clips<'_, 'id> {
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

    /// The program of `invocation` with `constants`, its live bindings
    /// reading the words `live` names.
    pub(crate) fn lower(
        &mut self,
        invocation: &Invocation,
        constants: ProgramConstants,
        live: &[LiveWords],
    ) -> BoundProgram {
        let request = self.programs.request(invocation, constants, live, 0.0);
        self.programs.resolve(request).clone()
    }

    /// Play `clip` in `layer`.
    pub(crate) fn layer(&mut self, layer: &LayerId, clip: ClipHandle<'id>) {
        self.layers[layer].push(clip);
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
