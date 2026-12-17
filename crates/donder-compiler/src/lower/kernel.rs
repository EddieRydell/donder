//! Target rewrites consume a producer only when its sole use is in the
//! same execution region. The instruction writer receives the chosen operands.
use super::plan::{Plan, is_leaf};
use donder_language::ir::{Binary, Graph, Node, Op, Ternary, Unary};
use donder_runtime_types::bytecode::Colors;
use donder_runtime_types::{Type, Value};

#[derive(Default, Clone, Copy)]
pub(super) enum Kernel {
    #[default]
    Direct,
    Covered,
    /// Compute the index along with an extremum, then project it at the use.
    Extremum {
        projection: Node,
    },
    Winner {
        best: Node,
        default: Node,
    },
    Gradient {
        gradient: Node,
        position: Node,
        scale: Node,
    },
    Recolor {
        color: Node,
        hue: Node,
        shift: bool,
    },
    Mix {
        a: Node,
        b: Node,
        amount: Node,
        colors: Colors,
    },
}

impl Plan {
    fn single(&self, graph: &Graph, n: Node, user: Node) -> bool {
        self.uses(n) == 1
            && !is_leaf(graph, n)
            && self[n].stage == self[user].stage
            && self[n].region == self[user].region
    }

    pub(super) fn select(&mut self, graph: &Graph, nodes: &[Node]) {
        for &node in nodes.iter().rev() {
            if matches!(self[node].kernel, Kernel::Covered) {
                continue;
            }
            let rule = match *graph.op(node) {
                Op::Binary(Binary::Multiply, sample, clamp)
                    if let Op::Binary(Binary::GradientSample, gradient, position) =
                        *graph.op(sample)
                        && self.single(graph, sample, node)
                        && *graph.ty(clamp) == Type::Float =>
                {
                    // The scaled sampler saturates its weight. Absorb an
                    // explicit clamp, or fuse a unit mask so zero lanes skip
                    // sampling. Other weights can extend live ranges for
                    // little benefit.
                    let scale = if let Some(scale) = unit_clamp(graph, clamp)
                        && self.single(graph, clamp, node)
                    {
                        self[clamp].kernel = Kernel::Covered;
                        scale
                    } else {
                        let range = graph.interval(clamp);
                        if !matches!(graph.op(clamp), Op::Select(..))
                            || range.min < 0.0
                            || range.max > 1.0
                        {
                            continue;
                        }
                        clamp
                    };
                    self[sample].kernel = Kernel::Covered;
                    Kernel::Gradient {
                        gradient,
                        position,
                        scale,
                    }
                }
                Op::Ternary(Ternary::Hsv, hue, s, v)
                    if let Some(color) = recolored(graph, s, v)
                        && self.single(graph, s, node)
                        && self.single(graph, v, node) =>
                {
                    self[s].kernel = Kernel::Covered;
                    self[v].kernel = Kernel::Covered;
                    let shift = hue_shift(graph, hue, color).filter(|&(own, _)| {
                        self.single(graph, hue, node) && self.single(graph, own, hue)
                    });
                    if let Some((own, turns)) = shift {
                        self[hue].kernel = Kernel::Covered;
                        self[own].kernel = Kernel::Covered;
                        Kernel::Recolor {
                            color,
                            hue: turns,
                            shift: true,
                        }
                    } else {
                        Kernel::Recolor {
                            color,
                            hue,
                            shift: false,
                        }
                    }
                }
                Op::Ternary(Ternary::Mix, a, b, amount) if *graph.ty(a) == Type::Color => {
                    // One packed operand fixes the width. A repeated channel
                    // on the other side is a zero-storage broadcast.
                    let mut colors = Colors::NONE.with(0).with(1);
                    let (mut left, mut right) = (a, b);
                    for (n, other) in [(b, 0), (a, 1)] {
                        if let Op::Ternary(Ternary::Rgb, x, y, z) = *graph.op(n)
                            && x == y
                            && y == z
                            && self.single(graph, n, node)
                        {
                            self[n].kernel = Kernel::Covered;
                            colors = Colors::NONE.with(other);
                            if n == a {
                                left = x;
                            } else {
                                right = x;
                            }
                            break;
                        }
                    }
                    Kernel::Mix {
                        a: left,
                        b: right,
                        amount,
                        colors,
                    }
                }
                _ => continue,
            };
            self[node].kernel = rule;
        }
    }
}
/// The color whose `saturation` and `intensity` these are.
fn recolored(graph: &Graph, saturation: Node, value: Node) -> Option<Node> {
    match (graph.op(saturation), graph.op(value)) {
        (Op::Unary(Unary::Saturation, a), Op::Unary(Unary::Intensity, b)) if a == b => Some(*a),
        _ => None,
    }
}

/// `hue(color) + turns`: the hue node and the turns.
fn hue_shift(graph: &Graph, hue: Node, color: Node) -> Option<(Node, Node)> {
    let Op::Binary(Binary::Add, a, b) = *graph.op(hue) else {
        return None;
    };
    let own = |node: Node| matches!(graph.op(node), Op::Unary(Unary::Hue, c) if *c == color);
    if own(a) {
        Some((a, b))
    } else if own(b) {
        Some((b, a))
    } else {
        None
    }
}

/// The value of `clamp(value, 0.0, 1.0)`.
fn unit_clamp(graph: &Graph, node: Node) -> Option<Node> {
    match *graph.op(node) {
        Op::Ternary(Ternary::Clamp, value, min, max)
            if graph.constant_value(min) == Some(&Value::Float(0.0))
                && graph.constant_value(max) == Some(&Value::Float(1.0)) =>
        {
            Some(value)
        }
        _ => None,
    }
}

/// First i where f(i) == min_j f(j) can project the first winning index
/// from the extremum itself. A strict update retains the first tie, including
/// an infinite first score. A missing score poisons the extremum, in which
/// case equality would never succeed. Apply the default at the projection.
pub(super) fn winner(g: &Graph, node: Node) -> Option<(Node, Node)> {
    use donder_language::ir::Reducer;
    let Op::Reduce(id) = *g.op(node) else {
        return None;
    };
    let search = g.loop_(id);
    if search.reducer != Reducer::First || search.body != search.index {
        return None;
    }
    let Op::Binary(Binary::Equal, a, b) = *g.op(search.filter?) else {
        return None;
    };
    for (best, score) in [(a, b), (b, a)] {
        let Op::Reduce(other) = *g.op(best) else {
            continue;
        };
        let fold = g.loop_(other);
        if matches!(fold.reducer, Reducer::Min | Reducer::Max)
            && fold.filter.is_none()
            && *g.ty(best) == Type::Float
            && (fold.start, fold.end) == (search.start, search.end)
            && let (Some(Value::Int(lo)), Some(Value::Int(hi))) =
                (g.constant_value(fold.start), g.constant_value(fold.end))
            && lo < hi
            && same_function(g, (fold.index, search.index), (fold.body, score))
        {
            return Some((best, search.default?));
        }
    }
    None
}

/// Compare shared DAGs modulo renaming the two bound indices. Only
/// descend through pointwise functions. Other free terms must be identical.
fn same_function(g: &Graph, indices: (Node, Node), roots: (Node, Node)) -> bool {
    let mut pending = vec![roots];
    let mut seen = std::collections::HashSet::new();
    while let Some((a, b)) = pending.pop() {
        if a == b || (a, b) == indices || !seen.insert((a, b)) {
            continue;
        }
        match (g.op(a), g.op(b)) {
            (Op::Unary(f, ..), Op::Unary(h, ..)) if f == h => {}
            (Op::Binary(f, ..), Op::Binary(h, ..)) if f == h => {}
            (Op::Ternary(f, ..), Op::Ternary(h, ..)) if f == h => {}
            (Op::Quaternary(f, ..), Op::Quaternary(h, ..)) if f == h => {}
            (Op::Select(..), Op::Select(..)) => {}
            _ => return false,
        }
        pending.extend(g.op(a).operands().into_iter().zip(g.op(b).operands()));
    }
    true
}

/// Two sums over the same ordered domain can be reduced in lockstep.
/// Only pair straight-line pixel sums whose common work survives lowering.
/// Aliases are witnesses of equality under index renaming.
pub(super) struct Product {
    pub(super) second: Node,
    pub(super) aliases: std::collections::HashMap<Node, Node>,
}

impl Plan {
    pub(super) fn products(&mut self, g: &Graph) {
        use donder_language::ir::Reducer;
        for region in &self.regions {
            let mut prior = std::collections::HashMap::new();
            for &node in &region.nodes {
                let Op::Reduce(id) = *g.op(node) else {
                    continue;
                };
                let data = g.loop_(id);
                if data.reducer != Reducer::Sum
                    || data.filter.is_some()
                    || g.ty(node) != &Type::Float
                    || !g.domain(node).per_pixel()
                    || g.domain(data.index).per_pixel()
                    || matches!(g.op(data.body), Op::Tap { .. })
                {
                    continue;
                }
                let terms = &self.regions[self[node].children[0]].nodes;
                if terms
                    .iter()
                    .any(|&n| !matches!(g.op(n), Op::Unary(..) | Op::Binary(..) | Op::Ternary(..)))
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
                            && self[a].stage == super::plan::Stage::Body
                    })
                {
                    continue;
                }
                let Op::Reduce(left) = *g.op(first) else {
                    unreachable!()
                };
                let earlier = &self.regions[self[first].children[0]].nodes;
                let mut aliases =
                    std::collections::HashMap::from([(data.index, g.loop_(left).index)]);
                let expressions: std::collections::HashMap<_, _> = earlier
                    .iter()
                    .copied()
                    .filter(|&a| !matches!(self[a].kernel, Kernel::Covered))
                    .map(|a| (g.op(a), a))
                    .collect();
                for &n in terms {
                    let rename = |a| aliases.get(&a).copied().unwrap_or(a);
                    let op = match *g.op(n) {
                        Op::Unary(f, a) => Op::Unary(f, rename(a)),
                        Op::Binary(f, a, b) => Op::Binary(f, rename(a), rename(b)),
                        Op::Ternary(f, a, b, c) => Op::Ternary(f, rename(a), rename(b), rename(c)),
                        _ => unreachable!(),
                    };
                    let equivalent = expressions.get(&op).copied().or_else(|| {
                        if !self[n].lookup {
                            return None;
                        }
                        earlier.iter().copied().find(|&a| {
                            self[a].lookup
                                && same_function(g, (g.loop_(left).index, data.index), (a, n))
                        })
                    });
                    if let Some(a) = equivalent {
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
