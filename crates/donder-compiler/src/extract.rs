use crate::{
    CompileError, Target,
    geometry::{Column, Columns, TargetScope},
    graph::{Impl, Rule, Saturated, Shape},
};
use donder_ir::{Binder, Clock, ExprId, Literal, Observation, Op};
use donder_machine::Kernel;
use donder_machine::{Error, Instruction, Layout, LayoutBuilder};
use donder_values::{Color, Kind, Number, Primitive, Scalar, Tick};

use std::collections::BTreeMap;
mod bound;
mod live;
mod search;
use donder_machine::Sense;
use std::rc::Rc;

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Plan {
    pub work: u64,
    key: search::Key,
    direct: bool,
    compact: u64,
    pub source: ExprId,
    pub witness: Rc<Impl<egg::Id>>,
    pub inputs: Vec<Rc<Plan>>,
    stages: Vec<Rc<Plan>>,
}

#[derive(Clone, Copy)]
struct Invocation {
    clip: Option<donder_ir::ClipId>,
    start: Tick,
    duration: Tick,
    rate: core::num::NonZeroU32,
    target: TargetScope,
    voice: Option<u32>,
}

type Trace<'a> =
    dyn FnMut(&Plan, Option<Instruction>, &LayoutBuilder, Option<donder_ir::ClipId>) + 'a;

struct Allocation<'a> {
    defs: &'a donder_ir::Definitions,
    geometry: &'a crate::geometry::Facts,
    assets: crate::assets::Assets,
    checker: LayoutBuilder,
    columns: Columns,
    slots: live::Slots,
    tables: BTreeMap<(search::Key, Option<u32>), donder_machine::Scan>,
    functions: BTreeMap<egg::Id, (Kind, u32)>,
}
impl Allocation<'_> {
    // Map the loop ordinal to the original logical pixel for both
    // ordered folds and materialized scans.
    fn pixel_at(&mut self, domain: &donder_ir::Domain) -> Result<Instruction, Error> {
        use donder_ir::Domain;
        Ok(match domain {
            Domain::Fixture => Instruction::FixturePixel(self.columns.mapping()?),
            Domain::Target(id) => {
                let Instruction::Column(_, slot) =
                    self.columns.assign(Column::Ordered(*id), Kind::Int)?
                else {
                    unreachable!()
                };
                Instruction::Gather(slot)
            }
            _ => unreachable!("non-identity mapping"),
        })
    }
}
fn components<'a>(t: &'a Shape, kinds: &mut Vec<&'a Shape>) {
    match t {
        Shape::Row(_) | Shape::Scalar(_) => kinds.push(t),
        Shape::Product(fields) => {
            for field in fields {
                components(field, kinds)
            }
        }
        _ => unreachable!("concrete product"),
    }
}

fn extent(t: &Shape) -> Result<u32, Error> {
    match t {
        Shape::Row(r) => r.storage(),
        Shape::Scalar(k) => Ok(donder_machine::words(*k) as u32),
        Shape::Product(fields) => fields
            .iter()
            .try_fold(0u32, |n, f| n.checked_add(extent(f)?).ok_or(Error::Extent)),
        _ => Err(Error::DataFlow),
    }
}
impl Plan {
    #[cfg(any(test, feature = "tooling"))]
    pub(super) fn evidence(
        &self,
        instruction: Option<Instruction>,
        cursor: &LayoutBuilder,
        clip: Option<donder_ir::ClipId>,
    ) -> crate::Witness {
        crate::Witness {
            source: self.source,
            class: usize::from(self.key.class),
            rule: self.witness.rule.name(),
            scope: crate::ExecutionScope {
                clip,
                ..self.key.scope()
            },
            instruction,
            code_end: cursor.position(),
            stack_words: cursor.stack_words(),
        }
    }

    pub(super) fn visit(
        &self,
        defs: &donder_ir::Definitions,
        projection: &crate::projection::Projection,
        mut step: impl FnMut(&Plan, Option<Instruction>, &LayoutBuilder, Option<donder_ir::ClipId>),
    ) -> Result<(Layout, Columns, crate::assets::Assets), Error> {
        let Op::Show(show) = &self.witness.erasure.op else {
            return Err(Error::DataFlow);
        };
        let mut layout = Allocation {
            geometry: &projection.geometry,
            defs,
            assets: crate::assets::Assets::default(),
            checker: LayoutBuilder::new(projection.len(), show.rate),
            columns: Columns::default(),
            slots: live::Slots::default(),
            tables: BTreeMap::new(),
            functions: BTreeMap::new(),
        };

        let invocation = Invocation {
            clip: None,
            start: Tick(0),
            duration: show.duration,
            rate: show.rate,
            target: None,
            voice: None,
        };
        layout
            .slots
            .allocate(self, defs, show, &mut layout.checker, &mut step)?;
        self.place(&mut layout, &mut BTreeMap::new(), &mut step, invocation)?;
        crate::routing::measure(show, &mut layout.checker)?;
        Ok((layout.checker.finish()?, layout.columns, layout.assets))
    }

    fn place(
        &self,
        layout: &mut Allocation,
        bindings: &mut BTreeMap<Binder, u32>,
        step: &mut Trace<'_>,
        invocation: Invocation,
    ) -> Result<(), Error> {
        let emit = |layout: &mut Allocation, step: &mut Trace<'_>, inst| {
            layout.checker.push(inst)?;
            step(self, Some(inst), &layout.checker, invocation.clip);
            Ok::<_, Error>(())
        };
        let clear = |ty: &Shape, layout: &mut Allocation, step: &mut Trace<'_>| {
            // Unobserved payload words carry canonical, well-typed values.
            let mut kinds = vec![];
            components(ty, &mut kinds);
            for part in kinds {
                let k = match part {
                    Shape::Row(row) => {
                        emit(layout, step, Instruction::Tabulate(*row))?;
                        row.kind
                    }
                    Shape::Scalar(k) => *k,
                    _ => unreachable!(),
                };
                let zero = match k {
                    Kind::Bool => Scalar::Bool(false),
                    Kind::Int => Scalar::Int(0),
                    Kind::Float => Scalar::Float(Number::ZERO),
                    Kind::Color => Scalar::Color(Color::BLACK),
                };
                emit(layout, step, Instruction::Load(zero))?;
                if let Shape::Row(r) = part {
                    emit(layout, step, Instruction::Append(*r))?;
                }
            }
            Ok::<_, Error>(())
        };
        let kind = || match self.witness.sort {
            Shape::Scalar(k) => k,
            _ => unreachable!("scalar witness"),
        };
        match self.witness.rule {
            Rule::Procedure => {
                let Op::Lambda(x) = self.witness.erasure.op else {
                    unreachable!()
                };
                let Shape::Procedure(arg, result) = &self.witness.sort else {
                    unreachable!()
                };
                layout
                    .functions
                    .insert(self.key.class, (*arg, layout.checker.position()));
                emit(layout, step, Instruction::Function(*arg))?;
                self.inputs[0].place(layout, &mut BTreeMap::from([(x, 0)]), step, invocation)?;
                emit(layout, step, Instruction::Return(*result))
            }
            Rule::Invoke => {
                let (kind, pc) = layout.functions[&self.inputs[0].key.class];
                self.inputs[1].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Call(kind, pc))
            }
            Rule::Case => {
                let Op::CaseOpt(x) = self.witness.erasure.op else {
                    unreachable!()
                };
                let slot = layout.checker.stack_words();
                self.inputs[0].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Branch)?;
                let offset = layout.checker.stack_words() - slot;
                bindings.insert(x, slot);
                self.inputs[2].place(layout, bindings, step, invocation)?;
                bindings.remove(&x);
                emit(layout, step, Instruction::Otherwise)?;
                self.inputs[1].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Join)?;
                let total = layout.checker.stack_words() - slot;
                emit(
                    layout,
                    step,
                    Instruction::Pick {
                        total,
                        offset,
                        width: total - offset,
                    },
                )
            }
            Rule::Optional | Rule::Variant => {
                let Shape::Product(parts) = &self.witness.sort else {
                    unreachable!()
                };
                let selected = match self.witness.erasure.op {
                    Op::Variant(_, tag) => Some(tag),
                    Op::Keep => Some(0),
                    Op::Skip(_) => None,
                    _ => unreachable!(),
                };
                let mut arm = |i, ty: &Shape| -> Result<(), Error> {
                    if selected == Some(i) {
                        for input in &self.inputs {
                            input.place(layout, bindings, step, invocation)?;
                        }
                    } else {
                        clear(ty, layout, step)?;
                    }
                    emit(
                        layout,
                        step,
                        Instruction::Load(Scalar::Bool(selected == Some(i))),
                    )
                };
                if self.witness.rule == Rule::Optional {
                    arm(0, &parts[0])?;
                } else {
                    for (i, part) in parts.iter().enumerate() {
                        let Shape::Product(payload) = part else {
                            unreachable!()
                        };
                        arm(i, &payload[0])?;
                    }
                }
                Ok(())
            }
            Rule::Bind => {
                let Op::Let(x) = self.witness.erasure.op else {
                    unreachable!()
                };
                let slot = layout.checker.stack_words();
                self.inputs[0].place(layout, bindings, step, invocation)?;
                let offset = layout.checker.stack_words() - slot;
                bindings.insert(x, slot);
                self.inputs[1].place(layout, bindings, step, invocation)?;
                bindings.remove(&x);
                let total = layout.checker.stack_words() - slot;
                emit(
                    layout,
                    step,
                    Instruction::Pick {
                        total,
                        offset,
                        width: total - offset,
                    },
                )
            }
            Rule::Product => {
                for input in &self.inputs {
                    input.place(layout, bindings, step, invocation)?;
                }
                step(self, None, &layout.checker, invocation.clip);
                Ok(())
            }
            Rule::Project | Rule::Payload => {
                let (Op::Project(i) | Op::Payload(i)) = self.witness.erasure.op else {
                    unreachable!()
                };
                let input = &self.inputs[0];
                let Shape::Product(items) = &input.witness.sort else {
                    unreachable!()
                };
                input.place(layout, bindings, step, invocation)?;
                let offset = items[..i]
                    .iter()
                    .try_fold(0u32, |n, f| n.checked_add(extent(f)?).ok_or(Error::Extent))?;
                emit(
                    layout,
                    step,
                    Instruction::Pick {
                        total: extent(&input.witness.sort)?,
                        offset,
                        width: extent(&self.witness.sort)?,
                    },
                )
            }
            Rule::Table | Rule::Stage => {
                use crate::graph::Extent;
                use donder_machine::{Scan, Span};
                let (domain, acc, i) = match &self.witness.erasure.op {
                    Op::Scan(d, a, i) => (d, Some(*a), *i),
                    Op::Tabulate(d, i) => (d, None, *i),
                    _ => unreachable!(),
                };
                let width = extent(&self.inputs[0].witness.sort)?;
                let span = match self.witness.scan {
                    Some(Extent::Fixed(lo, hi)) => Span::Fixed { lo, hi },
                    Some(Extent::Pixels(lo, hi)) => Span::Pixels { lo, hi },
                    Some(Extent::Fixtures(groups)) => Span::Fixtures {
                        column: layout.columns.mapping()?,
                        groups,
                    },
                    None => unreachable!(),
                };
                let scan = Scan {
                    span,
                    width,
                    offset: layout.checker.table_words(),
                };
                emit(layout, step, Instruction::Stage(scan))?;
                // Inactive invocations cannot run their seed or update. The
                // whole span still has a defined signature at every reader.
                let active = self
                    .key
                    .clip
                    .map(|site| match site.origin.expect("stage clock").1 {
                        Clock::Timed { start, duration } => Instruction::Active(start, duration),
                        Clock::Played => Instruction::Sense(
                            invocation.voice.expect("played stage"),
                            Sense::Active,
                        ),
                    });
                let part = |input: &Plan,
                            layout: &mut Allocation,
                            bindings: &mut BTreeMap<Binder, u32>,
                            step: &mut Trace<'_>| {
                    if let Some(test) = active {
                        emit(layout, step, test)?;
                        emit(layout, step, Instruction::Branch)?;
                    }
                    input.place(layout, bindings, step, invocation)?;
                    if active.is_some() {
                        emit(layout, step, Instruction::Otherwise)?;
                        clear(&input.witness.sort, layout, step)?;
                        emit(layout, step, Instruction::Join)?;
                    }
                    Ok::<_, Error>(())
                };
                if acc.is_some() {
                    part(&self.inputs[0], layout, bindings, step)?;
                } else {
                    // A map never reads the initial cell.
                    clear(&self.inputs[0].witness.sort, layout, step)?;
                }
                emit(layout, step, Instruction::Seed)?;
                use donder_ir::Domain;
                let mapped = matches!(domain, Domain::Target(_) | Domain::Fixture);
                if mapped {
                    bindings.insert(i, layout.checker.stack_words());
                    emit(layout, step, Instruction::Local(Kind::Int, 0))?;
                    let map = layout.pixel_at(domain)?;
                    emit(layout, step, map)?;
                } else {
                    bindings.insert(i, 0);
                }
                if let Some(a) = acc {
                    bindings.insert(a, 1);
                }
                part(self.inputs.last().unwrap(), layout, bindings, step)?;
                if mapped {
                    emit(
                        layout,
                        step,
                        Instruction::Pick {
                            total: width + 1,
                            offset: 1,
                            width,
                        },
                    )?;
                }
                bindings.remove(&i);
                if let Some(a) = acc {
                    bindings.remove(&a);
                }
                layout
                    .tables
                    .insert((self.key.clone(), invocation.voice), scan);
                emit(layout, step, Instruction::Yield)
            }
            Rule::ArrayRead | Rule::Prefix => {
                let scan = *layout
                    .tables
                    .get(&(self.inputs[0].key.clone(), invocation.voice))
                    .ok_or(Error::DataFlow)?;
                self.inputs[1].place(layout, bindings, step, invocation)?;
                if self.witness.rule == Rule::ArrayRead {
                    let donder_machine::Span::Fixed { lo, hi } = scan.span else {
                        unreachable!()
                    };
                    // Clamp before subtracting so even signed extremes select
                    // a valid one-based cell and cannot wrap into the seed.
                    emit(layout, step, Instruction::Load(Scalar::Int(lo)))?;
                    emit(layout, step, Instruction::Load(Scalar::Int(hi - 1)))?;
                    emit(
                        layout,
                        step,
                        Instruction::Apply(Kernel::new(Primitive::Clamp, &[Kind::Int; 3])?),
                    )?;
                    emit(
                        layout,
                        step,
                        Instruction::Load(Scalar::Int(lo.wrapping_sub(1))),
                    )?;
                    emit(
                        layout,
                        step,
                        Instruction::Apply(Kernel::new(Primitive::Sub, &[Kind::Int; 2])?),
                    )?;
                }
                emit(layout, step, Instruction::Fetch(scan))
            }
            Rule::SpatialFold => {
                use donder_ir::Domain;
                let Op::Fold(ref domain, a, i) = self.witness.erasure.op else {
                    unreachable!()
                };
                let width = extent(&self.witness.sort)?;
                let ordinal = layout.checker.stack_words();
                emit(layout, step, Instruction::Load(Scalar::Int(0)))?;
                let upper = if *domain == Domain::Fixture {
                    layout
                        .columns
                        .assign(Column::Read(Observation::Count, None), Kind::Int)?
                } else {
                    Instruction::Load(Scalar::Int(
                        i32::try_from(self.witness.elements).map_err(|_| Error::Extent)?,
                    ))
                };
                emit(layout, step, upper)?;
                bindings.insert(a, layout.checker.stack_words());
                self.inputs[0].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Fold(width))?;
                if *domain == Domain::Layout {
                    bindings.insert(i, ordinal);
                } else {
                    bindings.insert(i, layout.checker.stack_words());
                    emit(layout, step, Instruction::Local(Kind::Int, ordinal))?;
                    let read = layout.pixel_at(domain)?;
                    emit(layout, step, read)?;
                }
                self.inputs[1].place(layout, bindings, step, invocation)?;
                if *domain != Domain::Layout {
                    emit(
                        layout,
                        step,
                        Instruction::Pick {
                            total: width + 1,
                            offset: 1,
                            width,
                        },
                    )?;
                }
                bindings.remove(&i);
                bindings.remove(&a);
                emit(layout, step, Instruction::Next(width))
            }
            Rule::BuildRow => {
                let Op::Tabulate(_, i) = self.witness.erasure.op else {
                    unreachable!()
                };
                let row = self.witness.sort.row().unwrap();
                emit(layout, step, Instruction::Tabulate(row))?;
                bindings.insert(i, layout.checker.stack_words() - 1);
                self.inputs[0].place(layout, bindings, step, invocation)?;
                bindings.remove(&i);
                emit(layout, step, Instruction::Append(row))
            }
            Rule::PreviousRead => {
                let (x, row) = self.witness.previous.unwrap();
                self.inputs[0].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Element(row, bindings[&x]))
            }
            Rule::RowRead => {
                let row = self.inputs[0].witness.sort.row().unwrap();
                let slot = layout.checker.stack_words();
                self.inputs[0].place(layout, bindings, step, invocation)?;
                self.inputs[1].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Element(row, slot))?;
                let width = donder_machine::words(row.kind) as u32;
                let offset = row.storage()?;
                emit(
                    layout,
                    step,
                    Instruction::Pick {
                        total: offset + width,
                        offset,
                        width,
                    },
                )
            }
            Rule::RangeFold => {
                let Op::Fold(_, a, i) = self.witness.erasure.op else {
                    unreachable!("range witness")
                };
                let index = layout.checker.stack_words();
                self.inputs[0].place(layout, bindings, step, invocation)?;
                self.inputs[1].place(layout, bindings, step, invocation)?;
                let state = layout.checker.stack_words();
                self.inputs[2].place(layout, bindings, step, invocation)?;
                let width = extent(&self.witness.sort)?;
                emit(layout, step, Instruction::Fold(width))?;
                bindings.insert(a, state);
                bindings.insert(i, index);
                self.inputs[3].place(layout, bindings, step, invocation)?;
                bindings.remove(&i);
                bindings.remove(&a);
                emit(layout, step, Instruction::Next(width))
            }
            Rule::Branch => {
                self.inputs[0].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Branch)?;
                self.inputs[1].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Otherwise)?;
                self.inputs[2].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Join)
            }
            Rule::Argument => {
                let Op::Var(x) = self.witness.erasure.op else {
                    unreachable!("bound operand")
                };
                let mut slot = *bindings.get(&x).ok_or(Error::DataFlow)?;
                let mut kinds = vec![];
                components(&self.witness.sort, &mut kinds);
                for part in kinds {
                    let load = match part {
                        Shape::Row(r) => Instruction::CopyRow(*r, slot),
                        Shape::Scalar(k) => Instruction::Local(*k, slot),
                        _ => unreachable!(),
                    };
                    emit(layout, step, load)?;
                    slot += extent(part)?;
                }
                Ok(())
            }
            Rule::Text => {
                let Op::Literal(Literal::Text(text)) = &self.witness.erasure.op else {
                    unreachable!()
                };
                emit(
                    layout,
                    step,
                    Instruction::Load(Scalar::Int(text.chars().count() as i32)),
                )?;
                for c in text
                    .chars()
                    .chain(core::iter::repeat('\0'))
                    .take(donder_values::TEXT_LIMIT)
                {
                    emit(layout, step, Instruction::Load(Scalar::Int(c as i32)))?;
                }
                Ok(())
            }
            Rule::TextLength => {
                self.inputs[0].place(layout, bindings, step, invocation)?;
                emit(
                    layout,
                    step,
                    Instruction::Pick {
                        total: extent(&self.inputs[0].witness.sort)?,
                        offset: 0,
                        width: 1,
                    },
                )
            }
            Rule::Immediate => {
                let Op::Literal(Literal::Scalar(c)) = self.witness.erasure.op else {
                    unreachable!("literal premise")
                };
                emit(layout, step, Instruction::Load(c))
            }
            Rule::Resource => {
                let Op::Literal(Literal::Resource(id)) = self.witness.erasure.op else {
                    unreachable!()
                };
                emit(
                    layout,
                    step,
                    Instruction::Load(Scalar::Int(layout.slots.handles[&id])),
                )
            }
            Rule::Inspect | Rule::SelectAsset => {
                use crate::assets::Key;
                use donder_ir::{Driver, Resource};
                use donder_machine::{Origin, Query, Read, Source};
                let Op::Observe(obs) = self.witness.erasure.op else {
                    unreachable!()
                };
                if let Observation::Axis(id) = obs {
                    return emit(
                        layout,
                        step,
                        Instruction::Sense(layout.slots.controls[&id], Sense::Axis),
                    );
                }
                let operation = crate::assets::read(obs).unwrap();
                let origin = invocation.voice.map_or(
                    Origin::Timed(invocation.start, invocation.duration),
                    Origin::Played,
                );
                let slot = layout.checker.stack_words();
                for input in &self.inputs {
                    input.place(layout, bindings, step, invocation)?;
                }
                let width = layout.checker.stack_words() - slot;
                let select = self.witness.rule == Rule::SelectAsset;
                let last = self.witness.resources.len().saturating_sub(1);
                for branch in 0..=last {
                    let id = self.witness.resources.get(branch).copied();
                    if branch < last {
                        emit(layout, step, Instruction::Local(Kind::Int, slot))?;
                        emit(
                            layout,
                            step,
                            Instruction::Load(Scalar::Int(layout.slots.handles[&id.unwrap()])),
                        )?;
                        emit(
                            layout,
                            step,
                            Instruction::Apply(Kernel::new(Primitive::Equal, &[Kind::Int; 2])?),
                        )?;
                        emit(layout, step, Instruction::Branch)?;
                    }
                    if select {
                        let mut offset = slot + 1;
                        for arg in &self.inputs[1..] {
                            let mut parts = vec![];
                            components(&arg.witness.sort, &mut parts);
                            for part in parts {
                                let Shape::Scalar(k) = part else {
                                    return Err(Error::DataFlow);
                                };
                                emit(layout, step, Instruction::Local(*k, offset))?;
                                offset += extent(part)?;
                            }
                        }
                    }
                    let source = if let Some(id) = id {
                        match layout.defs.asset(id).unwrap() {
                            Resource::LiveMarks => Source::LiveMarks(layout.slots.marks[&id]),
                            Resource::DrivenCurve(donder_ir::DrivenCurve::Axis(c)) => {
                                Source::Axis(layout.slots.controls[c])
                            }
                            Resource::Automation(Driver::Axis(c)) => {
                                let axis = layout.slots.controls[c];
                                if operation == Read::Integral {
                                    Source::Track(axis, layout.slots.tracks[&(*c, origin)])
                                } else {
                                    Source::Axis(axis)
                                }
                            }
                            _ => layout.assets.locate(layout.defs, Key::Resource(id))?,
                        }
                    } else if matches!(
                        operation,
                        Read::AudioWave | Read::AudioLevel | Read::AudioBand
                    ) {
                        layout.assets.locate(layout.defs, Key::Audio)?
                    } else {
                        Source::None
                    };
                    emit(
                        layout,
                        step,
                        Instruction::Inspect(Query {
                            operation,
                            source,
                            origin,
                        }),
                    )?;
                    if branch < last {
                        emit(layout, step, Instruction::Otherwise)?;
                    }
                }
                for _ in 0..last {
                    emit(layout, step, Instruction::Join)?;
                }
                if select {
                    let n = extent(&self.witness.sort)?;
                    emit(
                        layout,
                        step,
                        Instruction::Pick {
                            total: width + n,
                            offset: width,
                            width: n,
                        },
                    )?;
                }
                Ok(())
            }
            Rule::QueryTime
                if invocation.voice.is_some()
                    && self.witness.erasure.op != Op::Observe(Observation::FrameRate) =>
            {
                let Op::Observe(o) = self.witness.erasure.op else {
                    unreachable!()
                };
                let field = match o {
                    Observation::Time => Sense::Time,
                    Observation::Progress => Sense::Progress,
                    Observation::Duration => Sense::Duration,
                    Observation::Frame => Sense::Frame(invocation.rate),
                    Observation::Velocity => Sense::Velocity,
                    Observation::PitchClass => Sense::PitchClass,
                    _ => unreachable!(),
                };
                emit(
                    layout,
                    step,
                    Instruction::Sense(invocation.voice.unwrap(), field),
                )
            }
            Rule::QueryTime => emit(
                layout,
                step,
                match self.witness.erasure.op {
                    Op::Observe(Observation::Velocity | Observation::PitchClass) => {
                        Instruction::Load(Scalar::Float(Number::ZERO))
                    }
                    Op::Observe(Observation::Time) => Instruction::Time(invocation.start),
                    Op::Observe(Observation::Progress) => {
                        Instruction::Progress(invocation.start, invocation.duration)
                    }
                    Op::Observe(Observation::Duration) => {
                        Instruction::Load(Scalar::Float(Number::new(invocation.duration.seconds())))
                    }
                    Op::Observe(Observation::Frame) => {
                        Instruction::Frame(invocation.start, invocation.rate)
                    }
                    Op::Observe(Observation::FrameRate) => {
                        Instruction::Load(Scalar::Float(Number::new(invocation.rate.get() as f32)))
                    }
                    _ => unreachable!("clock witness"),
                },
            ),
            Rule::Fused | Rule::Reuse => {
                let slot = layout.checker.stack_words();
                self.inputs[0].place(layout, bindings, step, invocation)?;
                let kernel = self.witness.kernel.expect("checked repeated input");
                if self.witness.rule == Rule::Reuse {
                    for &kind in &kernel.inputs()[1..] {
                        emit(layout, step, Instruction::Local(kind, slot))?;
                    }
                    emit(layout, step, Instruction::Apply(kernel))
                } else {
                    emit(layout, step, Instruction::Repeat(kernel))
                }
            }
            Rule::Primitive => {
                for input in &self.inputs {
                    input.place(layout, bindings, step, invocation)?;
                }
                emit(
                    layout,
                    step,
                    Instruction::Apply(self.witness.kernel.expect("typed kernel")),
                )
            }
            Rule::Membership => {
                use donder_ir::Domain;
                self.inputs[0].place(layout, bindings, step, invocation)?;
                let (column, expected) = match self.witness.membership {
                    Some(Domain::Target(id)) => {
                        (Column::Membership(id), Instruction::Load(Scalar::Int(1)))
                    }
                    Some(Domain::Fixture) => (
                        Column::FixtureId,
                        layout.columns.assign(Column::FixtureId, Kind::Int)?,
                    ),
                    _ => unreachable!("pixel mask"),
                };
                let Instruction::Column(_, slot) = layout.columns.assign(column, Kind::Int)? else {
                    unreachable!()
                };
                emit(layout, step, Instruction::Gather(slot))?;
                emit(layout, step, expected)?;
                emit(
                    layout,
                    step,
                    Instruction::Apply(Kernel::new(Primitive::Equal, &[Kind::Int, Kind::Int])?),
                )
            }
            Rule::ConstantCoordinate => {
                let Op::Observe(o) = self.witness.erasure.op else {
                    unreachable!("coordinate")
                };
                let value = layout
                    .geometry
                    .constant(invocation.target, o)
                    .ok_or(Error::DataFlow)?;
                emit(layout, step, Instruction::Load(value))
            }
            Rule::SharedCoordinate | Rule::ReadColumn => {
                let scope = if self.witness.rule == Rule::SharedCoordinate {
                    None
                } else {
                    invocation.target
                };
                let Op::Observe(o) = self.witness.erasure.op else {
                    unreachable!("coordinate")
                };
                let column = layout.columns.assign(Column::Read(o, scope), kind())?;
                emit(layout, step, column)
            }
            Rule::Coordinate => emit(
                layout,
                step,
                match self.witness.erasure.op {
                    Op::Observe(Observation::Index) => Instruction::Index,
                    Op::Observe(Observation::Count) => Instruction::Count,
                    Op::Observe(Observation::Fraction) => Instruction::Fraction,
                    _ => unreachable!("fixture coordinate"),
                },
            ),
            Rule::Map(width) | Rule::Broadcast(width) => {
                for entry in &self.inputs {
                    layout.tables.clear();
                    layout.functions.clear();
                    for stage in &entry.stages {
                        // The selected stage belongs to one invocation.
                        // Sharing syntax between clocks never shares its data.
                        if let Some(site) = stage.key.clip {
                            let target = Some((site.target, site.scope));
                            let (clip, clock) = site.origin.expect("stage clock");
                            match clock {
                                Clock::Timed { start, duration } => stage.place(
                                    layout,
                                    bindings,
                                    step,
                                    Invocation {
                                        clip: Some(clip),
                                        start,
                                        duration,
                                        target,
                                        ..invocation
                                    },
                                )?,
                                Clock::Played => {
                                    let (base, copies) = layout.slots.pools[&clip];
                                    for copy in 0..u32::from(copies) {
                                        let voice = Some(base + copy * donder_machine::VOICE_WORDS);
                                        stage.place(
                                            layout,
                                            bindings,
                                            step,
                                            Invocation {
                                                clip: Some(clip),
                                                target,
                                                voice,
                                                ..invocation
                                            },
                                        )?;
                                    }
                                }
                            }
                        } else {
                            stage.place(layout, bindings, step, invocation)?;
                        }
                    }
                    if matches!(self.witness.rule, Rule::Map(_)) {
                        emit(layout, step, Instruction::Strip(width))?;
                        entry.place(layout, bindings, step, invocation)?;
                        emit(layout, step, Instruction::Store)?;
                    } else {
                        entry.place(layout, bindings, step, invocation)?;
                        emit(layout, step, Instruction::Paint(width))?;
                    }
                }
                Ok(())
            }
            Rule::Pixel => emit(layout, step, Instruction::Pixel),
            Rule::BoundSample => {
                let Op::Tabulate(_, x) = self.witness.erasure.op else {
                    unreachable!()
                };
                bindings.insert(x, layout.checker.stack_words());
                emit(layout, step, Instruction::Pixel)?;
                self.inputs[0].place(layout, bindings, step, invocation)?;
                bindings.remove(&x);
                let width = extent(&self.inputs[0].witness.sort)?;
                emit(
                    layout,
                    step,
                    Instruction::Pick {
                        total: 1 + width,
                        offset: 1,
                        width,
                    },
                )
            }
            Rule::Lookup | Rule::Point => {
                self.inputs[1].place(layout, bindings, step, invocation)?;
                let seek = if self.witness.rule == Rule::Point {
                    Instruction::Absolute
                } else {
                    Instruction::Seek(layout.columns.mapping()?)
                };
                emit(layout, step, seek)?;
                emit(layout, step, Instruction::Branch)?;
                self.inputs[0].place(layout, bindings, step, invocation)?;
                emit(layout, step, Instruction::Otherwise)?;
                clear(&self.witness.sort, layout, step)?;
                emit(layout, step, Instruction::Join)?;
                emit(
                    layout,
                    step,
                    Instruction::Restore(extent(&self.witness.sort)?),
                )
            }
            Rule::Current | Rule::Sample => {
                self.inputs[0].place(layout, bindings, step, invocation)
            }
            Rule::Voices | Rule::MaskedVoices => {
                let Op::Clip(clip, id, scope, Clock::Played) = self.witness.erasure.op else {
                    unreachable!()
                };
                let (base, copies) = layout.slots.pools[&clip];
                let black = Instruction::Load(Scalar::Color(Color::BLACK));
                let masked = self.witness.rule == Rule::MaskedVoices;
                if masked {
                    let mask = layout.columns.assign(Column::Active(id), Kind::Bool)?;
                    emit(layout, step, mask)?;
                    emit(layout, step, Instruction::Branch)?;
                }
                emit(layout, step, black)?;
                for copy in 0..u32::from(copies) {
                    let slot = base + copy * donder_machine::VOICE_WORDS;
                    emit(layout, step, Instruction::Sense(slot, Sense::Active))?;
                    emit(layout, step, Instruction::Branch)?;
                    self.inputs[0].place(
                        layout,
                        bindings,
                        step,
                        Invocation {
                            clip: Some(clip),
                            target: Some((id, scope)),
                            voice: Some(slot),
                            ..invocation
                        },
                    )?;
                    emit(layout, step, Instruction::Otherwise)?;
                    emit(layout, step, black)?;
                    emit(layout, step, Instruction::Join)?;
                    emit(
                        layout,
                        step,
                        Instruction::Apply(Kernel::new(
                            Primitive::Lighten,
                            &[Kind::Color, Kind::Color],
                        )?),
                    )?;
                }
                if masked {
                    emit(layout, step, Instruction::Otherwise)?;
                    emit(layout, step, black)?;
                    emit(layout, step, Instruction::Join)?;
                }
                Ok(())
            }
            Rule::Timed | Rule::MaskedClip | Rule::Deposit | Rule::MaskedDeposit => {
                let Op::Clip(clip, id, scope, Clock::Timed { start, duration }) =
                    self.witness.erasure.op
                else {
                    unreachable!("timed witness")
                };
                let masked = matches!(self.witness.rule, Rule::MaskedClip | Rule::MaskedDeposit);
                let pass = matches!(self.witness.rule, Rule::Deposit | Rule::MaskedDeposit);
                if pass {
                    let mask = masked
                        .then(|| layout.columns.index(Column::Active(id), Kind::Bool))
                        .transpose()?;
                    emit(layout, step, Instruction::BeginClip(start, duration, mask))?;
                } else if masked {
                    let mask = layout.columns.assign(Column::Active(id), Kind::Bool)?;
                    emit(layout, step, mask)?;
                    emit(layout, step, Instruction::Branch)?;
                }
                if !pass {
                    emit(layout, step, Instruction::Active(start, duration))?;
                    emit(layout, step, Instruction::Branch)?;
                }
                self.inputs[0].place(
                    layout,
                    bindings,
                    step,
                    Invocation {
                        clip: Some(clip),
                        start,
                        duration,
                        voice: None,
                        target: Some((id, scope)),
                        ..invocation
                    },
                )?;
                for _ in 0..(usize::from(!pass) * (1 + usize::from(masked))) {
                    emit(layout, step, Instruction::Otherwise)?;
                    emit(layout, step, Instruction::Load(Scalar::Color(Color::BLACK)))?;
                    emit(layout, step, Instruction::Join)?;
                }
                if pass {
                    emit(layout, step, Instruction::EndClip)?;
                }
                Ok(())
            }
            Rule::BatchLayer => {
                let scan = donder_machine::Scan {
                    span: donder_machine::Span::Pixels { lo: 0, hi: 0 },
                    width: 3,
                    offset: layout.checker.table_words(),
                };
                emit(layout, step, Instruction::ClearLayer(scan))?;
                for input in &self.inputs {
                    input.place(layout, bindings, step, invocation)?;
                }
                emit(layout, step, Instruction::FinishLayer)?;
                layout.tables.insert((self.key.clone(), None), scan);
                Ok(())
            }
            Rule::ReadLayer => {
                let scan = layout.tables[&(self.inputs[0].key.clone(), None)];
                emit(layout, step, Instruction::Load(Scalar::Int(0)))?;
                emit(layout, step, Instruction::Fetch(scan))
            }
            Rule::Mix | Rule::Layer | Rule::LayerTable => {
                let layer = self.witness.rule != Rule::Mix;
                // One seed per projected pixel. With zero recurrence
                // steps the seed itself is the entire immutable field.
                let table = (self.witness.rule == Rule::LayerTable).then(|| donder_machine::Scan {
                    span: donder_machine::Span::Pixels { lo: 0, hi: 0 },
                    width: 3,
                    offset: layout.checker.table_words(),
                });
                if let Some(scan) = table {
                    emit(layout, step, Instruction::Stage(scan))?;
                }
                let mut inputs = self.inputs.iter();
                if layer {
                    inputs
                        .next()
                        .expect("layer guard")
                        .place(layout, bindings, step, invocation)?;
                    emit(layout, step, Instruction::Branch)?;
                }
                let black = Instruction::Load(Scalar::Color(Color::BLACK));
                if !layer && inputs.len() == 1 {
                    return self.inputs[0].place(layout, bindings, step, invocation);
                }
                emit(layout, step, black)?;
                for input in inputs {
                    input.place(layout, bindings, step, invocation)?;
                    emit(
                        layout,
                        step,
                        Instruction::Apply(Kernel::new(
                            Primitive::Lighten,
                            &[Kind::Color, Kind::Color],
                        )?),
                    )?;
                }
                if layer {
                    emit(layout, step, Instruction::Otherwise)?;
                    emit(layout, step, black)?;
                    emit(layout, step, Instruction::Join)?;
                }
                if let Some(scan) = table {
                    emit(layout, step, Instruction::Seed)?;
                    emit(layout, step, Instruction::Local(Kind::Color, 1))?;
                    emit(layout, step, Instruction::Yield)?;
                    layout.tables.insert((self.key.clone(), None), scan);
                }
                Ok(())
            }
        }
    }
}

pub(super) struct Selection {
    pub plan: Rc<Plan>,
    pub layout: Layout,
    #[cfg(any(test, feature = "tooling"))]
    pub examined: usize,
    #[cfg(any(test, feature = "tooling"))]
    pub rejected: usize,
    #[cfg(any(test, feature = "tooling"))]
    pub pruned: usize,
}

pub(super) fn extract(
    sat: &Saturated,
    target: Target,
    defs: &donder_ir::Definitions,
) -> Result<Selection, CompileError> {
    let (choices, pruned) = search::relax(sat, target, defs, 4)?;
    let mut feasible = vec![];
    let mut minimum: Option<Layout> = None;
    let mut row_bytes: Option<u64> = None;
    let classic = matches!(target.profile, crate::Profile::ClassicEsp32);
    let available = if classic {
        target.region.min(donder_machine::CLASSIC_REGION)
    } else {
        target.region
    };
    let mut words = bound::MinimumWords::default();
    for plan in &choices {
        if words.overflows_image(plan) {
            continue;
        }
        let (layout, _, _) = match plan.visit(defs, &sat.projection, |_, _, _, _| {}) {
            Ok(ok) => ok,
            Err(Error::RowExtent(row)) => {
                let bytes = u64::from(row.hi.abs_diff(row.lo))
                    * donder_machine::words(row.kind) as u64
                    * size_of::<u32>() as u64;
                row_bytes = Some(row_bytes.map_or(bytes, |n| n.min(bytes)));
                continue;
            }
            Err(Error::Extent) => continue,
            Err(e) => return Err(e.into()),
        };
        if classic
            && let Err(e) = layout.check_classic()
            && !matches!(e, donder_machine::DeviceLimit::Memory { .. })
        {
            return Err(CompileError::Device(e));
        }
        let size = |l: Layout| (l.required(), l.image_bytes());
        if minimum.is_none_or(|best| size(layout) < size(best)) {
            minimum = Some(layout);
        }
        if layout.required() <= available {
            feasible.push((plan, layout));
        }
    }
    #[cfg(any(test, feature = "tooling"))]
    let rejected = choices.len() - feasible.len();
    let (plan, layout) = feasible
        .into_iter()
        .min_by_key(|(p, l)| (p.work, l.required(), l.image_bytes(), *p))
        .ok_or_else(|| {
            let root = sat.origins[&sat.root];
            let rejection = if let Some(layout) = minimum {
                CompileError::Capacity {
                    required: layout.required(),
                    image: layout.image_bytes(),
                    workspace: layout.workspace_bytes(),
                    parts: layout.parts(),
                    available,
                }
            } else if let Some(row_bytes) = row_bytes {
                CompileError::RowCapacity {
                    root,
                    row_bytes,
                    available,
                }
            } else {
                CompileError::Machine(Error::Extent)
            };
            if pruned != 0 {
                CompileError::SearchExhausted {
                    root,
                    examined: choices.len(),
                    available,
                    rejection: Box::new(rejection),
                }
            } else {
                rejection
            }
        })?;
    Ok(Selection {
        plan: plan.clone(),
        layout,
        #[cfg(any(test, feature = "tooling"))]
        examined: choices.len(),
        #[cfg(any(test, feature = "tooling"))]
        rejected,
        #[cfg(any(test, feature = "tooling"))]
        pruned,
    })
}
