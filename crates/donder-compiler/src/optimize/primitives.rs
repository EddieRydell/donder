//! The Term sort addresses values in the active lexical tables. Rules
//! inspect their intrinsic facts and build new terms in the same tables.
use super::{Ground, Scope, directed::FromCode};
use crate::equations::Native;
use donder_language::ir::{Binary, LoopId, Node, Op, Quaternary, Unary};
use donder_language::values::Type as Ty;
use donder_language::{Direction, Edges};
use egglog::add_primitive;
use egglog::prelude::*;
use egglog::sort::F;
use std::sync::{Arc, Mutex};

/// The non-child part of a compound constructor. Scalar constructors
/// use the same operator tags as directed rules.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(super) enum Operator {
    Quaternary(Quaternary),
    Local(u32),
    Shifted(u32, Edges),
    Switch,
    Pick,
    Items,
    Scan(Direction, u32),
    Tap(LoopId, u32, Edges, [bool; 3]),
}
impl egglog::BaseValue for Operator {}

/// A reference into the current batch. An egglog literal table can
/// outlive many batches without keeping any of their expressions alive.
#[derive(Debug, Clone, Copy, Hash, Eq, PartialEq)]
pub(super) struct Address {
    pub(super) body: usize,
    pub(super) node: Node,
}
impl egglog::BaseValue for Address {}

/// A compiled program can serve many disjoint binders. A rule can read
/// and extend its own lexical environment. Never hold the lock across a step.
#[derive(Clone, Default)]
pub(super) struct Binder(Arc<Mutex<Vec<Scope>>>);

impl Binder {
    pub(super) fn storage(&self) -> std::sync::MutexGuard<'_, Vec<Scope>> {
        self.0
            .try_lock()
            .unwrap_or_else(|_| unreachable!("overlapping or failed use of a worker's binder"))
    }
    fn apply<T, const N: usize>(
        &self,
        args: [Address; N],
        f: impl FnOnce(&mut Scope, [Node; N]) -> T,
    ) -> T {
        let index = args[0].body;
        let scope = &mut self.storage()[index];
        let nodes = args.map(|t| {
            assert_eq!(t.body, index, "mixed lexical environments");
            t.node
        });
        f(scope, nodes)
    }

    fn build<const N: usize>(
        &self,
        args: [Address; N],
        f: impl FnOnce(&mut Scope, [Node; N]) -> Node,
    ) -> Address {
        Address {
            body: args[0].body,
            node: self.apply(args, f),
        }
    }

    fn inspect<T, const N: usize>(
        &self,
        args: [Address; N],
        f: impl FnOnce([&Ground; N]) -> T,
    ) -> T {
        self.apply(args, |g, ns| f(ns.map(|node| g.term(node))))
    }

    pub(super) fn register(&self, eg: &mut EGraph) {
        Native::<Operator>::new("Operator").register(eg);
        Native::<Address>::new("Term").register(eg);
        add_primitive!(eg, "same-type" = {self.clone(): Binder} |x: Address, y: Address| -?> () {
            self.ctx.inspect([x, y], |[a, b]| (a.ty() == b.ty()).then_some(()))
        });
        add_primitive!(eg, "float" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| matches!(t.ty(), Ty::Float).then_some(()))
        });
        add_primitive!(eg, "color" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| matches!(t.ty(), Ty::Color).then_some(()))
        });
        add_primitive!(eg, "real" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| matches!(t.ty(), Ty::Float | Ty::Color).then_some(()))
        });
        add_primitive!(eg, "numeric" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| matches!(t.ty(), Ty::Float | Ty::Color | Ty::Int).then_some(()))
        });
        add_primitive!(eg, "scalar" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| matches!(t.ty(), Ty::Float | Ty::Color | Ty::Int | Ty::Bool).then_some(()))
        });
        add_primitive!(eg, "literal" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| matches!(t.op(), Op::Constant(_)).then_some(()))
        });
        add_primitive!(eg, "range-zero" = {self.clone(): Binder} |x: Address| -?> () {
            self.ctx.inspect([x], |[t]| {
                let r = t.annotation();
                (r.min == 0.0 && r.max == 0.0 && t.ty() == &Ty::Float).then_some(())
            })
        });
        add_primitive!(eg, "earlier" = {self.clone(): Binder} |a: Address, b: Address| -> Address {
            self.ctx.inspect([a, b], |[x, y]| {
                assert_eq!(x.ty(), y.ty());
                if a.node < b.node { a } else { b }
            })
        });
        add_primitive!(eg, "finite" = {self.clone(): Binder} |t: Address| -> bool {
            self.ctx.inspect([t], |[t]| t.annotation().is_finite())
        });
        add_primitive!(eg, "pixel" = {self.clone(): Binder} |t: Address| -> bool {
            self.ctx.inspect([t], |[t]| t.domain().per_pixel())
        });
        add_primitive!(eg, "covers" = {self.clone(): Binder} |t: Address, lo: F, hi: F| -?> () {
            self.ctx.apply([t], |g, [n]| {
                let Op::Param(i) = *g.op(n) else { return None };
                let (start, end) = g.params()[i as usize].range?;
                (lo.0.0 <= start && hi.0.0 >= end).then_some(())
            })
        });
        add_primitive!(eg, "integral-exponent" = |a: F| -?> i64 {{
            let k = a.0.0 as f32;
            ((2.0..=64.0).contains(&k) && k.round() == k).then_some(k as i64)
        }});
        add_primitive!(eg, "unary" = {self.clone(): Binder} |op: i64, x: Address| -> Address {
            self.ctx.build([x], |g, [a]| g.unary(Unary::from_code(op), a))
        });
        add_primitive!(eg, "binary" = {self.clone(): Binder} |op: i64, x: Address, y: Address| -> Address {
            self.ctx.build([x, y], |g, [a, b]| g.binary(Binary::from_code(op), a, b))
        });
        add_primitive!(eg, "choose" = {self.clone(): Binder} |c: Address, x: Address, y: Address| -> Address {
            self.ctx.build([c, x, y], |g, [test, a, b]| g.select(test, a, b))
        });
        add_primitive!(eg, "one" = {self.clone(): Binder} |t: Address| -> Address {
            self.ctx.build([t], |g, _| g.float(1.0))
        });
        macro_rules! binary {
            ($name:literal, $op:ident) => {
                add_primitive!(eg, $name = {self.clone(): Binder} |x: Address, y: Address| -> Address {
                    self.ctx.build([x, y], |g, [a, b]| g.binary(Binary::$op, a, b))
                });
            };
        }
        binary!("times", Multiply);
        binary!("plus", Add);
        binary!("minus", Subtract);
        binary!("gradient", GradientSample);

        add_primitive!(eg, "ordered" = {self.clone(): Binder} |lo: Address, hi: Address| -?> () {
            self.ctx.inspect([lo, hi], |[lo, hi]| {
                let (a, b) = (lo.annotation(), hi.annotation());
                (a.is_finite() && b.is_finite() && a.max <= b.min).then_some(())
            })
        });
        // x +/- z = x if z has range {0} and can only be missing
        // when x is missing too.
        add_primitive!(eg, "drop-zero" = {self.clone(): Binder} |x: Address, z: Address| -?> Address {
            self.ctx.apply([x, z], |g, [a, b]| {
                let present = g.annotation(b).is_finite()
                    || crate::semantics::interval::assuming(g, b, [(a, g.annotation(a).present())]).is_finite();
                present.then_some(x)
            })
        });
    }
}
