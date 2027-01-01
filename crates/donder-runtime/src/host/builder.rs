//! Invariant-preserving show construction. Checked authored inputs enter before
//! `build`; graph references and storage addresses are issued only by its
//! owner, which writes the show's sections.
use crate::format::{self, NONE, Range, SectionsWriter};
use alloc::{collections::BTreeMap, vec, vec::Vec};
use core::marker::PhantomData;
use donder_language::{
    FixtureGeometry, InputHappening, OutputEncoding, PixelEncoding, PlayedSource, SequenceTiming,
    Shared, SpatialContext, TargetGeometry, TargetScope, time::SampleDuration, time::SampleTime,
    values::Identifier, values::Type, values::Value, vm::BoundProgram, vm::Program,
};

use crate::targets::PreparedPixel;

macro_rules! handle {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Hash, PartialEq, Eq)]
        pub struct $name<'id> {
            index: usize,
            brand: PhantomData<fn(&'id ()) -> &'id ()>,
        }
        impl<'id> $name<'id> {
            fn new(index: usize) -> Self { Self { index, brand: PhantomData } }
        }
    )+};
}
mod image;
pub use image::{BindingCost, ImageCost, ShowDomain};
mod layout;
mod pool;
mod strips;
use pool::Interner;
pub use strips::ClipStrip;
handle!(TargetHandle, ClipHandle, SignalHandle, OutputHandle);

mod console;
pub use console::{
    ConsoleProgram, ConsoleRouting, LengthSource, LiveStore, RoutedAction, RoutedClip,
    RoutedLength, RoutedOn, RoutedValue,
};

#[derive(Clone)]
struct Target {
    pixels: Vec<PreparedPixel>,
    spatial: Vec<SpatialContext>,
    structure: Vec<donder_language::PixelStructure>,
}

#[derive(Clone)]
struct Output {
    controller_index: u32,
    port: u32,
    bytes: usize,
}

struct Layer {
    enabled: bool,
    clips: Vec<u32>,
}

/// Behavior of an operator node when a single input port is black.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PortBlack {
    /// Operator must run normally.
    Run,
    /// Output is identically black.
    Black,
    /// Output equals input port `0`.
    PassThrough(usize),
}

struct Node {
    kind: u32,
    layer: u32,
    program: u32,
    params: u32,
    inputs: Vec<u32>,
    /// Per-port black bypass actions, parallel to `inputs`.
    black_ports: Vec<u32>,
    /// The colors-section index of its frame while its inputs are black.
    black_inputs: u32,
}

/// Exact bytes of a closed show image and its reusable playback arena.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShowMemory {
    pub image: usize,
    pub workspace: usize,
}

/// Resource attributes of a scoped IR implementation, before encoding.
pub struct ProgramDemand<'a> {
    pub words: usize,
    pub scratch: [donder_language::vm::Scratch; 2],
    pub scans: u16,
    pub depth: u16,
    pub spatial: bool,
    pub structure: bool,
    pub stencil: bool,
    pub curve_integrals: bool,
    pub inputs: usize,
    pub resources: &'a [Value],
    pub enums: &'a [Identifier],
}

/// Metadata for a program lowered directly to a GPU kernel (zero VM bytecode).
pub struct GpuProgramMeta<'a> {
    pub inputs: usize,
    pub scans: u16,
    pub reads_target: bool,
    pub uses_spatial: bool,
    pub uses_structure: bool,
    pub uses_curve_integral: bool,
    pub resources: &'a [Value],
    pub enums: &'a [Identifier],
}

#[derive(Clone, Copy)]
pub struct BindingHandle<'id> {
    program: u32,
    params: u32,
    inputs: usize,
    brand: PhantomData<fn(&'id ()) -> &'id ()>,
}

pub struct ShowBuilder<'id> {
    timing: SequenceTiming,
    w: SectionsWriter,
    interner: Interner,
    fixtures: Vec<format::Fixture>,
    geometry: Vec<FixtureGeometry>,
    storage: Vec<usize>,
    pixel_count: usize,
    targets: Vec<Target>,
    programs: Vec<(Shared<Program>, u32)>,
    definitions: BTreeMap<usize, u32>,
    clip_index: Vec<format::ClipIndex>,
    layers: Vec<Layer>,
    nodes: Vec<Node>,
    outputs: Vec<Output>,
    /// A console's live mark collections.
    collections: u32,
    /// The controls a console reads.
    controls: u32,
    /// Live store words issued so far.
    live: LiveStore,
    brand: PhantomData<fn(&'id ()) -> &'id ()>,
}

/// Append `items` to `section`; their range there.
fn push<T: Copy>(section: &mut Vec<T>, items: impl IntoIterator<Item = T>) -> Range {
    let start = section.len();
    section.extend(items);
    Range {
        start: start as u32,
        len: (section.len() - start) as u32,
    }
}

/// Store `items` once: reuse an equal run already in `section`.
fn shared<T: Copy + PartialEq>(section: &mut Vec<T>, known: &mut Vec<Range>, items: &[T]) -> Range {
    if let Some(range) = known
        .iter()
        .find(|range| range.get(section) == items)
        .copied()
    {
        return range;
    }
    let range = push(section, items.iter().copied());
    known.push(range);
    range
}

/// Equal values on the sole input axis imply equal colors within a
/// target extent. Operators can also depend on implicit signal addresses.
fn projection(program: &Program) -> u32 {
    use donder_language::vm::{Input, SlotKind};
    if program.inputs() != 0 {
        return 0;
    }
    let mut axis = 0;
    for mut instruction in program.bytecode().instructions() {
        instruction.visit_slots(&mut |_, slot, _| {
            axis |= match slot.kind() {
                SlotKind::Input(Input::PixelX) => format::PROGRAM_ONLY_X,
                SlotKind::Input(Input::PixelY) => format::PROGRAM_ONLY_Y,
                SlotKind::Input(_) => u32::MAX,
                _ => 0,
            };
        });
    }
    match axis {
        format::PROGRAM_ONLY_X | format::PROGRAM_ONLY_Y => axis,
        _ => 0,
    }
}

/// True if `body` is a single top-level scalar `Branch` whose condition and any
/// trivial bypass arm (`[]` with scalar result, single scalar `Move`, or single
/// `Current` `Read`) are completely determined by `query` (never written by `target`).
fn query_bypass(program: &Program) -> bool {
    use donder_language::{
        SignalPixel,
        vm::{Access, Bank, Instruction, InstructionWord, Slot, instructions},
    };
    let bc = program.bytecode();
    let target = &bc.code[usize::from(bc.query_end)..usize::from(bc.target_end)];
    let body = &bc.code[usize::from(bc.target_end)..];
    let Some(first) = body.first() else {
        return false;
    };
    let Instruction::Branch {
        condition,
        then_len,
        else_len,
    } = InstructionWord::decode(core::slice::from_ref(first))
    else {
        return false;
    };
    let (then_len, else_len) = (usize::from(then_len), usize::from(else_len));
    if !condition.is_scalar() || 1 + then_len + else_len != body.len() {
        return false;
    }
    let written_in_target = |needle: Slot, needle_bank: Bank| -> bool {
        for mut ins in instructions(target) {
            let mut hit = false;
            ins.visit_slots(&mut |bank, slot, access| {
                if access != Access::Read && bank == needle_bank && *slot == needle {
                    hit = true;
                }
            });
            if hit {
                return true;
            }
        }
        false
    };
    if written_in_target(condition, Bank::Bool) {
        return false;
    }
    let then_code = &body[1..1 + then_len];
    let else_code = &body[1 + then_len..];
    let result = bc.result;
    let check_arm = |arm: &[InstructionWord]| -> Option<bool> {
        if arm.is_empty() {
            return if result.is_scalar() {
                Some(!written_in_target(result, Bank::Color))
            } else {
                None
            };
        }
        if arm.len() != 1 {
            return None;
        }
        match InstructionWord::decode(arm) {
            Instruction::Move {
                bank: Bank::Color,
                dst,
                src,
            } if dst == result && src.is_scalar() => Some(!written_in_target(src, Bank::Color)),
            Instruction::Read {
                dst,
                pixel: SignalPixel::Current,
                ..
            } if dst == result => Some(true),
            _ => None,
        }
    };
    let t = check_arm(then_code);
    let e = check_arm(else_code);
    (t == Some(true) || e == Some(true)) && t != Some(false) && e != Some(false)
}

fn flags(shared: &Program) -> u32 {
    let program = shared.bytecode();
    let stencil = program.has_stencil();
    let radius = if program.scans != 0
        || u32::from(program.read_radius) >= format::PROGRAM_READ_RADIUS_UNBOUNDED
    {
        format::PROGRAM_READ_RADIUS_UNBOUNDED
    } else {
        u32::from(program.read_radius)
    };
    let base = [
        (program.uses_spatial_context(), format::PROGRAM_USES_SPATIAL),
        (program.reads_target(), format::PROGRAM_READS_TARGET),
        (
            program.uses_pixel_context(),
            format::PROGRAM_USES_PIXEL_CONTEXT,
        ),
        (stencil, format::PROGRAM_HAS_STENCIL),
        (program.uses_structure(), format::PROGRAM_USES_STRUCTURE),
        (query_bypass(shared), format::PROGRAM_QUERY_BYPASS),
        (
            program.uses_curve_integral(),
            format::PROGRAM_USES_CURVE_INTEGRAL,
        ),
    ]
    .iter()
    .filter(|(set, _)| *set)
    .fold(projection(shared), |flags, (_, flag)| flags | flag);
    base | (radius << format::PROGRAM_READ_RADIUS_SHIFT)
}

fn enum_index(enums: &[Identifier], name: &Identifier) -> u32 {
    enums
        .iter()
        .position(|option| option == name)
        .map_or(-1, |index| index as i32) as u32
}

impl ShowBuilder<'_> {
    /// `shared`'s index, written once for equal programs.
    fn program(&mut self, shared: &Shared<Program>) -> u32 {
        if let Some((_, index)) = self
            .programs
            .iter()
            .find(|(existing, _)| Shared::ptr_eq(existing, shared))
            .or_else(|| {
                self.programs
                    .iter()
                    .find(|(existing, _)| **existing == **shared)
            })
        {
            return *index;
        }
        self.install(shared)
    }

    fn install(&mut self, shared: &Shared<Program>) -> u32 {
        let program = shared.bytecode();
        let code = push(&mut self.w.code, program.code.iter().copied());
        let resources: Vec<u32> = program
            .resources
            .iter()
            .map(|value| self.interner.value(value, &program.enums).word())
            .collect();
        let resources = push(&mut self.w.program_resources, resources);
        let flags = flags(shared);
        self.w.programs.push(format::Program {
            code,
            query_end: u32::from(program.query_end),
            target_end: u32::from(program.target_end),
            result: u32::from(program.result.bits()),
            depth: u32::from(program.depth),
            scalars: program.scalars,
            rows: program.rows,
            resources,
            scans: u32::from(program.scans),
            inputs: shared.inputs() as u32,
            flags,
        });
        let index = (self.w.programs.len() - 1) as u32;
        self.programs.push((Shared::clone(shared), index));
        index
    }
}

impl<'id> ShowBuilder<'id> {
    pub(crate) fn new(timing: SequenceTiming) -> Self {
        Self {
            timing,
            w: SectionsWriter::default(),
            interner: Interner::default(),
            fixtures: Vec::new(),
            geometry: Vec::new(),
            storage: Vec::new(),
            pixel_count: 0,
            targets: Vec::new(),
            programs: Vec::new(),
            definitions: BTreeMap::new(),
            clip_index: Vec::new(),
            layers: Vec::new(),
            nodes: Vec::new(),
            outputs: Vec::new(),
            collections: 0,
            controls: 0,
            live: LiveStore::default(),
            brand: PhantomData,
        }
    }

    /// Register a fixture's original geometry and the storage cells the show
    /// keeps. Targets name fixtures by the order they are registered in.
    pub fn fixture(&mut self, source_id: u32, geometry: FixtureGeometry) {
        let pixel_count = geometry.cells().len();
        self.storage.push(self.fixtures.len());
        if geometry.retains_fixture() {
            self.fixtures.push(format::Fixture {
                id: source_id,
                pixel_count: pixel_count as u32,
                offset: self.pixel_count as u32,
                positions: Range::EMPTY,
            });
            self.pixel_count += pixel_count;
        }
        self.geometry.push(geometry);
    }

    /// The pixels of `domain` the show keeps. `domain` describes registered
    /// fixtures' original geometry, by registration order; its logical
    /// indices, counts, spatial scope and selection order survive.
    pub fn target(&mut self, domain: &TargetGeometry) -> TargetHandle<'id> {
        let mut pixels = Vec::with_capacity(domain.pixels().len());
        let mut spatial = Vec::with_capacity(domain.pixels().len());
        let mut structure = Vec::with_capacity(domain.pixels().len());
        for pixel in domain.pixels() {
            let fixture = pixel.fixture();
            // Cells the show does not keep contribute original coordinates
            // but never storage addresses.
            let Ok(cell) = self.geometry[fixture]
                .cells()
                .binary_search(&pixel.source_cell())
            else {
                continue;
            };
            pixels.push(PreparedPixel {
                fixture_index: self.storage[fixture],
                fixture_pixel_index: cell as u32,
                pixel_index: pixel.index(),
                pixel_count: pixel.count(),
            });
            spatial.push(pixel.spatial());
            structure.push(pixel.structure());
        }
        self.store_target(Target {
            pixels,
            spatial,
            structure,
        })
    }

    fn store_target(&mut self, target: Target) -> TargetHandle<'id> {
        if let Some(index) = self.targets.iter().position(|existing| {
            existing.pixels == target.pixels
                && existing.spatial == target.spatial
                && existing.structure == target.structure
        }) {
            return TargetHandle::new(index);
        }
        self.targets.push(target);
        TargetHandle::new(self.targets.len() - 1)
    }

    /// Register a GPU-native program (zero VM bytecode) for `key`, interning
    /// its static resources and parameter binding into the show image.
    pub fn bind_gpu<'a>(
        &mut self,
        key: usize,
        meta: GpuProgramMeta<'_>,
        params: impl Iterator<Item = (&'a Type, &'a Value)>,
    ) -> BindingHandle<'id> {
        let program = if let Some(&index) = self.definitions.get(&key) {
            index
        } else {
            let resources: Vec<u32> = meta
                .resources
                .iter()
                .map(|value| self.interner.value(value, meta.enums).word())
                .collect();
            let resources = push(&mut self.w.program_resources, resources);
            let mut flags = 0u32;
            if meta.reads_target {
                flags |= format::PROGRAM_READS_TARGET;
            }
            if meta.uses_spatial {
                flags |= format::PROGRAM_USES_SPATIAL;
            }
            if meta.uses_structure {
                flags |= format::PROGRAM_USES_STRUCTURE;
            }
            if meta.uses_curve_integral {
                flags |= format::PROGRAM_USES_CURVE_INTEGRAL;
            }
            self.w.programs.push(format::Program {
                code: Range::EMPTY,
                query_end: 0,
                target_end: 0,
                result: 0,
                depth: 0,
                scalars: donder_language::vm::Scratch::default(),
                rows: donder_language::vm::Scratch::default(),
                resources,
                scans: u32::from(meta.scans),
                inputs: meta.inputs as u32,
                flags,
            });
            let index = (self.w.programs.len() - 1) as u32;
            self.definitions.insert(key, index);
            index
        };
        let params = self.interner.param_set(meta.enums, params, |_, _| {});
        BindingHandle {
            program,
            params,
            inputs: meta.inputs,
            brand: PhantomData,
        }
    }

    /// Emit one definition per selected identity. This method is never
    /// invoked by cost inference.
    pub fn bind_ir<'a>(
        &mut self,
        key: usize,
        demand: ProgramDemand<'_>,
        params: impl Iterator<Item = (&'a Type, &'a Value)>,
        emit: impl FnOnce() -> Shared<Program>,
    ) -> BindingHandle<'id> {
        let program = if let Some(&index) = self.definitions.get(&key) {
            index
        } else {
            let index = {
                let program = emit();
                let b = program.bytecode();
                assert_eq!(program.inputs(), demand.inputs);
                assert_eq!(b.code.len(), demand.words);
                assert_eq!(b.uses_spatial_context(), demand.spatial);
                assert_eq!(b.uses_structure(), demand.structure);
                assert_eq!(b.has_stencil(), demand.stencil);
                assert_eq!(b.uses_curve_integral(), demand.curve_integrals);
                self.install(&program)
            };
            self.definitions.insert(key, index);
            index
        };
        let params = self.interner.param_set(demand.enums, params, |_, _| {});
        BindingHandle {
            program,
            params,
            inputs: demand.inputs,
            brand: PhantomData,
        }
    }

    fn bind(&mut self, program: &BoundProgram) -> BindingHandle<'id> {
        BindingHandle {
            program: self.program(program.program()),
            params: self.interner.param_set(
                &program.program().bytecode().enums,
                program
                    .params()
                    .types()
                    .iter()
                    .zip(program.params().values()),
                |_, _| {},
            ),
            inputs: program.program().inputs(),
            brand: PhantomData,
        }
    }

    /// A clip: `program` on `target` for `duration` from `start`, within
    /// the show. A sequence's clips carry their authored `id`; a console's
    /// clips have none.
    pub fn clip(
        &mut self,
        id: Option<u32>,
        program: &BoundProgram,
        start: SampleTime,
        duration: SampleDuration,
        target: TargetHandle<'id>,
    ) -> ClipHandle<'id> {
        let binding = self.bind(program);
        self.bound_clip(id, binding, start, duration, target)
    }

    pub fn bound_clip(
        &mut self,
        id: Option<u32>,
        binding: BindingHandle<'id>,
        start: SampleTime,
        duration: SampleDuration,
        target: TargetHandle<'id>,
    ) -> ClipHandle<'id> {
        assert!(
            start
                .as_ticks()
                .checked_add(duration.as_ticks())
                .is_some_and(|end| end <= self.timing.duration().as_ticks()),
            "a clip plays within its show"
        );
        let BindingHandle {
            program: index,
            params,
            ..
        } = binding;
        self.w.clips.push(format::Clip {
            start: start.as_ticks(),
            duration: duration.as_ticks(),
            target: target.index as u32,
            program: index,
            params,
        });
        let clip = self.w.clips.len() - 1;
        if let Some(id) = id {
            self.clip_index.push(format::ClipIndex {
                id,
                clip: clip as u32,
            });
        }
        ClipHandle::new(clip)
    }

    /// Make `clip` a console voice that commands start and stop; returns its
    /// index in the console's voices.
    pub fn voice(&mut self, clip: ClipHandle<'id>) -> u16 {
        self.w.voices.push(clip.index as u32);
        (self.w.voices.len() - 1) as u16
    }

    /// A live automation resting at `rest`: its index, and the first of its
    /// three live store words.
    pub fn live_automation(&mut self, rest: f32) -> (u16, u32) {
        self.live.automation(rest)
    }

    pub fn snapshot_word(&mut self) -> u32 {
        self.live.snapshot()
    }

    pub fn install_console(&mut self, program: ConsoleProgram) {
        self.live = program.live;
        self.console(program.routing);
    }

    /// Make `word` hold live automation `automation`'s integral at `clip`'s
    /// start.
    pub fn snapshot(&mut self, clip: ClipHandle<'id>, automation: u16, word: u32) {
        self.w.snapshots.push(format::Snapshot {
            automation: u32::from(automation),
            clip: clip.index as u32,
            word,
        });
    }

    /// Route the console's inputs as `routing` describes.
    pub fn console(&mut self, routing: ConsoleRouting) {
        self.controls = u32::from(routing.controls);
        self.collections = u32::from(routing.collections);
        let w = &mut self.w;
        w.console_clips = routing
            .clips
            .into_iter()
            .map(|clip| format::ConsoleClip {
                voices: push(
                    &mut w.console_indices,
                    clip.voices.into_iter().map(u32::from),
                ),
                values: played_values(w, clip.values),
            })
            .collect();
        // The session starts each `always` clip as a `Start` would.
        w.console_always = routing
            .always
            .into_iter()
            .map(|(clip, length)| console_action(RoutedAction::Start { clip, length }))
            .collect();
        for on in routing.ons {
            let actions = on
                .actions
                .into_iter()
                .map(console_action)
                .collect::<Vec<_>>();
            let actions = push(&mut w.console_actions, actions);
            w.console_ons.push(format::ConsoleOn {
                control: u32::from(on.control),
                happening: match on.happening {
                    InputHappening::Press => format::HAPPENING_PRESS,
                    InputHappening::Release => format::HAPPENING_RELEASE,
                    InputHappening::Move => format::HAPPENING_MOVE,
                },
                actions,
            });
        }
    }

    /// Request each declared input exactly once. References can only point to
    /// signals already created by this builder, so cycles cannot be expressed.
    /// An operator node running `program` over its `input` signals.
    /// `black_inputs` is the one color it produces while every input is
    /// black, when the compiler proves there is one; playback then fills its
    /// frame with that color instead of running it.
    pub fn operator(
        &mut self,
        program: &BoundProgram,
        black_inputs: Option<donder_language::values::Color>,
        input: impl FnMut(usize) -> SignalHandle<'id>,
    ) -> SignalHandle<'id> {
        let binding = self.bind(program);
        self.bound_operator(binding, black_inputs, &[], input)
    }

    pub fn bound_operator(
        &mut self,
        binding: BindingHandle<'id>,
        black_inputs: Option<donder_language::values::Color>,
        black_ports: &[PortBlack],
        mut input: impl FnMut(usize) -> SignalHandle<'id>,
    ) -> SignalHandle<'id> {
        let BindingHandle {
            program: index,
            params,
            ..
        } = binding;
        let inputs: Vec<u32> = (0..binding.inputs)
            .map(|index| input(index).index as u32)
            .collect();
        let encoded_ports: Vec<u32> = (0..binding.inputs)
            .map(
                |p| match black_ports.get(p).copied().unwrap_or(PortBlack::Run) {
                    PortBlack::Run => format::PORT_BLACK_RUN,
                    PortBlack::Black => format::PORT_BLACK_ZERO,
                    PortBlack::PassThrough(port) => {
                        debug_assert!(port < binding.inputs && port != p);
                        port as u32
                    }
                },
            )
            .collect();
        let black_inputs = black_inputs.map_or(NONE, |color| self.interner.color(color));
        self.nodes.push(Node {
            kind: format::NODE_OPERATOR,
            layer: 0,
            program: index,
            params,
            inputs,
            black_ports: encoded_ports,
            black_inputs,
        });
        SignalHandle::new(self.nodes.len() - 1)
    }

    pub fn layer(
        &mut self,
        enabled: bool,
        clips: impl IntoIterator<Item = ClipHandle<'id>>,
    ) -> SignalHandle<'id> {
        let mut clips: Vec<u32> = clips.into_iter().map(|clip| clip.index as u32).collect();
        clips.sort_by_key(|&index| self.w.clips[index as usize].start);
        self.layers.push(Layer { enabled, clips });
        self.nodes.push(Node {
            kind: format::NODE_LAYER,
            layer: (self.layers.len() - 1) as u32,
            program: 0,
            params: 0,
            inputs: Vec::new(),
            black_ports: Vec::new(),
            black_inputs: NONE,
        });
        SignalHandle::new(self.nodes.len() - 1)
    }

    /// The channel-wise maximum of `inputs`: how several sources fanning
    /// into one port combine.
    pub fn mix(
        &mut self,
        inputs: impl IntoIterator<Item = SignalHandle<'id>>,
    ) -> SignalHandle<'id> {
        let inputs: Vec<u32> = inputs.into_iter().map(|input| input.index as u32).collect();
        let black_ports = vec![format::PORT_BLACK_RUN; inputs.len()];
        self.nodes.push(Node {
            kind: format::NODE_MIX,
            layer: 0,
            program: 0,
            params: 0,
            inputs,
            black_ports,
            black_inputs: NONE,
        });
        SignalHandle::new(self.nodes.len() - 1)
    }

    pub fn port(&mut self, controller_index: u32, port: u32) -> OutputHandle<'id> {
        self.outputs.push(Output {
            controller_index,
            port,
            bytes: 0,
        });
        OutputHandle::new(self.outputs.len() - 1)
    }

    pub fn padding(&mut self, output: OutputHandle<'id>, bytes: usize) {
        self.outputs[output.index].bytes += bytes;
    }

    /// Append the target's physical pixel order, each channel through
    /// `lookup` if there is one: the output at each input byte, in 1/256 of a
    /// byte. `dither` rounds the bytes against a threshold cycling over frames
    /// instead of to the nearest, and `reverse` sends the pixels last first.
    /// Returns the pixels it routes. Output width and all byte spans follow from
    /// storage actually reserved here, never caller-supplied offsets.
    pub fn route(
        &mut self,
        output: OutputHandle<'id>,
        target: TargetHandle<'id>,
        encoding: OutputEncoding,
        lookup: Option<[u16; 256]>,
        dither: bool,
        reverse: bool,
    ) -> usize {
        if self.targets[target.index].pixels.is_empty() {
            return 0;
        }
        let lookup = lookup.map_or(NONE, |table| {
            match self.w.lookups.iter().position(|known| known.table == table) {
                Some(index) => index as u32,
                None => {
                    self.w.lookups.push(format::Lookup { table });
                    (self.w.lookups.len() - 1) as u32
                }
            }
        });
        let (code, order, palette) = match encoding.encoding() {
            PixelEncoding::Rgb { order } => (
                format::ENCODING_RGB,
                [order[0], order[1], order[2], 0],
                NONE,
            ),
            PixelEncoding::Rgbw { order } => (format::ENCODING_RGBW, order, NONE),
            PixelEncoding::Channels { colors } => {
                let mut palette = format::Palette {
                    count: colors.as_slice().len() as u32,
                    colors: [0; 4],
                };
                for (packed, [red, green, blue]) in palette.colors.iter_mut().zip(colors.as_slice())
                {
                    *packed = u32::from(*red) << 16 | u32::from(*green) << 8 | u32::from(*blue);
                }
                let index = match self.w.palettes.iter().position(|known| *known == palette) {
                    Some(index) => index as u32,
                    None => {
                        self.w.palettes.push(palette);
                        (self.w.palettes.len() - 1) as u32
                    }
                };
                (format::ENCODING_CHANNELS, [0; 4], index)
            }
        };
        let channels = encoding.channel_count();
        let pixels = &self.targets[target.index].pixels;
        let mut start_slot = self.outputs[output.index].bytes;
        self.outputs[output.index].bytes += pixels.len() * channels;
        let mut indices: Vec<usize> = pixels
            .iter()
            .map(|pixel| {
                self.fixtures[pixel.fixture_index].offset as usize
                    + pixel.fixture_pixel_index as usize
            })
            .collect();
        if reverse {
            indices.reverse();
        }
        let flags = if dither { format::ROUTE_DITHER } else { 0 }
            | if reverse { format::ROUTE_REVERSE } else { 0 };
        // Runs of consecutive pixels, rising, or falling when reversed.
        let mut indices = indices.into_iter().peekable();
        while let Some(head) = indices.next() {
            let (mut low, mut high) = (head, head + 1);
            if reverse {
                while low > 0 && indices.peek() == Some(&(low - 1)) {
                    indices.next();
                    low -= 1;
                }
            } else {
                while indices.peek() == Some(&high) {
                    indices.next();
                    high += 1;
                }
            }
            self.w.routes.push(format::Route {
                first: low as u32,
                end: high as u32,
                output: output.index as u32,
                start_slot: start_slot as u32,
                encoding: code,
                order,
                lookup,
                palette,
                flags,
            });
            start_slot += (high - low) * channels;
        }
        pixels.len()
    }

    /// The show: every record written, then the plan, layers, nodes and
    /// targets that the registered handles describe.
    pub(crate) fn finish(self, root: Option<SignalHandle<'id>>) -> alloc::boxed::Box<[u32]> {
        self.layout(root).finish(crate::view::FORMAT_VERSION)
    }

    /// A bytecode-free GPU show image, tagged with [`crate::view::GPU_FORMAT_VERSION`].
    pub(crate) fn finish_gpu(self, root: Option<SignalHandle<'id>>) -> alloc::boxed::Box<[u32]> {
        self.layout(root).finish(crate::view::GPU_FORMAT_VERSION)
    }

    fn layout(mut self, root: Option<SignalHandle<'id>>) -> SectionsWriter {
        let mut needs_curve_areas = false;
        for clip in &self.w.clips {
            let flags = self.w.programs[clip.program as usize].flags;
            needs_curve_areas |= flags & format::PROGRAM_USES_CURVE_INTEGRAL != 0;
        }
        for node in &self.nodes {
            if node.kind != format::NODE_OPERATOR {
                continue;
            }
            let flags = self.w.programs[node.program as usize].flags;
            needs_curve_areas |= flags & format::PROGRAM_USES_CURVE_INTEGRAL != 0;
        }
        core::mem::take(&mut self.interner).write(&mut self.w, needs_curve_areas);
        let full = self.target(&TargetGeometry::new(
            self.geometry.iter().enumerate(),
            TargetScope::PerFixture,
        ));
        let mut needs_spatial = vec![false; self.targets.len()];
        let mut needs_structure = vec![false; self.targets.len()];
        for clip in &self.w.clips {
            let flags = self.w.programs[clip.program as usize].flags;
            needs_spatial[clip.target as usize] |= flags & format::PROGRAM_USES_SPATIAL != 0;
            needs_structure[clip.target as usize] |= flags & format::PROGRAM_USES_STRUCTURE != 0;
        }
        for node in &self.nodes {
            if node.kind != format::NODE_OPERATOR {
                continue;
            }
            let flags = self.w.programs[node.program as usize].flags;
            needs_spatial[full.index] |= flags & format::PROGRAM_USES_SPATIAL != 0;
            needs_structure[full.index] |= flags & format::PROGRAM_USES_STRUCTURE != 0;
        }
        let mut fixture_spatial = vec![false; self.fixtures.len()];
        for (target, &spatial) in self.targets.iter().zip(&needs_spatial) {
            if spatial {
                for pixel in &target.pixels {
                    fixture_spatial[pixel.fixture_index] = true;
                }
            }
        }
        let w = &mut self.w;
        for (index, geometry) in self.geometry.iter().enumerate() {
            let fixture = self.storage[index];
            if geometry.retains_fixture() && fixture_spatial[fixture] {
                self.fixtures[fixture].positions = push(
                    &mut w.positions,
                    geometry.cells().iter().map(|&cell| {
                        let [x, y, z] = geometry.positions()[cell as usize];
                        format::Position { x, y, z }
                    }),
                );
            }
        }
        w.fixtures = core::mem::take(&mut self.fixtures);
        // Only clips and the plan read targets; routes were resolved when
        // they were added, so targets used only by routes are not written.
        let mut written = vec![NONE; self.targets.len()];
        written[full.index] = 0;
        for clip in &w.clips {
            written[clip.target as usize] = 0;
        }
        let (mut runs, mut indexed) = (Vec::new(), Vec::new());
        for (index, target) in self.targets.iter().enumerate() {
            if written[index] == NONE {
                continue;
            }
            written[index] = w.targets.len() as u32;
            let record = write_target(
                w,
                &mut runs,
                &mut indexed,
                target,
                needs_spatial[index],
                needs_structure[index],
            );
            w.targets.push(record);
        }
        for clip in &mut w.clips {
            clip.target = written[clip.target as usize];
        }
        for layer in &self.layers {
            let clips = push(&mut w.layer_order, layer.clips.iter().copied());
            let mut latest = 0u32;
            let ends: Vec<u32> = layer
                .clips
                .iter()
                .map(|&clip| {
                    let clip = &w.clips[clip as usize];
                    latest = latest.max(clip.start.saturating_add(clip.duration));
                    latest
                })
                .collect();
            w.layer_ends.extend(ends);
            w.layers.push(format::Layer {
                enabled: u32::from(layer.enabled),
                clips,
            });
        }
        let root = root.map(|signal| signal.index);
        // Only the nodes the output reads are written, inputs first as they
        // were built. Each writes a frame buffer free from its start until its
        // last reader runs.
        let mut live = vec![false; self.nodes.len()];
        if let Some(root) = root {
            live[root] = true;
        }
        for index in (0..self.nodes.len()).rev() {
            if live[index] {
                for &input in &self.nodes[index].inputs {
                    live[input as usize] = true;
                }
            }
        }
        let mut node_index = vec![NONE; self.nodes.len()];
        let mut last_read = vec![usize::MAX; self.nodes.len()];
        for (index, node) in self.nodes.iter().enumerate() {
            if live[index] {
                for &input in &node.inputs {
                    last_read[input as usize] = index;
                }
            }
        }
        let (mut free, mut buffers) = (Vec::<u32>::new(), 0);
        for (index, node) in self.nodes.iter().enumerate() {
            if !live[index] {
                continue;
            }
            let buffer = free.pop().unwrap_or_else(|| {
                buffers += 1;
                buffers - 1
            });
            for &input in &node.inputs {
                if last_read[input as usize] == index {
                    let input = &w.nodes[node_index[input as usize] as usize];
                    if !free.contains(&input.buffer) {
                        free.push(input.buffer);
                    }
                }
            }
            node_index[index] = w.nodes.len() as u32;
            let inputs = push(
                &mut w.node_inputs,
                node.inputs.iter().map(|&input| node_index[input as usize]),
            );
            let _ = push(&mut w.node_black_ports, node.black_ports.iter().copied());
            w.nodes.push(format::Node {
                kind: node.kind,
                layer: node.layer,
                program: node.program,
                params: node.params,
                inputs,
                buffer,
                black_inputs: node.black_inputs,
            });
        }
        let buffers = buffers.max(1);
        let mut offset = 0;
        for output in &self.outputs {
            w.outputs.push(format::Output {
                controller_index: output.controller_index,
                port: output.port,
                offset,
                width: output.bytes as u32,
            });
            offset += output.bytes as u32;
        }
        self.clip_index.sort_unstable_by_key(|entry| entry.id);
        w.clip_index = core::mem::take(&mut self.clip_index);
        w.live_automations = self
            .live
            .automations
            .into_iter()
            .map(|(word, rest)| format::LiveAutomation { word, rest })
            .collect();
        w.meta.push(format::Meta {
            frame_rate: self.timing.frame_rate(),
            frame_count: self.timing.frame_count(),
            duration: self.timing.duration().as_ticks(),
            pixel_count: self.pixel_count as u32,
            plan_target: written[full.index],
            root: root.map_or(NONE, |root| node_index[root]),
            buffers,
            collections: self.collections,
            controls: self.controls,
            live_words: self.live.words,
        });
        self.w
    }
}

/// A clip's played values, written.
fn played_values(w: &mut SectionsWriter, values: Vec<RoutedValue>) -> format::Range {
    let values = values
        .into_iter()
        .map(|value| format::PlayedValue {
            source: match value.source {
                PlayedSource::Velocity => format::PLAYED_VELOCITY,
                PlayedSource::PitchClass => format::PLAYED_PITCH_CLASS,
            },
            low: value.window.0,
            high: value.window.1,
            automations: push(
                &mut w.console_indices,
                value.automations.into_iter().map(u32::from),
            ),
        })
        .collect::<Vec<_>>();
    push(&mut w.played_values, values)
}

/// An action's record.
fn console_action(action: RoutedAction) -> format::ConsoleAction {
    let record = |kind: u32, target: u16| format::ConsoleAction {
        kind,
        target: u32::from(target),
        ..format::ConsoleAction::default()
    };
    // A held copy repeats every fixed length.
    let held = |kind: u32, clip: u16, length: SampleDuration| format::ConsoleAction {
        length: format::LENGTH_FIXED,
        axis: NONE,
        shortest: length.as_ticks(),
        longest: length.as_ticks(),
        ..record(kind, clip)
    };
    match action {
        RoutedAction::Play {
            clip,
            copies,
            length,
        } => {
            let (length, axis, shortest, longest) = match length {
                RoutedLength::Fixed(duration) => (format::LENGTH_FIXED, NONE, duration, duration),
                RoutedLength::Scaled {
                    by: LengthSource::Velocity,
                    shortest,
                    longest,
                } => (format::LENGTH_VELOCITY, NONE, shortest, longest),
                RoutedLength::Scaled {
                    by: LengthSource::Axis(control),
                    shortest,
                    longest,
                } => (format::LENGTH_AXIS, u32::from(control), shortest, longest),
            };
            format::ConsoleAction {
                copies: u32::from(copies),
                length,
                axis,
                shortest: shortest.as_ticks(),
                longest: longest.as_ticks(),
                ..record(format::ACTION_PLAY, clip)
            }
        }
        RoutedAction::Start { clip, length } => held(format::ACTION_START, clip, length),
        RoutedAction::Stop { clip } => record(format::ACTION_STOP, clip),
        RoutedAction::Toggle { clip, length } => held(format::ACTION_TOGGLE, clip, length),
        RoutedAction::Mark { collection } => record(format::ACTION_MARK, collection),
        RoutedAction::Set { automation, window } => format::ConsoleAction {
            low: window.0,
            high: window.1,
            ..record(format::ACTION_SET, automation)
        },
    }
}

/// Write a target's pixels, the smaller of runs and one record per pixel,
/// sharing equal lists, with its scope bounds.
fn write_target(
    w: &mut SectionsWriter,
    known_runs: &mut Vec<Range>,
    known_pixels: &mut Vec<Range>,
    target: &Target,
    spatial: bool,
    structure: bool,
) -> format::Target {
    let pixels = &target.pixels;
    let runs = target.runs();
    let (kind, range) = if !crate::targets::store_runs(runs.len(), pixels.len()) {
        let indexed: Vec<_> = pixels
            .iter()
            .map(|pixel| format::Pixel {
                fixture: pixel.fixture_index as u32,
                cell: pixel.fixture_pixel_index,
                index: pixel.pixel_index as u32,
                count: pixel.pixel_count as u32,
            })
            .collect();
        (
            format::PIXELS_INDEXED,
            shared(&mut w.pixels, known_pixels, &indexed),
        )
    } else {
        (
            format::PIXELS_RUNS,
            shared(&mut w.pixel_runs, known_runs, &runs),
        )
    };
    let spatial = if spatial {
        let mut runs = Vec::<format::SpatialRun>::new();
        for (index, (context, structure)) in
            target.spatial.iter().zip(&target.structure).enumerate()
        {
            let next = format::SpatialRun {
                end: index as u32 + 1,
                min: context.min,
                max: context.max,
                members: structure.members,
                strands: structure.strands,
                strand_length: structure.strand_length,
            };
            match runs.last_mut() {
                Some(run)
                    if run.min.map(f32::to_bits) == next.min.map(f32::to_bits)
                        && run.max.map(f32::to_bits) == next.max.map(f32::to_bits)
                        && (run.members, run.strands, run.strand_length)
                            == (next.members, next.strands, next.strand_length) =>
                {
                    run.end = next.end;
                }
                _ => runs.push(next),
            }
        }
        push(&mut w.spatial_runs, runs)
    } else {
        Range::EMPTY
    };
    let max_count = pixels
        .iter()
        .fold(0, |count, pixel| count.max(pixel.pixel_count));
    let sample_count = if pixels.len() > max_count {
        max_count
    } else {
        0
    };
    format::Target {
        kind,
        pixels: range,
        spatial,
        sample_count: sample_count as u32,
        structure: if structure {
            push(
                &mut w.pixel_structure,
                target.structure.iter().map(|pixel| format::PixelStructure {
                    member: pixel.member,
                    strand: pixel.strand,
                    along: pixel.along,
                }),
            )
        } else {
            Range::EMPTY
        },
    }
}
