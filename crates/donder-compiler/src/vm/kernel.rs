//! Compound instructions consume a producer only when its sole use is in the
//! same execution region. The instruction writer receives the chosen operands.
use super::facts::{Facts, Kernel, Operand, Product, is_leaf};
use crate::vm::Name;
use crate::vm::Registers;
use crate::vm::VReg;
use donder_language::ir::{Binary, Ternary};
use donder_language::{values::Type, vm::Colors};

impl Facts {
    /// Commit an entire cover or leave every producer available. Visit
    /// consumers first so nested patterns can try their largest form first.
    fn cover(&mut self, g: &Registers, root: VReg, kernel: Kernel, inputs: &[VReg]) -> bool {
        if !inputs.iter().all(|&n| {
            self.uses(n) == 1
                && !is_leaf(g, n)
                && self[n].stage == self[root].stage
                && self[n].region == self[root].region
                && matches!(self[n].kernel, Kernel::Direct)
        }) {
            return false;
        }
        for &n in inputs {
            self[n].kernel = Kernel::Covered;
        }
        self[root].kernel = kernel;
        true
    }

    pub(super) fn select(&mut self, g: &Registers, nodes: &[VReg]) {
        for &n in nodes.iter().rev() {
            if !matches!(self[n].kernel, Kernel::Direct) {
                continue;
            }
            if let Some([left, right, x, a, y, b]) = g.pair_products(n) {
                let pair = Kernel::Pair {
                    distance: false,
                    args: [x, a, y, b],
                };
                if !self.cover(g, n, pair, &[left, right]) {
                    continue;
                }
                if let Some(args) = g.square_distance(n)
                    && [(x, left), (y, right)].into_iter().all(|(delta, square)| {
                        self[delta].users.iter().all(|&user| user == square)
                            && self[delta].stage == self[n].stage
                            && self[delta].region == self[n].region
                            && matches!(self[delta].kernel, Kernel::Direct)
                    })
                {
                    self[x].kernel = Kernel::Covered;
                    self[y].kernel = Kernel::Covered;
                    self[n].kernel = Kernel::Pair {
                        distance: true,
                        args,
                    };
                }
            } else if let Some([sample, weight, gradient, position, scale]) = g.gradient_args(n) {
                let k = Kernel::Gradient {
                    gradient,
                    position,
                    scale,
                };
                let inputs = [sample, weight];
                self.cover(g, n, k, &inputs[..if scale == weight { 1 } else { 2 }]);
            } else if let Some([color, h, s, v]) = g.recolor(n) {
                let recolor = |hue, shift| Kernel::Recolor { color, hue, shift };
                if let Some([own, turns]) = g.hue_shift(n)
                    && self.cover(g, n, recolor(turns, true), &[s, v, h, own])
                {
                    continue;
                }
                self.cover(g, n, recolor(h, false), &[s, v]);
            } else if let Some((Ternary::Mix, a, b, amount)) = g.ternary(n) {
                // One packed operand fixes the physical instruction width.
                for (rgb, other) in [(b, 0), (a, 1)] {
                    if let Some([x]) = g.broadcast(rgb) {
                        let k = Kernel::Mix {
                            a: if rgb == a { x } else { a },
                            b: if rgb == b { x } else { b },
                            amount,
                            colors: Colors::NONE.with(other),
                        };
                        if self.cover(g, n, k, &[rgb]) {
                            break;
                        }
                    }
                }
            }
        }
    }

    /// Pair can take a signed unit as its implicit second coefficient.
    pub(super) fn scaled_sums(&mut self, g: &Registers, nodes: &[VReg]) {
        for &n in nodes.iter().rev() {
            if !matches!(self[n].kernel, Kernel::Direct) {
                continue;
            }
            for matched in [g.scaled_left(n), g.scaled_right(n)] {
                let Some([product, y, x, a]) = matched else {
                    continue;
                };
                let pair = Kernel::ScaledSum {
                    x,
                    a,
                    y,
                    subtract: g.tag(n) == Name::Subtract,
                };
                if self.cover(g, n, pair, &[product]) {
                    break;
                }
            }
        }
    }

    /// Choose compound operands on the scheduled IR, before producing
    /// instructions. A hidden alias from a paired sum invalidates use counts.
    pub(super) fn operands(&mut self, g: &Registers, nodes: &[VReg]) {
        use super::facts::Stage;
        if !self.products.is_empty() {
            return;
        }
        for &n in nodes {
            let Some((op, a, b)) = g.binary(n) else {
                continue;
            };
            if self[b].users != [n]
                || self[b].region != self[n].region
                || self[n].stage == Stage::Field
                || self[n].stage == Stage::Neighbor
                || !matches!(self[n].kernel, Kernel::Direct)
                || !matches!(self[b].kernel, Kernel::Direct)
                || g.ty(a) != Type::Float
                || g.ty(b) != Type::Float
            {
                continue;
            }
            let Some(op) = super::pointwise::float_binary(op) else {
                continue;
            };
            let pair = if self[b].lookup {
                let Some(id) = g.loops_of(b).only() else {
                    continue;
                };
                let index = g.loop_(id).index;
                if !g.uniform_index(index) {
                    continue;
                }
                Operand::Field { op, index }
            } else if self[n].stage == self[b].stage {
                if g.fraction_part(n) {
                    Operand::Fraction
                } else if let Some((Binary::Entry, table, index)) = g.binary(b)
                    && !g.domain(index).per_pixel()
                {
                    Operand::Entry { op, table, index }
                } else {
                    continue;
                }
            } else {
                continue;
            };
            self[n].operand = Some(pair);
            self[b].consumed = true;
        }
    }
}

/// First i where f(i) == min_j f(j) can project the first winning index
/// from the extremum itself. A strict update retains the first tie.
/// A missing score poisons the extremum, in which
/// case equality would never succeed. Apply the default at the projection.
pub(super) fn winner(g: &Registers, node: VReg) -> Option<(VReg, VReg)> {
    let best = g.extremum(node)?;
    let data = g.loop_(g.fold(node)?);
    Some((best, data.default?))
}

impl Facts {
    pub(super) fn products(&mut self, g: &Registers) {
        for region in &self.regions {
            let mut prior = std::collections::HashMap::new();
            for &node in &region.nodes {
                if !g.product_sum(node) {
                    continue;
                }
                let id = g
                    .fold(node)
                    .unwrap_or_else(|| unreachable!("expected a sum"));
                let data = g.loop_(id);
                let terms = &self.regions[self[node].children[0]].nodes;
                if terms
                    .iter()
                    .any(|&n| !matches!(g.form(n), Name::Unary | Name::Binary | Name::Ternary))
                {
                    continue;
                }
                let bounds = (data.start, data.end);
                let Some(first) = prior.insert(bounds, node) else {
                    continue;
                };
                // Moving the second body up must not cross any of its inputs.
                if data.body >= first && !g.loops_of(data.body).contains(id)
                    || terms.iter().flat_map(|&n| &self[n].args).any(|&a| {
                        a >= first
                            && !g.loops_of(a).contains(id)
                            && self[a].stage == super::facts::Stage::Body
                    })
                {
                    continue;
                }
                let Some(left) = g.fold(first) else {
                    unreachable!()
                };
                let earlier = &self.regions[self[first].children[0]].nodes;
                let mut aliases =
                    std::collections::HashMap::from([(data.index, g.loop_(left).index)]);
                // The equation is semantic. Only register availability and
                // whether a compound instruction absorbed a slot are physical.
                for &n in terms {
                    if let Some(a) = earlier.iter().copied().find(|&a| {
                        !matches!(self[a].kernel, Kernel::Covered)
                            && g.same_at(g.loop_(left).index, data.index, a, n)
                    }) {
                        aliases.insert(n, a);
                    }
                }
                if aliases.len() > 2 {
                    prior.remove(&bounds);
                    self.products.insert(
                        first,
                        Product {
                            second: node,
                            aliases,
                        },
                    );
                }
            }
        }
    }
}
