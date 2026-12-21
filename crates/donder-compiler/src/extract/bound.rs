//! A small derivation DAG can demand more inline code than the machine
//! can address. Each selected scalar literal and primitive kernel requires
//! at least one instruction word. Count just these mandatory dispatches.
//! Only the normal layout traversal determines the actual encoded size.
use super::{Plan, Rule};
use std::collections::HashMap;

// Plans stay alive in the candidate list. Pointers memoize the calculation
// only. A repeated inline edge pays the same lower bound again.
#[derive(Default)]
pub(super) struct MinimumWords(HashMap<*const Plan, u32>);

impl MinimumWords {
    pub(super) fn overflows_image(&mut self, root: &Plan) -> bool {
        self.count(root)
            .checked_mul(size_of::<u32>() as u32)
            .is_none()
    }

    fn count(&mut self, root: &Plan) -> u32 {
        // Each entry owns its ordered set of shared blocks. Count just
        // one copy even if placement repeats a block for several voices.
        let mut words = 0u32;
        for entry in &root.inputs {
            for block in entry.stages.iter().chain([entry]) {
                words = words.saturating_add(self.inline(block));
            }
        }
        words
    }

    fn inline(&mut self, plan: &Plan) -> u32 {
        let id = std::ptr::from_ref(plan);
        if let Some(&words) = self.0.get(&id) {
            return words;
        }
        // The first operand of a read or call refers to a separate block.
        // All other selected input edges place their bodies at least once.
        // In particular, Reuse and Fused already have only one input edge.
        let inputs = match plan.witness.rule {
            Rule::ArrayRead | Rule::Prefix | Rule::ReadLayer | Rule::Invoke => &plan.inputs[1..],
            _ => &plan.inputs[..],
        };
        let mut words = u32::from(matches!(
            plan.witness.rule,
            Rule::Immediate | Rule::Primitive | Rule::Reuse | Rule::Fused
        ));
        for child in inputs {
            words = words.saturating_add(self.inline(child));
        }
        self.0.insert(id, words);
        words
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompileError, Compiler, Target, support::finish};
    use donder_ir::{Builder, Observation, Op, Pixel};
    use donder_values::{Number, Primitive};

    fn builder() -> Builder {
        Builder::new(vec![Pixel {
            fixture: 0,
            local: 0,
            strand: 0,
            along: 0,
            position: [Number::ZERO; 3],
        }])
        .unwrap()
    }

    #[test]
    fn a_shared_dag_can_require_more_than_four_gibibytes_of_inline_code() {
        let mut b = builder();
        let t = b.add(Op::Observe(Observation::Time), []).unwrap();
        let mut x = t;
        for _ in 0..30 {
            x = b.add(Op::Prim(Primitive::Add), [x, x]).unwrap();
        }
        // (2^30 - 1) additions plus RGB alone require 2^30 words.
        let rgb = b.add(Op::Prim(Primitive::Rgb), [x, t, t]).unwrap();
        let program = finish(b, rgb);
        let mut compiler = Compiler::default();
        assert!(matches!(
            compiler.run(&program, Target::DESKTOP, &Rule::DIRECT, false),
            Err(CompileError::Machine(donder_machine::Error::Extent))
        ));
        assert_eq!(compiler.evidence().emissions, 0);
    }

    #[test]
    fn inline_edges_repeat_but_a_shared_scan_appears_once() {
        use crate::{extract::search::relax, graph::saturate};
        use donder_ir::{Domain, Literal, Type};
        use donder_machine::Instruction;
        use donder_values::{Kind, Scalar};
        let mut b = builder();
        let [lo, hi] = [0, 3].map(|n| {
            b.add(Op::Literal(Literal::Scalar(Scalar::Int(n))), [])
                .unwrap()
        });
        let x = b.binder(Type::Scalar(Kind::Float)).unwrap();
        let i = b.binder(Type::Scalar(Kind::Int)).unwrap();
        let prev = b.add(Op::Var(x), []).unwrap();
        let step = b.add(Op::Prim(Primitive::Add), [prev, prev]).unwrap();
        let seed = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::ZERO))),
                [],
            )
            .unwrap();
        let scan = b
            .add(Op::Scan(Domain::Range, x, i), [lo, hi, seed, step])
            .unwrap();
        let index = b.add(Op::Observe(Observation::Index), []).unwrap();
        let read = b.add(Op::At, [scan, index, seed]).unwrap();
        let channel = b.add(Op::Prim(Primitive::Sin), [read]).unwrap();
        let rgb = b.add(Op::Prim(Primitive::Rgb), [channel; 3]).unwrap();
        let program = finish(b, rgb);
        let defs = program.definitions();
        let mut rules = Rule::DIRECT.to_vec();
        rules.extend([Rule::Reuse, Rule::Fused]);
        let g = saturate(&program, &rules, false);
        let (plans, _) = relax(&g, Target::DESKTOP, defs, 4).unwrap();
        let mut words = MinimumWords::default();
        let mut counts = std::collections::BTreeSet::new();
        for plan in &plans {
            let mut actual = 0;
            plan.visit(defs, &g.projection, |_, op, _, _| {
                if matches!(
                    op,
                    Some(Instruction::Load(_) | Instruction::Apply(_) | Instruction::Repeat(_))
                ) {
                    actual += 1;
                }
            })
            .unwrap();
            assert_eq!(words.count(plan), actual);
            counts.insert(actual);
        }
        // Seed, step and RGB, plus one or three sine operations.
        assert_eq!(counts, [4, 6].into());
    }
}
