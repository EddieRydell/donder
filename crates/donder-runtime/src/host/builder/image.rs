//! Counts over the show domain and selected IR terms. This module is
//! host-only. It shares the format widths, interning relation and workspace
//! layout with playback. No code, section records or target payloads are built.
use super::pool::{Item, resources::Set};
use super::{Interner, ProgramDemand, ShowBuilder, ShowMemory, Target, TargetHandle};
use crate::{format, workspace::Layout};
use alloc::{collections::BTreeMap, vec, vec::Vec};
use donder_language::{TargetGeometry, TargetScope, values::Color, values::Type, values::Value};

/// Frozen part of a show. Only domain information and the sizes of external
/// routing tables are needed. No handle into the writer escapes.
pub struct ShowDomain<'a, 'id> {
    pub(super) targets: &'a [Target],
    full: TargetHandle<'id>,
    counts: format::Counts,
    layout: Layout,
    duration: u32,
    fixture_sizes: Vec<usize>,
    geometry: Vec<Geometry>,
}

struct Geometry {
    representative: usize,
    runs: usize,
    spatial: usize,
    samples: usize,
}

impl<'id> ShowBuilder<'id> {
    pub fn domain(&mut self) -> ShowDomain<'_, 'id> {
        let full = self.target(&TargetGeometry::new(
            self.geometry.iter().enumerate(),
            TargetScope::PerFixture,
        ));
        let mut counts = self.w.counts();
        counts.outputs = self.outputs.len();
        counts.fixtures = self.fixtures.len();
        counts.meta = 1;
        counts.live_automations = self.live.automations.len();
        let layout = Layout {
            pixels: self.pixel_count,
            output_bytes: self.outputs.iter().map(|o| o.bytes).sum(),
            buffers: 1,
            scans: 0,
            inputs: 0,
            slots: Default::default(),
            sample_count: 0,
            console: counts.live_automations > 0,
            clips: 0,
            layer_order: 0,
            live_words: self.live.words as usize,
            collections: self.collections as usize,
        };
        let mut geometry = Vec::new();
        for (i, t) in self.targets.iter().enumerate() {
            let representative = self.targets[..i]
                .iter()
                .position(|p| p.pixels == t.pixels)
                .unwrap_or(i);
            let runs = t.boundaries().count();
            let n = t.pixels.len();
            let key = |j: usize| {
                let s = &t.spatial[j];
                let p = &t.structure[j];
                (
                    s.min.map(f32::to_bits),
                    s.max.map(f32::to_bits),
                    p.members,
                    p.strands,
                    p.strand_length,
                )
            };
            let spatial = (0..n).filter(|&j| j == 0 || key(j - 1) != key(j)).count();
            let max = t.pixels.iter().map(|p| p.pixel_count).max().unwrap_or(0);
            geometry.push(Geometry {
                representative,
                runs,
                spatial,
                samples: if n > max { max } else { 0 },
            });
        }
        ShowDomain {
            targets: &self.targets,
            full,
            counts,
            layout,
            geometry,
            duration: self.timing.duration().as_ticks(),
            fixture_sizes: self
                .fixtures
                .iter()
                .map(|f| f.pixel_count as usize)
                .collect(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Use {
    active: bool,
    spatial: bool,
    structure: bool,
}

/// Names in a cost derivation. These identify shared demands across
/// choices and have no correspondence to offsets in a winning image.
#[derive(Clone, Copy)]
pub struct BindingCost {
    program: usize,
    params: usize,
    target: usize,
    black: Option<Item>,
}

struct Definition {
    words: usize,
    arena: usize,
    depth: u16,
    scans: u16,
    spatial: bool,
    structure: bool,
    stencil: bool,
    curve_integrals: bool,
    resources: Vec<Item>,
}

pub struct ImageCost<'a, 'id> {
    domain: &'a ShowDomain<'a, 'id>,
    counts: format::Counts,
    layout: Layout,
    programs: BTreeMap<usize, usize>,
    definitions: Vec<Definition>,
    interner: Interner,
    sets: Vec<Set>,
}

impl<'id> ShowDomain<'_, 'id> {
    pub fn pixels(&self) -> usize {
        self.layout.pixels
    }
    pub fn duration_ticks(&self) -> u32 {
        self.duration
    }
    pub fn cost(&self) -> ImageCost<'_, 'id> {
        ImageCost {
            domain: self,
            counts: self.counts.clone(),
            layout: self.layout,
            programs: BTreeMap::new(),
            definitions: Vec::new(),
            interner: Interner::default(),
            sets: Vec::new(),
        }
    }
}

impl<'id> ImageCost<'_, 'id> {
    pub fn console(&mut self, program: &super::ConsoleProgram) {
        let c = &mut self.counts;
        let route = &program.routing;
        c.live_automations = program.live.automations.len();
        self.layout.live_words = program.live.words as usize;
        self.layout.console |= c.live_automations > 0;
        self.layout.collections = usize::from(route.collections);
        c.console_clips = route.clips.len();
        c.console_always = route.always.len();
        c.console_ons = route.ons.len();
        c.console_actions = route.ons.iter().map(|on| on.actions.len()).sum();
        for clip in &route.clips {
            c.console_indices += clip.voices.len();
            c.played_values += clip.values.len();
            for value in &clip.values {
                c.console_indices += value.automations.len();
            }
        }
    }

    pub fn layer(&mut self, clips: usize) {
        self.counts.layers += 1;
        self.counts.layer_order += clips;
        self.counts.layer_ends += clips;
    }
    pub fn clip(
        &mut self,
        target: TargetHandle<'id>,
        addressable: bool,
        voice: bool,
        snapshots: usize,
    ) {
        self.counts.clips += 1;
        self.counts.clip_index += usize::from(addressable);
        self.counts.voices += usize::from(voice);
        self.counts.snapshots += snapshots;
        self.layout.sample_count = self
            .layout
            .sample_count
            .max(self.domain.geometry[target.index].samples);
        self.layout.console |= voice;
    }
    pub fn binding<'a>(
        &mut self,
        target: Option<TargetHandle<'id>>,
        function: usize,
        p: ProgramDemand<'_>,
        params: impl Iterator<Item = (&'a Type, &'a Value)>,
        black: Option<Color>,
    ) -> BindingCost {
        let program = *self.programs.entry(function).or_insert_with(|| {
            let index = self.definitions.len();
            self.definitions.push(Definition {
                words: p.words,
                arena: p.scratch[0].arena_words(p.scratch[1]),
                depth: p.depth,
                scans: p.scans,
                spatial: p.spatial,
                structure: p.structure,
                stencil: p.stencil,
                curve_integrals: p.curve_integrals,
                resources: p
                    .resources
                    .iter()
                    .map(|v| self.interner.value(v, p.enums))
                    .collect(),
            });
            index
        });
        let params = self
            .interner
            .param_set(p.enums, params, |w, r| self.sets.push(Set::of(w, r)))
            as usize;
        BindingCost {
            program,
            params,
            target: target.unwrap_or(self.domain.full).index,
            black: black.map(|c| Item::Color(self.interner.color(c))),
        }
    }

    /// Composition of a complete derivation is set union for shared
    /// definitions and resources, addition for signal edges and peak for
    /// simultaneously live storage. Alignment applies after composition.
    pub fn total(
        &self,
        signals: impl Iterator<Item = (usize, usize)>,
        bindings: impl Iterator<Item = BindingCost>,
    ) -> ShowMemory {
        let d = self.domain;
        let mut layout = self.layout;
        let mut counts = self.counts.clone();
        let c = &mut counts;
        for (inputs, live) in signals {
            c.nodes += 1;
            c.node_inputs += inputs;
            c.node_black_ports += inputs;
            layout.buffers = layout.buffers.max(live);
            layout.inputs = layout.inputs.max(inputs);
        }
        let mut targets = vec![Use::default(); d.targets.len()];
        targets[d.full.index].active = true;
        let mut definitions = vec![false; self.definitions.len()];
        let mut sets = vec![false; self.sets.len()];
        let mut used = self.interner.usage();
        let mut uses_curve_integral = false;
        for BindingCost {
            program,
            params,
            target,
            black,
        } in bindings
        {
            let p = &self.definitions[program];
            let t = &mut targets[target];
            t.active = true;
            t.spatial |= p.spatial;
            t.structure |= p.structure;
            uses_curve_integral |= p.curve_integrals;
            if !core::mem::replace(&mut definitions[program], true) {
                c.programs += 1;
                c.code += p.words;
                c.program_resources += p.resources.len();
                layout
                    .slots
                    .include_demand(p.arena, p.depth, p.stencil, p.structure);
                layout.scans = layout.scans.max(p.scans as usize);
                for &item in &p.resources {
                    used.charge(item, c);
                }
            }
            if !core::mem::replace(&mut sets[params], true) {
                self.sets[params].charge(c, &mut used);
            }
            if let Some(item) = black {
                used.charge(item, c);
            }
        }
        c.curve_areas = if uses_curve_integral {
            c.curve_points
        } else {
            0
        };
        let mut spatial = vec![false; d.fixture_sizes.len()];
        let mut written = vec![false; d.targets.len()];
        for (i, t) in targets.iter().enumerate() {
            if !t.active {
                continue;
            }
            c.targets += 1;
            let target = &d.targets[i];
            let g = &d.geometry[i];
            let n = target.pixels.len();
            if !core::mem::replace(&mut written[g.representative], true) {
                if crate::targets::store_runs(g.runs, n) {
                    c.pixel_runs += g.runs;
                } else {
                    c.pixels += n;
                }
            }
            if t.structure {
                c.pixel_structure += n;
            }
            if t.spatial {
                c.spatial_runs += g.spatial;
                for p in &target.pixels {
                    spatial[p.fixture_index] = true;
                }
            }
        }
        c.positions = spatial
            .iter()
            .zip(&d.fixture_sizes)
            .filter_map(|(&used, &n)| used.then_some(n))
            .sum();
        if layout.console {
            layout.clips = c.clips;
            layout.layer_order = c.layer_order;
        }
        ShowMemory {
            image: c.bytes(),
            workspace: layout.words() * 4,
        }
    }
}
