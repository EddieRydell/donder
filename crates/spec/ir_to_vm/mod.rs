//! The sole concrete interpretation. Replay the selected execution choices,
//! assign names to their addresses and encode the three sections.
use crate::ir::fold::Algebra;
use crate::{
    ir::{Choice, facts::Facts, fold},
    work::{function::Cost, lifetimes},
};
use donder_language::ir::{Graph, Node};
use donder_runtime_types::{
    InstructionWord,
    bytecode::{Bank, BytecodeProgram, Instruction, Slot},
};

pub(crate) fn encode(graph: &Graph, root: Node, facts: &Facts, cost: &Cost) -> BytecodeProgram {
    let Ok(mut image) = fold::fold::<Vec<Instruction>>(graph, root, facts) else {
        unreachable!("admitted realization failed")
    };
    let mut files: [Vec<u16>; 4] = [
        image.counts[0].words,
        image.counts[0].flags,
        image.counts[1].words,
        image.counts[1].flags,
    ]
    .map(|n| vec![0; n.into()]);
    let Ok([scalars, rows]) = cost.lifetimes.assign(|f, i, offset| files[f][i] = offset) else {
        unreachable!("admitted lifetimes must fit")
    };
    assert_eq!(cost.scratch, [scalars, rows]);
    let rename = |b, slot: &mut Slot| {
        if let Some((f, i)) = lifetimes::address(b, *slot) {
            *slot = if f < 2 {
                Slot::scalar(files[f][i])
            } else {
                Slot::row(files[f][i])
            }
        }
    };
    rename(Bank::Color, &mut image.result);
    let mut code = Vec::with_capacity(
        cost.demand.query.words() + cost.demand.target.words() + cost.demand.body.words(),
    );
    let mut append = |block: Vec<Instruction>| {
        for mut op in block {
            op.visit_slots(&mut |b, s, _| rename(b, s));
            InstructionWord::encode(&op, &mut code);
        }
        code.len() as u16
    };
    append(image.head);
    let query_end = append(image.query);
    let target_end = append(image.target);
    append(image.body);
    let q = cost.demand.query.words();
    let t = q + cost.demand.target.words();
    assert_eq!(
        [query_end as usize, target_end as usize, code.len()],
        [q, t, t + cost.demand.body.words()]
    );
    assert_eq!(
        (image.depth, image.scans),
        (cost.demand.depth, cost.demand.scans)
    );
    let program = BytecodeProgram {
        params: graph.params().iter().map(|p| p.ty.clone()).collect(),
        code: code.into(),
        query_end,
        target_end,
        result: image.result,
        scalars,
        rows,
        depth: image.depth,
        resources: image.resources.into(),
        enums: image.enums.into(),
        scans: image.scans,
    };
    #[cfg(test)]
    cost.check(&program);
    program
}

impl Choice {
    pub(crate) fn program(&self) -> &donder_runtime_types::Shared<donder_runtime_types::Program> {
        self.encoded
            .get_or_init(|| donder_runtime_types::Shared::new(self.encode()))
    }
    pub(crate) fn encode(&self) -> donder_runtime_types::Program {
        donder_runtime_types::Program {
            inputs: self.graph.inputs() as usize,
            bytecode: encode(&self.graph, self.root, &self.facts, self.cost()),
        }
    }
}

impl Algebra for Vec<Instruction> {
    type Bounds = ();
    fn bind(_: &mut (), _: &Graph, _: &donder_language::ir::Loop, _: Option<i32>, _: Option<Node>) {
    }
    fn append(&mut self, other: &mut Self) {
        Vec::append(self, other)
    }
    fn words(&self) -> usize {
        self.iter().map(Instruction::width).sum()
    }
}
