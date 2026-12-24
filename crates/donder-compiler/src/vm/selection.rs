//! Number a selected egglog result for the VM. Assign dense slots in
//! dependency order, repeating only values local to distinct invocations
//! of a binder. No rewrite or type inference takes place on this view.
use crate::optimize::native::{self as ir, Interval, Name, Term};
use donder_language::{
    SignalPixel,
    ir::{Binary, Constant, Dependency, Domain, Loop, LoopId, LoopSet, Node, Op, Param},
    values::{Type, Value},
};
use egglog::EGraph;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Annotation {
    pub(crate) range: Interval,
    pub(crate) weight: u32,
}

pub(crate) type Selection = donder_language::ir::Selection<Annotation>;

struct Numbering<'a> {
    db: &'a EGraph,
    slots: Option<&'a [usize]>,
    values: HashMap<(Term, Option<LoopId>), Node>,
    active: HashMap<Term, LoopId>,
    nodes: Vec<Dependency<Annotation>>,
    loops: Vec<Option<Loop>>,
}

pub(crate) fn select(
    db: &EGraph,
    root: Term,
    params: &[Param],
    inputs: u32,
    slots: Option<&[usize]>,
) -> (Selection, Node) {
    let mut numbering = Numbering {
        db,
        slots,
        values: Default::default(),
        active: Default::default(),
        nodes: Vec::new(),
        loops: Vec::new(),
    };
    let result = numbering.visit(root);
    assert!(numbering.active.is_empty(), "unbalanced selected binders");
    numbering.pair_literals();
    let loops = numbering
        .loops
        .into_iter()
        .map(|x| x.unwrap_or_else(|| unreachable!("unfinished fold")))
        .collect();
    let signature = match slots {
        Some(s) => s.iter().map(|&i| params[i].clone()).collect(),
        None => params.to_vec(),
    };
    (
        Selection::new(numbering.nodes, loops, signature, inputs),
        result,
    )
}

impl Numbering<'_> {
    fn scope(&self, t: Term) -> LoopSet {
        ir::indices(self.db, t)
            .into_iter()
            .map(|j| self.active[&j])
            .collect()
    }
    fn node(&self, t: Term) -> Node {
        self.values[&(t, self.scope(t).innermost())]
    }
    fn optional(&self, t: Term) -> Option<Node> {
        (ir::form(self.db, t) != Name::Absent).then(|| self.node(t))
    }
    fn slot(&self, t: Term) -> u32 {
        let index = ir::read::<i64>(self.db, "slot", t) as usize;
        self.slots.map_or(index, |s| {
            s.binary_search(&index)
                .unwrap_or_else(|_| unreachable!("unbound argument"))
        }) as u32
    }

    fn visit(&mut self, root: Term) -> Node {
        // Explicit postorder keeps deeply nested checked expressions off
        // the host stack. Sharing is indexed by the innermost free binder.
        let mut stack = vec![(root, false)];
        while let Some((t, emit)) = stack.pop() {
            let kind = ir::form(self.db, t);
            if kind == Name::Absent {
                continue;
            }
            let loops = self.scope(t);
            let key = (t, loops.innermost());
            if self.values.contains_key(&key) {
                continue;
            }
            let args = ir::operands(self.db, t);
            if !emit {
                if kind == Name::Fold {
                    let id = LoopId(self.loops.len() as u32);
                    self.loops.push(None);
                    assert!(
                        self.active.insert(args[0], id).is_none(),
                        "captured loop index"
                    );
                }
                stack.push((t, true));
                stack.extend(args.into_iter().rev().map(|a| (a, false)));
                continue;
            }
            let op = self.decode(t, kind, &args);
            self.values.insert(key, Node(self.nodes.len() as u32));
            self.nodes.push(Dependency {
                op,
                ty: ir::ty(self.db, t),
                domain: ir::domain(self.db, t),
                loops,
                annotation: Annotation {
                    range: ir::interval(self.db, t),
                    weight: ir::read::<i64>(self.db, "term-weight", t) as u32,
                },
            });
        }
        self.node(root)
    }

    fn decode(&mut self, t: Term, kind: Name, args: &[Term]) -> Op {
        let db = self.db;
        let a = |i: usize| self.node(args[i]);
        let tag = || ir::tag(db, t);
        let port = || ir::read::<i64>(db, "slot", t) as u32;
        let items = |i: usize| args[i..].iter().map(|&x| self.node(x)).collect();
        match kind {
            Name::Const => Op::Constant(ir::read::<ir::Datum>(db, "datum", t).0),
            Name::Param => Op::Param(self.slot(t)),
            Name::Integral => Op::ParamIntegral(self.slot(t)),
            Name::Context => Op::Context(tag().into()),
            Name::Unary => Op::Unary(tag().into(), a(0)),
            Name::Binary => Op::Binary(tag().into(), a(0), a(1)),
            Name::Ternary => Op::Ternary(tag().into(), a(0), a(1), a(2)),
            Name::Quaternary => Op::Quaternary(tag().into(), a(0), a(1), a(2), a(3)),
            Name::Choose => Op::Select(a(0), a(1), a(2)),
            Name::Switch => Op::Switch {
                index: a(0),
                arms: items(1),
            },
            Name::Pick => Op::Pick {
                index: a(0),
                items: items(1),
            },
            Name::Items => Op::Items(items(0)),
            Name::Read => Op::Read {
                input: port(),
                pixel: match tag() {
                    Name::Current => SignalPixel::Current,
                    Name::Local => SignalPixel::Local(a(0)),
                    e => SignalPixel::Shifted(a(0), e.into()),
                },
            },
            Name::Neighbor => Op::Neighbor,
            Name::Scan => Op::Scan {
                input: port(),
                direction: tag().into(),
                decay: a(0),
                contribution: a(1),
            },
            Name::Tap => Op::Tap {
                id: self.active[&args[0]],
                input: port(),
                edges: tag().into(),
                weight: self.optional(args[1]),
                scale: self.optional(args[2]),
                pixel: self.optional(args[3]),
            },
            Name::Binder => Op::LoopIndex(self.active[&t]),
            Name::Fold => {
                let j = args[0];
                let id = self.active[&j];
                let limits = ir::operands(db, j);
                let data = Loop {
                    reducer: tag().into(),
                    start: self.node(limits[0]),
                    end: self.node(limits[1]),
                    index: a(0),
                    body: a(1),
                    filter: self.optional(args[2]),
                    default: self.optional(args[3]),
                    max_span: ir::read::<i64>(db, "capacity", j) as u32,
                    shared: ir::read(db, "shared", j),
                };
                self.loops[id.index()] = Some(data);
                self.active.remove(&j);
                Op::Reduce(id)
            }
            _ => unreachable!("not a selected operation: {kind:?}"),
        }
    }

    // Pair's second coefficient can be an implicit unit. Only units
    // actually chosen by instruction selection consume VM storage.
    fn pair_literals(&mut self) {
        if !self.nodes.iter().any(|d| {
            !d.loops.is_empty()
                && d.domain.per_pixel()
                && matches!(d.op, Op::Binary(Binary::Add | Binary::Subtract, ..))
        }) {
            return;
        }
        for x in [1., -1.] {
            let value = Value::Float(x);
            if self
                .nodes
                .iter()
                .any(|d| matches!(&d.op,Op::Constant(c) if c.value==value))
            {
                continue;
            }
            self.nodes.push(Dependency {
                op: Op::Constant(Constant {
                    value,
                    ty: Type::Float,
                }),
                ty: Type::Float,
                domain: Domain::CONSTANT,
                loops: LoopSet::default(),
                annotation: Annotation {
                    range: Interval::exact(x.into()),
                    // Implicit instruction operand, outside the semantic DAG.
                    weight: 0,
                },
            });
        }
    }
}
