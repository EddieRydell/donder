//! The preparation shared by sequences and consoles: the fixtures and cells a
//! show keeps, the prepared targets its clips use, its layers, its global
//! signal graph and its output routes.
use super::Selection;
use crate::{
    AcceptedOperatorInputs, CompositionGraph, CompositionGraphNodeId, CompositionGraphNodeKind,
    FixtureId, LayerId, PixelRouteId, composition_graph_root_dependencies,
};
use donder_language::surface::show::{CheckedShow, Clip, ShowBuilder, Signal};
use donder_language::{FixtureGeometry, TargetGeometry, TargetScope};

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
pub(super) fn build<'a>(
    selected: &Selection<'a>,
    route: Option<&super::console::RoutingPlan<'_>>,
) -> CheckedShow<'a> {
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
    let dropped = |clip: crate::AcceptedClip<'_>| {
        compact
            && (!stage.has_pixels
                || !playing.contains(&clip.effect().layer)
                || stage.targets[&clip.clip().target]
                    .iter()
                    .all(|(index, _)| stage.cells[*index].is_empty()))
    };
    let mut builder = ShowBuilder::default();
    for (index, (id, geometry)) in selected.geometry.iter().enumerate() {
        let geometry = if compact {
            geometry.select(|cell| stage.cells[index].binary_search(&cell).is_ok())
        } else {
            geometry.clone()
        };
        builder.fixtures.push((id.0, geometry));
    }
    let mut live = route.map(super::console::Live::new);
    let mut clips = Clips {
        builder: &mut builder,
        stage: &stage,
        targets: HashMap::new(),
        layers: composition
            .layers
            .iter()
            .map(|layer| (layer.id.clone(), Vec::new()))
            .collect(),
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

        if let Some((start, length)) = timing {
            let drivers = live
                .as_ref()
                .map(|live| live.drivers(clip, &[]))
                .unwrap_or_default();
            clips.add(
                Clip {
                    invocation: clip.invocation(),
                    live: drivers,
                    id: Some(authored.id.0),
                    start,
                    duration: length,
                    fixed: duration,
                    target,
                    count: pixel_count,
                },
                Some(effect.layer.clone()),
            );
        } else if let Some(live) = &mut live {
            live.voices(&mut clips, clip, duration, pixel_count, target, dropped);
        }
    }

    let mut layers = clips.layers;
    let mut signals = IndexMap::new();
    for (index, layer) in composition.layers.iter().enumerate() {
        if compact && (!stage.has_pixels || !required.contains(&layer.id)) {
            continue;
        }
        signals.insert(layer.id.clone(), builder.signals.len());
        builder.signals.push(Signal::Layer(
            index,
            layer.enabled,
            std::mem::take(&mut layers[&layer.id]),
        ));
    }
    let output = if compact && !stage.has_pixels {
        builder.signals.push(Signal::Black);
        builder.signals.len() - 1
    } else {
        super::composition::output(&mut builder, show, &stage.dependencies, &signals, |id| {
            live.as_ref()
                .map_or_else(Vec::new, |live| live.operator_drivers(show, id))
        })
    };
    builder.live = live.map(|live| live.program());
    super::routing::prepare(&mut builder, selected, &stage);
    builder
        .finish(show.timing().clone(), output)
        .unwrap_or_else(|_| unreachable!("admitted show"))
}
pub(super) struct Clips<'s, 'a> {
    builder: &'s mut ShowBuilder<'a>,
    stage: &'s Stage,
    targets: HashMap<(FixtureId, bool), usize>,
    layers: IndexMap<LayerId, Vec<usize>>,
}
impl<'a> Clips<'_, 'a> {
    pub(super) fn add(&mut self, clip: Clip<'a>, layer: Option<LayerId>) {
        if let Some(layer) = layer {
            self.layers[&layer].push(self.builder.clips.len())
        }
        self.builder.clips.push(clip);
    }
    /// Target in `scope`, and the pixel count its programs may assume.
    pub(crate) fn target(&mut self, target: FixtureId, scope: TargetScope) -> (usize, Option<i32>) {
        let stage = self.stage;
        let members = &stage.targets[&target];
        let builder = &mut *self.builder;
        let handle = *self
            .targets
            .entry((target, scope == TargetScope::PerFixture))
            .or_insert_with(|| {
                builder.targets.push(TargetGeometry::parts(
                    members
                        .iter()
                        .map(|(index, cells)| (*index, &stage.geometry[*index], cells.clone())),
                    scope,
                ));
                builder.targets.len() - 1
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
        let routes = super::routing::targets(selected, &geometry, &targets);
        let dependencies = composition_graph_root_dependencies(graph);
        let cells = super::retention::cells(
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
