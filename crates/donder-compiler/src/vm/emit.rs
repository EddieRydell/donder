//! The sole concrete interpretation. Replay the selected execution choices,
//! assign names to their addresses and encode the three sections.
use crate::vm::Registers;
use crate::vm::VReg;
use crate::vm::fold::Algebra;
use crate::{
    vm::cost::{function::Cost, lifetimes},
    vm::{Choice, facts::Facts, fold},
};
use donder_language::{
    vm::InstructionWord,
    vm::{Bank, BytecodeProgram, Instruction, Slot},
};

#[cfg(test)]
std::thread_local! {static EMISSIONS:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}

pub(crate) fn encode(graph: &Registers, root: VReg, facts: &Facts, cost: &Cost) -> BytecodeProgram {
    #[cfg(test)]
    EMISSIONS.set(EMISSIONS.get() + 1);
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
    let read_radius = signal_read_radius(graph, facts, image.scans);
    let program = BytecodeProgram {
        params: graph.slots.params.iter().map(|p| p.ty.clone()).collect(),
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
        read_radius,
    };
    #[cfg(test)]
    cost.check(&program);
    program
}

/// Conservative maximum offset any signal read reaches from the current pixel:
/// `0` when all reads are `Current`, `1..=STRIP` for bounded `Shifted` / `Tap`
/// reads, or `u16::MAX` when any read is `Local`, `Scan`, or unbounded.
fn signal_read_radius(graph: &Registers, facts: &Facts, scans: u16) -> u16 {
    if scans != 0 {
        return u16::MAX;
    }
    let mut radius = 0u16;
    for &node in &facts.nodes {
        let index = match graph.form(node) {
            crate::vm::Name::Scan => return u16::MAX,
            crate::vm::Name::Read => match graph.pixel(node) {
                donder_language::SignalPixel::Current => continue,
                donder_language::SignalPixel::Local(_) => return u16::MAX,
                donder_language::SignalPixel::Shifted(shift, _) => shift,
            },
            crate::vm::Name::Tap => {
                let Some(loop_id) = graph.loops_of(node).innermost() else {
                    return u16::MAX;
                };
                graph.loop_(loop_id).index
            }
            _ => continue,
        };
        let iv = graph.interval(index);
        if !iv.min.is_finite() || !iv.max.is_finite() {
            return u16::MAX;
        }
        let reach = iv.min.abs().max(iv.max.abs());
        if reach > 4094.0 {
            return u16::MAX;
        }
        radius = radius.max(reach.ceil() as u16);
    }
    radius
}

impl Choice {
    pub(crate) fn program(&self) -> &donder_language::Shared<donder_language::vm::Program> {
        self.encoded
            .get_or_init(|| donder_language::Shared::new(self.encode()))
    }
    pub(crate) fn encode(&self) -> donder_language::vm::Program {
        donder_language::vm::Program::new(
            encode(
                &self.slots.view(),
                self.slots.root,
                self.facts(),
                self.cost(),
            ),
            self.slots.inputs as usize,
        )
        .unwrap_or_else(|_| unreachable!("feasible program boundaries"))
    }
}

impl Algebra for Vec<Instruction> {
    type Bounds = ();
    fn bind(_: &mut (), _: &Registers, _: &crate::vm::Loop, _: Option<i32>, _: Option<VReg>) {}
    fn append(&mut self, other: &mut Self) {
        Vec::append(self, other)
    }
    fn words(&self) -> usize {
        self.iter().map(Instruction::width).sum()
    }
}

#[test]
fn analysis_does_not_emit_and_binding_is_checked() {
    let source = "effect Probe { param gain: float in 0.0..1.0 = 0.5; sample { rgb(gain * time, gain, 0.0) } }";
    let doc = donder_frontend::check_script(source).unwrap();
    let definition = doc.script.definitions().next().unwrap();
    EMISSIONS.set(0);
    let mut db = crate::database::Database::default();
    let options = super::candidates::open(&mut db, definition, false);
    let selected = super::cost::standalone::minimum(&options).unwrap();
    assert_eq!(EMISSIONS.get(), 0);
    let program = selected.encode();
    assert_eq!(EMISSIONS.get(), 1);
    assert!(program.clone().bind(vec![]).is_err());
    assert!(
        program
            .clone()
            .bind(vec![donder_language::values::Value::Bool(true)])
            .is_err()
    );
    assert!(
        program
            .bind(vec![donder_language::values::Value::Float(0.5)])
            .is_ok()
    );
}
