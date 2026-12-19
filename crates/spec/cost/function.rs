//! Work, memory and admissibility of one scheduled term.
use crate::work::{Strip, Work};
use donder_language::ir::{Graph, Node, Op};
use donder_runtime_types::bytecode::STRIP;

/// Target policy. Keep all traffic and arithmetic separate until a complete
/// derivation is available. See docs/cost_semantics.md for units and ties.
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Loss(u64, u64);

impl Work {
    pub(crate) fn loss(self) -> Loss {
        let sum = |events: &[u64]| events.iter().copied().fold(0, u64::saturating_add);
        Loss(
            sum(&[
                self.dispatches,
                self.scalar_ops,
                self.lane_ops,
                self.runs,
                self.filter_lanes,
                self.iterations,
                self.combines,
                self.search_probes,
                self.transcendentals.saturating_mul(16),
                self.resource_queries,
                self.gradient_samples,
                self.signal_reads,
                self.geometry,
                self.output,
                self.composed,
            ]),
            sum(&[
                self.scalar_reads,
                self.scalar_writes,
                self.row_reads,
                self.row_writes,
                self.input_reads,
            ]),
        )
    }
}

impl Loss {
    pub(crate) fn primary(self) -> u64 {
        self.0
    }
}

pub(crate) const REFERENCE: [Strip; 4] = [Strip {
    lanes: STRIP,
    first: None,
    count: None,
    new_target: false,
    geometry: 0,
    composed: 0,
}; 4];

impl crate::work::LoopCost {
    /// A placement keeps the range proof and the depth of the accepting
    /// path. A joined boolean by itself would lose short-circuit structure.
    pub(crate) fn of(
        graph: &Graph,
        data: &donder_language::ir::Loop,
        end: Option<i32>,
        mut filter: Option<Node>,
    ) -> Self {
        use donder_runtime_types::{Value, bytecode::MAX_ITERATIONS};
        let start = graph.interval(data.start);
        let limit = end.map_or(f64::from(data.max_span), |e| {
            (f64::from(e) - start.min).min(f64::from(data.max_span))
        });
        let mut tests = 0;
        while let Some(node) = filter {
            if graph.constant_value(node).is_some() || tests >= 32 {
                break;
            }
            tests += 1;
            let Op::Select(_, yes, no) = *graph.op(node) else {
                break;
            };
            filter = match (graph.constant_value(yes), graph.constant_value(no)) {
                (Some(Value::Bool(false)), _) => Some(no),
                (_, Some(Value::Bool(false))) => Some(yes),
                _ => None,
            };
        }
        Self {
            extent: (limit as u16).min(MAX_ITERATIONS as u16),
            tests,
        }
    }
}

/// The synthesized attributes of one scheduled IR root. No VM code or
/// assigned locations are retained by alternatives.
pub(crate) struct Cost {
    pub(crate) demand: crate::ir::fold::ResultOf<crate::work::Measure>,
    pub(crate) lifetimes: super::lifetimes::Lifetimes,
    pub(crate) scratch: [donder_runtime_types::bytecode::Scratch; 2],
    words: u16,
}
impl Cost {
    pub(crate) fn infer(
        g: &Graph,
        root: Node,
        facts: &crate::ir::facts::Facts,
    ) -> Result<Self, super::LowerError> {
        use super::LowerError;
        use crate::ir::fold::Algebra;
        use donder_runtime_types::bytecode::{MAX_DEPTH, MAX_ROW_BYTES};
        tables(donder_language::script::Body { graph: g, root })?;
        let mut demand = crate::ir::fold::fold::<crate::work::Measure>(g, root, facts)?;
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
        crate::work::Measure::project([&mut demand.query, &mut demand.target, &mut demand.body]);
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
        strips: impl IntoIterator<Item = crate::work::Strip>,
    ) -> crate::work::Work {
        let d = &self.demand;
        crate::work::Sections::new(&d.query, &d.target, &d.body, &d.repetitions).estimate(strips)
    }
    pub(crate) fn storage(&self) -> crate::work::Storage {
        crate::work::Storage {
            arena_words: self.scratch[0].arena_words(self.scratch[1]),
            depth: self.demand.depth,
            scans: self.demand.scans,
        }
    }
    pub(crate) fn footprint(&self) -> usize {
        self.storage().arena_words * 4
            + usize::from(self.words) * size_of::<donder_runtime_types::InstructionWord>()
    }
    pub(crate) fn bytes(&self) -> usize {
        crate::PreparedShow::program_bytes(usize::from(self.words), self.demand.resources.len())
    }
    pub(crate) fn program(&self, inputs: usize) -> donder_runtime::ProgramDemand<'_> {
        let d = &self.demand;
        donder_runtime::ProgramDemand {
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
        }
    }
    /// Compare the virtual-name derivation with the independently decoded,
    /// physically aliased program. Supply identical range proofs to both.
    #[cfg(test)]
    pub(crate) fn check(&self, program: &donder_runtime_types::bytecode::BytecodeProgram) {
        use crate::work::{Schedule, Sections, Storage};
        assert_eq!(self.storage(), Storage::of(program));
        assert_eq!(
            self.bytes(),
            crate::PreparedShow::program_bytes(program.code.len(), program.resources.len())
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

pub(crate) fn tables(body: donder_language::script::Body<'_>) -> Result<(), super::LowerError> {
    use donder_language::ir::{Op, Reducer};
    use donder_runtime_types::bytecode::STRIP;
    let g = body.graph;
    for node in donder_language::ir::reachable(g, body.root) {
        let Op::Reduce(id) = *g.op(node) else {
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
