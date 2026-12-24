//! map(p => f(key(p),i)) = gather(map(k => f(k,i), distinct(key)), inverse).
//! Project the dependency cone, not a contiguous run of instructions.
//! Every consumer keeps the original iteration order and lane selection.
use super::facts::{Facts, Kernel, Projection, Stage};
use crate::vm::Selection;
use donder_language::ir::{Node, Op, Unary};
use donder_language::values::Type;
use std::collections::HashSet;

pub(super) fn key_candidate(g: &Selection, n: Node) -> bool {
    g.domain(n).per_pixel()
        && g.loops_of(n).is_empty()
        && matches!(
            g.op(n),
            Op::Unary(
                Unary::Floor | Unary::Ceil | Unary::Round | Unary::IntToFloat,
                _
            )
        )
}
impl Facts {
    /// Distinct over the image of a product domain. The map must factor
    /// through the translated pair alone. A raw key, loop index or any
    /// other varying operand would distinguish two equal translated keys.
    pub(super) fn tile(&mut self, g: &Selection) -> bool {
        if !self.execution.fuse || !self.project(g) {
            return false;
        }
        let mut fused = false;
        for &owner in &self.nodes {
            if let Some(p) = self.projections.get(&owner)
                && let Some(pair) = self.shifts(g, owner, p)
                && let Some(p) = self.projections.get_mut(&owner)
            {
                p.shifts = Some(pair);
                fused = true;
            }
        }
        self.execution.tiled = fused;
        fused
    }
    fn shifts(&self, g: &Selection, owner: Node, p: &Projection) -> Option<[(Node, Node); 2]> {
        use super::facts::Operand;
        use donder_language::FloatBinary;
        let data = g.loop_(self.shared_loop(g, owner)?);
        let mut pair = [None; 2];
        for &n in &p.terms {
            if let Some(Operand::Field {
                op: FloatBinary::Add,
                index,
            }) = self[n].operand
                && index == data.index
                && let Op::Binary(_, base, delta) = *g.op(n)
                && let Some(axis) = p.keys.iter().position(|&k| k == base)
                && pair[axis].is_none()
            {
                pair[axis] = Some((n, delta));
                continue;
            }
            if self[n].args.iter().any(|&a| {
                (g.domain(a).per_pixel() || !g.loops_of(a).is_empty())
                    && p.terms.binary_search(&a).is_err()
            }) {
                return None;
            }
        }
        Some([pair[0]?, pair[1]?])
    }

    pub(super) fn project(&mut self, g: &Selection) -> bool {
        for i in 0..self.nodes.len() {
            let owner = self.nodes[i];
            let Some(p) = self.projection(g, owner) else {
                continue;
            };
            for region in self[owner].children.clone() {
                self.regions[region]
                    .nodes
                    .retain(|n| p.terms.binary_search(n).is_err() || p.outputs.contains(n));
            }
            // A value may be needed by the compact producer before the
            // filter, but by individual pixels only after it succeeds.
            // Place the expansion at the first external use.
            if self[owner].children.len() > 1 {
                let before = self[owner].children[0];
                let after = self[owner].children[1];
                for &n in &p.outputs {
                    if self[n].region == Some(before)
                        && self[n].users.iter().all(|&u| {
                            if p.terms.binary_search(&u).is_ok() {
                                return true;
                            }
                            let Some(mut r) = self[u].region else {
                                return false;
                            };
                            while self.regions[r].depth > self.regions[after].depth {
                                r = self.regions[r].parent;
                            }
                            r == after
                        })
                    {
                        self.regions[before].nodes.retain(|&a| a != n);
                        self.regions[after].nodes.push(n);
                        self[n].region = Some(after);
                    }
                }
                self.regions[after].nodes.sort_unstable();
            }
            self.projections.insert(owner, p);
        }
        self.execution.keyed = !self.projections.is_empty();
        self.execution.keyed
    }

    // Only admit substantial cones. Terms may move out of a filtered
    // region because every selected primitive is a pure pointwise map.
    // Calls, binding constructs and strip aggregates stay in place.
    fn projection(&self, g: &Selection, owner: Node) -> Option<Projection> {
        let id = self.shared_loop(g, owner)?;
        let data = g.loop_(id);
        let fold = &self[owner];
        if fold.guard.is_some() {
            return None;
        }
        let key = |a: Node| {
            key_candidate(g, a)
                && self[a].region == fold.region
                && matches!(self[a].kernel, Kernel::Direct)
                && !self[a].consumed
        };
        let mut keys = Vec::new();
        let mut members = HashSet::new();
        let mut terms = Vec::new();
        for &n in &self.nodes {
            let term = &self[n];
            if g.loops_of(n).only() != Some(id)
                || !g.domain(n).per_pixel()
                || !term.region.is_some_and(|r| fold.children.contains(&r))
                || !term.children.is_empty()
                || term.destination.is_some()
                || !matches!(g.ty(n), Type::Float | Type::Bool | Type::Int | Type::Color)
                || !matches!(
                    g.op(n),
                    Op::Unary(..) | Op::Binary(..) | Op::Ternary(..) | Op::Select(..)
                )
                || matches!(g.op(n), Op::Unary(Unary::GroupMax | Unary::GroupMin, _))
            {
                continue;
            }
            if !term.args.iter().all(|&a| {
                members.contains(&a)
                    || key(a)
                    || (!g.domain(a).per_pixel()
                        && (a == data.index
                            || self[a].stage <= Stage::Target
                            || (self[a].lookup
                                && self[a].consumed
                                && g.loops_of(a).only() == Some(id))))
            }) {
                continue;
            }
            for &a in &term.args {
                if key(a) && !keys.contains(&a) {
                    keys.push(a);
                }
            }
            if keys.len() > 2 {
                return None;
            }
            terms.push(n);
            members.insert(n);
        }
        if terms.len() < 12 {
            return None;
        }
        let mut outputs = Vec::new();
        for &n in &terms {
            if self[n].users.iter().any(|v| !members.contains(v)) {
                // A fused consumer reads the original arguments directly.
                if self[n].consumed || matches!(self[n].kernel, Kernel::Covered) {
                    return None;
                }
                outputs.push(n);
            }
        }
        if outputs.is_empty() || outputs.len() * 3 >= terms.len() {
            return None;
        }
        let &x = keys.first()?;
        Some(Projection {
            keys: [x, *keys.last()?],
            shifts: None,
            terms,
            outputs,
        })
    }
}
