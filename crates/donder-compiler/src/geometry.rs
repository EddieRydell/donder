#[cfg(test)]
mod tests;

use donder_ir::{Definitions, Observation, Scope, TargetId};
use donder_machine::{Encoder, Error, Instruction};
use donder_values::{Kind, Number, Scalar};
use std::collections::BTreeMap;

pub(super) type TargetScope = Option<(TargetId, Scope)>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Column {
    Active(TargetId),
    Membership(TargetId),
    FixtureId,
    Ordered(TargetId),
    Base,
    Length,
    Physical,
    Ordinal,
    Read(Observation, TargetScope),
}

#[derive(Default)]
pub(super) struct Columns(Vec<(Column, Kind)>);

// Reduce over one execution scope. A whole target appends the strands
// of its members in declaration order, including repeated fixture slices.
struct Bounds {
    min: [f32; 3],
    max: [f32; 3],
    members: usize,
    strands: BTreeMap<(usize, u32, u32), usize>,
    longest: usize,
}
impl Bounds {
    fn new(
        pixels: &[donder_ir::Pixel],
        members: usize,
        groups: impl Iterator<Item = (usize, impl AsRef<[usize]>)>,
    ) -> Self {
        let mut lengths = BTreeMap::new();
        let mut min = [f32::INFINITY; 3];
        let mut max = [f32::NEG_INFINITY; 3];
        let mut longest = 0;
        for (j, group) in groups {
            for &i in group.as_ref() {
                let p = pixels[i];
                let length = lengths.entry((j, p.fixture, p.strand)).or_insert(0);
                *length += 1;
                longest = longest.max(*length);
                for (axis, n) in p.position.into_iter().enumerate() {
                    let value = n.get().unwrap();
                    min[axis] = min[axis].min(value);
                    max[axis] = max[axis].max(value);
                }
            }
        }
        for (i, length) in lengths.values_mut().enumerate() {
            *length = i
        }
        Self {
            min,
            max,
            members,
            strands: lengths,
            longest,
        }
    }
}

// An aggregate is a literal only when each nonempty invocation scope
// observes exactly the same scalar, including the sign of zero. Build
// facts from the full target, even for a projected subset of the output.
const AGGREGATES: [Observation; 10] = [
    Observation::Count,
    Observation::Members,
    Observation::Strands,
    Observation::StrandLength,
    Observation::MinX,
    Observation::MinY,
    Observation::MinZ,
    Observation::MaxX,
    Observation::MaxY,
    Observation::MaxZ,
];

impl Bounds {
    fn aggregate(&self, observation: Observation, pixels: usize) -> Option<Scalar> {
        use Observation::*;
        Some(match observation {
            Count => Scalar::Int(pixels as i32),
            Members => Scalar::Int(self.members as i32),
            Strands => Scalar::Int(self.strands.len() as i32),
            StrandLength => Scalar::Int(self.longest as i32),
            MinX => Scalar::Float(Number::new(self.min[0])),
            MinY => Scalar::Float(Number::new(self.min[1])),
            MinZ => Scalar::Float(Number::new(self.min[2])),
            MaxX => Scalar::Float(Number::new(self.max[0])),
            MaxY => Scalar::Float(Number::new(self.max[1])),
            MaxZ => Scalar::Float(Number::new(self.max[2])),
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(super) struct Facts(BTreeMap<(TargetId, Scope), BTreeMap<Observation, Scalar>>);
impl Facts {
    pub(super) fn candidate(observation: Observation) -> bool {
        AGGREGATES.contains(&observation)
    }

    pub(super) fn analyze(&mut self, defs: &Definitions, id: TargetId, scope: Scope) {
        self.0.entry((id, scope)).or_insert_with(|| {
            let groups = defs.target(id).expect("admitted target");
            let pixels = defs.pixels();
            let mut facts = BTreeMap::new();
            let mut first = true;
            let mut record = |bounds: Bounds, count: usize| {
                if count == 0 {
                    return;
                }
                if first {
                    for observation in AGGREGATES {
                        facts.insert(observation, bounds.aggregate(observation, count).unwrap());
                    }
                    first = false;
                } else {
                    facts.retain(|&o, value| bounds.aggregate(o, count) == Some(*value));
                }
            };
            match scope {
                Scope::WholeTarget => record(
                    Bounds::new(pixels, groups.len(), groups.iter().enumerate()),
                    groups.iter().map(Vec::len).sum(),
                ),
                Scope::PerFixture => {
                    for (index, group) in groups.iter().enumerate() {
                        record(
                            Bounds::new(pixels, groups.len(), std::iter::once((index, group))),
                            group.len(),
                        );
                    }
                }
            }
            facts
        });
    }
    pub(super) fn constant(&self, scope: TargetScope, o: Observation) -> Option<Scalar> {
        self.0.get(&scope?)?.get(&o).copied()
    }
}

impl Columns {
    pub(super) fn mapping(&mut self) -> Result<u32, Error> {
        let Instruction::Column(_, id) = self.assign(Column::Base, Kind::Int)? else {
            unreachable!()
        };
        self.assign(Column::Length, Kind::Int)?;
        self.assign(Column::Physical, Kind::Int)?;
        self.assign(Column::Ordinal, Kind::Int)?;
        Ok(id)
    }
    pub(super) fn assign(&mut self, column: Column, kind: Kind) -> Result<Instruction, Error> {
        Ok(Instruction::Column(kind, self.index(column, kind)?))
    }

    pub(super) fn index(&mut self, column: Column, kind: Kind) -> Result<u32, Error> {
        let key = (column, kind);
        let index = self.0.iter().position(|c| *c == key).unwrap_or_else(|| {
            self.0.push(key);
            self.0.len() - 1
        });
        u32::try_from(index).map_err(|_| Error::Extent)
    }

    // Project only selected resources, in first-use order. One pass over
    // ordered members per column, even for interleaved fixture layouts.
    pub(super) fn encode(
        self,
        defs: &Definitions,
        projection: &crate::projection::Projection,
        encoder: &mut Encoder,
    ) -> Result<(), Error> {
        let pixels = defs.pixels();
        let mut fixtures = BTreeMap::new();
        for (i, p) in pixels.iter().enumerate() {
            fixtures.entry(p.fixture).or_insert_with(Vec::new).push(i);
        }
        for (column, kind) in self.0 {
            let zero = match kind {
                Kind::Int => Scalar::Int(0),
                Kind::Float => Scalar::Float(Number::ZERO),
                Kind::Bool => Scalar::Bool(false),
                Kind::Color => return Err(Error::DataFlow),
            };
            let mut data = vec![zero; pixels.len()];
            if column == Column::FixtureId {
                encoder.column(
                    kind,
                    projection
                        .logical
                        .iter()
                        .map(|&i| Scalar::Int(pixels[i].fixture as i32)),
                )?;
                continue;
            }
            if let Column::Ordered(id) = column {
                for (out, &pixel) in data.iter_mut().zip(
                    defs.target(id)
                        .expect("ordered target")
                        .iter()
                        .flatten()
                        .filter(|&&i| projection.address(i).is_some()),
                ) {
                    *out = Scalar::Int(projection.address(pixel).unwrap() as i32);
                }
                encoder.column(kind, data.into_iter().take(projection.logical.len()))?;
                continue;
            }
            if matches!(
                column,
                Column::Base | Column::Length | Column::Physical | Column::Ordinal
            ) {
                let mut base = 0;
                let mut ordinal = 0;
                for group in fixtures.values() {
                    let fixture = group
                        .iter()
                        .filter_map(|&i| projection.address(i))
                        .collect::<Vec<_>>();
                    if fixture.is_empty() {
                        continue;
                    }
                    for (local, &dense) in fixture.iter().enumerate() {
                        let pixel = dense as usize;
                        match column {
                            Column::Ordinal => data[pixel] = Scalar::Int(ordinal),
                            Column::Base => data[pixel] = Scalar::Int(base as i32),
                            Column::Length => data[pixel] = Scalar::Int(fixture.len() as i32),
                            Column::Physical => data[base + local] = Scalar::Int(pixel as i32),
                            _ => unreachable!(),
                        }
                    }
                    base += fixture.len();
                    ordinal += 1;
                }
                encoder.column(kind, data.into_iter().take(projection.logical.len()))?;
                continue;
            }
            let mut write =
                |pixel: usize, index: usize, count: usize, member: usize, bounds: &Bounds| {
                    let p = pixels[pixel];
                    use Observation::*;
                    data[pixel] = match column {
                        Column::Base
                        | Column::Length
                        | Column::Physical
                        | Column::Ordinal
                        | Column::FixtureId
                        | Column::Ordered(_) => {
                            unreachable!()
                        }
                        Column::Membership(_) => Scalar::Int(1),
                        Column::Active(_) => Scalar::Bool(true),
                        Column::Read(o, _) => match o {
                            Index => Scalar::Int(index as i32),
                            Member => Scalar::Int(member as i32),
                            Fraction => Scalar::Float(Number::new(
                                index as f32 / count.saturating_sub(1).max(1) as f32,
                            )),
                            Strand => {
                                Scalar::Int(bounds.strands[&(member, p.fixture, p.strand)] as i32)
                            }
                            Along => Scalar::Int(p.along as i32),
                            X => Scalar::Float(p.position[0]),
                            Y => Scalar::Float(p.position[1]),
                            Z => Scalar::Float(p.position[2]),
                            _ => bounds.aggregate(o, count).expect("spatial witness"),
                        },
                    };
                };
            let target = match column {
                Column::Base
                | Column::Length
                | Column::Physical
                | Column::Ordinal
                | Column::FixtureId
                | Column::Ordered(_) => {
                    unreachable!()
                }
                Column::Active(id) | Column::Membership(id) => Some((id, Scope::WholeTarget)),
                Column::Read(_, target) => target,
            };
            if matches!(column, Column::Read(..)) {
                for fixture in fixtures.values() {
                    let bounds = Bounds::new(pixels, 1, std::iter::once((0, fixture)));
                    for (i, &pixel) in fixture.iter().enumerate() {
                        write(pixel, i, fixture.len(), 0, &bounds);
                    }
                }
            }
            if let Some((id, scope)) = target {
                let groups = defs.target(id).expect("admitted target");
                let total = groups.iter().map(Vec::len).sum();
                let mut base = 0;
                let whole = (scope == Scope::WholeTarget)
                    .then(|| Bounds::new(pixels, groups.len(), groups.iter().enumerate()));
                for (member, group) in groups.iter().enumerate() {
                    let own;
                    let bounds = if let Some(ref bounds) = whole {
                        bounds
                    } else {
                        own = Bounds::new(pixels, groups.len(), std::iter::once((member, group)));
                        &own
                    };
                    for (local, &pixel) in group.iter().enumerate() {
                        match scope {
                            Scope::WholeTarget => write(pixel, base + local, total, member, bounds),
                            Scope::PerFixture => write(pixel, local, group.len(), member, bounds),
                        }
                    }
                    base += group.len();
                }
            }
            encoder.column(kind, projection.logical.iter().map(|&i| data[i]))?;
        }
        Ok(())
    }
}
