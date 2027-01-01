//! Work, memory and admissibility of one scheduled term.
use crate::vm::Registers;
use crate::vm::VReg;
use crate::vm::cost::Strip;

use donder_language::vm::STRIP;

pub(crate) const REFERENCE: [Strip; 4] = [Strip {
    lanes: STRIP,
    first: None,
    count: None,
    new_target: false,
    extent: None,
    geometry: 0,
    composed: 0,
}; 4];

impl crate::vm::cost::LoopCost {
    /// A placement keeps the range proof and the depth of the accepting
    /// path. A joined boolean by itself would lose short-circuit structure.
    pub(crate) fn of(
        graph: &Registers,
        data: &crate::vm::Loop,
        end: Option<i32>,
        filter: Option<VReg>,
    ) -> Self {
        let start = graph.interval(data.start);
        let limit = end.map_or(f64::from(data.max_span), |e| {
            (f64::from(e) - start.min).min(f64::from(data.max_span))
        });
        Self {
            extent: limit as u32,
            tests: filter.map_or(0, |n| graph.guard_depth(n)),
            counted: graph.indicator_count(data.end),
            strip_guard: data.filter.is_some_and(|n| graph.group_guard(n)),
        }
    }
}

/// The synthesized attributes of one scheduled IR root. No VM code or
/// assigned locations are retained by alternatives.
pub(crate) struct Cost {
    pub(crate) demand: crate::vm::fold::ResultOf<crate::vm::cost::Measure>,
    pub(crate) lifetimes: super::lifetimes::Lifetimes,
    pub(crate) scratch: [donder_language::vm::Scratch; 2],
    words: u16,
}
impl Cost {
    pub(crate) fn infer(
        g: &Registers,
        root: VReg,
        facts: &crate::vm::facts::Facts,
    ) -> Result<Self, super::LowerError> {
        use super::LowerError;
        use crate::vm::fold::Algebra;
        use donder_language::vm::{MAX_DEPTH, MAX_ROW_BYTES};
        tables(g)?;
        let mut demand = crate::vm::fold::fold::<crate::vm::cost::Measure>(g, root, facts)?;
        demand.head.append(&mut demand.query);
        std::mem::swap(&mut demand.head, &mut demand.query);
        let words =
            u16::try_from(demand.query.words() + demand.target.words() + demand.body.words())
                .map_err(|_| LowerError::Code)?;
        let lifetimes = super::lifetimes::Lifetimes::of(
            [&mut demand.query, &mut demand.target, &mut demand.body],
            demand.counts,
            demand.result,
        );
        let scratch = lifetimes.extent()?;
        crate::vm::cost::Measure::project([
            &mut demand.query,
            &mut demand.target,
            &mut demand.body,
        ]);
        if scratch[1].row_bytes() > MAX_ROW_BYTES {
            return Err(LowerError::Rows(scratch[1].row_bytes()));
        }
        if demand.depth > MAX_DEPTH {
            return Err(LowerError::Depth(demand.depth));
        }
        Ok(Self {
            demand,
            lifetimes,
            scratch,
            words,
        })
    }
    pub(crate) fn estimate(
        &self,
        strips: impl IntoIterator<Item = crate::vm::cost::Strip>,
    ) -> crate::vm::cost::Work {
        let d = &self.demand;
        crate::vm::cost::Sections::new(&d.query, &d.target, &d.body, &d.repetitions)
            .estimate(strips)
    }
    pub(crate) fn storage(&self) -> crate::vm::cost::Storage {
        crate::vm::cost::Storage {
            arena_words: self.scratch[0].arena_words(self.scratch[1]),
            depth: self.demand.depth,
            scans: self.demand.scans,
        }
    }
    pub(crate) fn bytes(&self) -> usize {
        donder_runtime::PreparedShow::program_bytes(
            usize::from(self.words),
            self.demand.resources.len(),
        )
    }
    pub(crate) fn program(&self, inputs: usize) -> donder_runtime::builder::ProgramDemand<'_> {
        let d = &self.demand;
        donder_runtime::builder::ProgramDemand {
            words: self.words.into(),
            scratch: self.scratch,
            scans: d.scans,
            depth: d.depth,
            inputs,
            resources: &d.resources,
            enums: &d.enums,
            spatial: d.query.spatial || d.target.spatial || d.body.spatial,
            structure: d.query.structure || d.target.structure || d.body.structure,
            stencil: d.body.stencil,
            curve_integrals: d.query.curve_integrals
                || d.target.curve_integrals
                || d.body.curve_integrals,
        }
    }
    /// Compare the virtual-name derivation with the independently decoded,
    /// physically aliased program. Supply identical range proofs to both.
    #[cfg(test)]
    pub(crate) fn check(&self, program: &donder_language::vm::BytecodeProgram) {
        use crate::vm::cost::{Schedule, Sections, Storage};
        assert_eq!(self.storage(), Storage::of(program));
        assert_eq!(
            self.bytes(),
            donder_runtime::PreparedShow::program_bytes(
                program.code.len(),
                program.resources.len()
            )
        );
        let [q, t, b] = Schedule::from(program).measures();
        let decoded = Sections::new(&q, &t, &b, &self.demand.repetitions);
        let tail = Strip {
            lanes: 73,
            first: Some(0),
            count: Some(73),
            new_target: true,
            ..Strip::default()
        };
        assert_eq!(self.estimate(REFERENCE), decoded.estimate(REFERENCE));
        assert_eq!(self.estimate([tail]), decoded.estimate([tail]));
    }
}

pub(crate) fn tables(g: &crate::vm::Registers) -> Result<(), super::LowerError> {
    use donder_language::ir::Reducer;
    use donder_language::vm::STRIP;
    for node in g.nodes() {
        let Some(id) = g.fold(node) else {
            continue;
        };
        let data = g.loop_(id);
        let limit = match data.reducer {
            Reducer::Table => STRIP,
            Reducer::RunningSum => STRIP - 1,
            _ => continue,
        };
        if data.max_span > limit as u32 {
            return Err(super::LowerError::Table(limit as u32));
        }
    }
    Ok(())
}
