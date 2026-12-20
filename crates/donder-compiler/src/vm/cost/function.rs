//! Work, memory and admissibility of one scheduled term.
use crate::semantics::Graph;
use crate::vm::cost::Strip;
use donder_language::ir::{Node, Op};
use donder_language::vm::STRIP;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Loss(u128, u64);
impl Cost {
    pub(crate) fn rank(&self, target: &super::Target) -> Option<Loss> {
        let w = self.estimate(REFERENCE);
        let cost = super::Estimate {
            events: w.integrate(1),
            image: self.bytes(),
            workspace: self.storage().arena_words * 4,
        };
        let traffic = [
            w.scalar_reads,
            w.scalar_writes,
            w.row_reads,
            w.row_writes,
            w.input_reads,
        ]
        .into_iter()
        .fold(0u64, u64::saturating_add);
        target.loss(&cost).map(|score| Loss(score, traffic))
    }
}

pub(crate) const REFERENCE: [Strip; 4] = [Strip {
    lanes: STRIP,
    first: None,
    count: None,
    new_target: false,
    extent: None,
    geometry: 0,
    composed: 0,
}; 4];

/// The number of true predicates before a given index. A prefix of
/// indicators, whether authored or inferred, has the same selectivity
/// as a guard on the original range.
fn is_indicator_count(g: &Graph, end: Node) -> bool {
    use donder_language::ir::{Binary, Reducer, Unary};
    use donder_language::values::Value;
    if let Op::Unary(Unary::FloatToInt, total) = *g.op(end)
        && let Op::Binary(Binary::Entry, table, _) = *g.op(total)
        && let Op::Reduce(id) = *g.op(table)
        && g.loop_(id).reducer == Reducer::RunningSum
        && let Op::Select(_, a, b) = *g.op(g.loop_(id).body)
        && let (Some(Value::Float(x)), Some(Value::Float(y))) =
            (g.constant_value(a), g.constant_value(b))
    {
        return matches!((*x, *y), (1., 0.) | (0., 1.));
    }
    false
}

impl crate::vm::cost::LoopCost {
    /// A placement keeps the range proof and the depth of the accepting
    /// path. A joined boolean by itself would lose short-circuit structure.
    pub(crate) fn of(
        graph: &Graph,
        data: &donder_language::ir::Loop,
        end: Option<i32>,
        mut filter: Option<Node>,
    ) -> Self {
        use donder_language::values::Value;
        let start = graph.annotation(data.start);
        let limit = end.map_or(f64::from(data.max_span), |e| {
            (f64::from(e) - start.min).min(f64::from(data.max_span))
        });
        use donder_language::ir::Domain;
        let counted = is_indicator_count(graph, data.end);
        let strip_guard = data.filter.is_some_and(|n| {
            matches!(*graph.op(n),
            Op::Select(c, ..) if graph.domain(c).contains(Domain::GROUP))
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
            extent: limit as u32,
            tests,
            counted,
            strip_guard,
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
        g: &Graph,
        root: Node,
        facts: &crate::vm::facts::Facts,
    ) -> Result<Self, super::LowerError> {
        use super::LowerError;
        use crate::vm::fold::Algebra;
        use donder_language::vm::{MAX_DEPTH, MAX_ROW_BYTES};
        tables(crate::lower::Body { graph: g, root })?;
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
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn footprint(&self) -> usize {
        self.storage().arena_words * 4
            + usize::from(self.words) * size_of::<donder_language::vm::InstructionWord>()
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

pub(crate) fn tables(body: crate::lower::Body<'_>) -> Result<(), super::LowerError> {
    use donder_language::ir::{Op, Reducer};
    use donder_language::vm::STRIP;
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
