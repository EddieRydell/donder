//! Target rewrites consume a producer only when its sole use is in the
//! same execution region. The instruction writer receives the chosen operands.
use super::facts::{Facts, Kernel, Operand, Product, is_leaf};
use crate::semantics::Graph;
use donder_language::ir::{Binary, Node, Op, Ternary, Unary};
use donder_language::{FloatBinary, vm::Colors};
use donder_language::{values::Type, values::Value};

/// Make the unit coefficients available to Pair covers on a closed graph.
/// Only referenced constants occupy storage in the selected program.
pub(crate) fn pair_factors(g: &mut Graph) {
    if g.nodes().any(|n| {
        !g.loops_of(n).is_empty()
            && g.domain(n).per_pixel()
            && matches!(g.op(n), Op::Binary(Binary::Multiply, ..))
    }) {
        g.float(1.);
        g.float(-1.);
    }
}

impl Facts {
    /// Commit an entire cover or leave every producer available. Visit
    /// consumers first so nested patterns can try their largest form first.
    fn cover(&mut self, g: &Graph, root: Node, kernel: Kernel, inputs: &[Node]) -> bool {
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

    pub(super) fn select(&mut self, g: &Graph, nodes: &[Node]) {
        for &n in nodes.iter().rev() {
            if !matches!(self[n].kernel, Kernel::Direct) {
                continue;
            }
            match *g.op(n) {
                Op::Binary(Binary::Add, left, right)
                    if *g.ty(n) == Type::Float && g.domain(n).per_pixel() =>
                {
                    let Op::Binary(Binary::Multiply, x, a) = *g.op(left) else {
                        continue;
                    };
                    let Op::Binary(Binary::Multiply, y, b) = *g.op(right) else {
                        continue;
                    };
                    let pair = Kernel::Pair {
                        distance: false,
                        args: [x, a, y, b],
                    };
                    if !self.cover(g, n, pair, &[left, right]) {
                        continue;
                    }
                    // For two squares, also consume differences used exclusively
                    // by the corresponding square, in the same region.
                    if x == a
                        && y == b
                        && let Op::Binary(Binary::Subtract, px, cx) = *g.op(x)
                        && let Op::Binary(Binary::Subtract, py, cy) = *g.op(y)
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
                            args: [px, cx, py, cy],
                        };
                    }
                }
                Op::Binary(Binary::Multiply, sample, weight) => {
                    if let Some(k @ Kernel::Gradient { scale, .. }) = gradient(g, n) {
                        let inputs = [sample, weight];
                        self.cover(g, n, k, &inputs[..if scale == weight { 1 } else { 2 }]);
                    }
                }
                Op::Ternary(Ternary::Hsv, h, s, v) => {
                    let Some(color) = recolored(g, s, v) else {
                        continue;
                    };
                    let recolor = |hue, shift| Kernel::Recolor { color, hue, shift };
                    if let Some((own, turns)) = hue_shift(g, h, color)
                        && self.cover(g, n, recolor(turns, true), &[s, v, h, own])
                    {
                        continue;
                    }
                    self.cover(g, n, recolor(h, false), &[s, v]);
                }
                Op::Ternary(Ternary::Mix, a, b, amount) if *g.ty(a) == Type::Color => {
                    // One packed operand fixes the width. A repeated
                    // channel on the other side is a zero-storage broadcast.
                    for (rgb, other) in [(b, 0), (a, 1)] {
                        if let Op::Ternary(Ternary::Rgb, x, y, z) = *g.op(rgb)
                            && x == y
                            && y == z
                        {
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
                _ => {}
            }
        }
    }

    /// x*a +/- y = pair(x,a,y,+/-1). Multiplication by a unit is exact.
    /// In a repeated strip body keep the original roundings and broadcast
    /// the factors. Full two-product and squared-distance covers go first.
    pub(super) fn scaled_sums(&mut self, g: &Graph, nodes: &[Node]) {
        let [plus, minus] = [1., -1.].map(|v| {
            g.nodes()
                .find(|&n| g.constant_value(n) == Some(&Value::Float(v)))
        });
        for &n in nodes.iter().rev() {
            let Op::Binary(op @ (Binary::Add | Binary::Subtract), left, right) = *g.op(n) else {
                continue;
            };
            if g.loops_of(n).is_empty()
                || !g.domain(n).per_pixel()
                || *g.ty(n) != Type::Float
                || !matches!(self[n].kernel, Kernel::Direct)
            {
                continue;
            }
            let Some(unit) = (if op == Binary::Add { plus } else { minus }) else {
                continue;
            };
            for (product, y) in [(left, right), (right, left)] {
                if product == right && op == Binary::Subtract {
                    break;
                }
                let Op::Binary(Binary::Multiply, mut x, mut a) = *g.op(product) else {
                    continue;
                };
                if g.domain(a).per_pixel() {
                    std::mem::swap(&mut x, &mut a);
                }
                if g.domain(a).per_pixel() || !g.domain(x).per_pixel() {
                    continue;
                }
                let pair = Kernel::Pair {
                    distance: false,
                    args: [x, a, y, unit],
                };
                if self.cover(g, n, pair, &[product]) {
                    break;
                }
            }
        }
    }

    /// Choose compound operands on the scheduled IR, before producing
    /// instructions. A hidden alias from a paired sum invalidates use counts.
    pub(super) fn operands(&mut self, g: &Graph, nodes: &[Node]) {
        use super::facts::Stage;
        if !self.products.is_empty() {
            return;
        }
        for &n in nodes {
            let Op::Binary(op, a, b) = *g.op(n) else {
                continue;
            };
            if self[b].users != [n]
                || self[b].region != self[n].region
                || self[n].stage == Stage::Field
                || self[n].stage == Stage::Neighbor
                || !matches!(self[n].kernel, Kernel::Direct)
                || !matches!(self[b].kernel, Kernel::Direct)
                || *g.ty(a) != Type::Float
                || *g.ty(b) != Type::Float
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
                if g.domain(index).per_pixel() {
                    continue;
                }
                Operand::Field { op, index }
            } else if self[n].stage == self[b].stage {
                match *g.op(b) {
                    Op::Unary(Unary::Floor, x) if op == FloatBinary::Subtract && a == x => {
                        Operand::Fraction
                    }
                    Op::Binary(Binary::Entry, table, index) if !g.domain(index).per_pixel() => {
                        Operand::Entry { op, table, index }
                    }
                    _ => continue,
                }
            } else {
                continue;
            };
            self[n].operand = Some(pair);
            self[b].consumed = true;
        }
    }
}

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
/// A gradient instruction can absorb an explicit clamp or a mask that is
/// already in range. Extraction and instruction selection must agree on
/// this cover. Selection additionally checks placement and exclusive use.
pub(super) fn gradient(g: &Graph, node: Node) -> Option<Kernel> {
    let Op::Binary(Binary::Multiply, sample, weight) = *g.op(node) else {
        return None;
    };
    let Op::Binary(Binary::GradientSample, gradient, position) = *g.op(sample) else {
        return None;
    };
    if *g.ty(weight) != Type::Float {
        return None;
    }
    let scale = unit_clamp(g, weight).or_else(|| {
        let range = g.annotation(weight);
        (matches!(g.op(weight), Op::Select(..)) && range.min >= 0.0 && range.max <= 1.0)
            .then_some(weight)
    })?;
    Some(Kernel::Gradient {
        gradient,
        position,
        scale,
    })
}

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
/// from the extremum itself. A strict update retains the first tie.
/// A missing score poisons the extremum, in which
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

impl Facts {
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
                            && self[a].stage == super::facts::Stage::Body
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
                // Renaming a binder can reverse the canonical argument
                // order. Match through covered subexpressions of both
                // kernels, but only share results which have storage.
                let mut names = aliases.clone();
                let expressions: std::collections::HashMap<_, _> =
                    earlier.iter().copied().map(|a| (g.op(a), a)).collect();
                for &n in terms {
                    let rename = |a| names.get(&a).copied().unwrap_or(a);
                    let op = match *g.op(n) {
                        Op::Unary(f, a) => Op::Unary(f, rename(a)),
                        Op::Binary(f, a, b) => Op::Binary(f, rename(a), rename(b)),
                        Op::Ternary(f, a, b, c) => Op::Ternary(f, rename(a), rename(b), rename(c)),
                        _ => unreachable!(),
                    };
                    let equivalent = expressions.get(&op).copied().or_else(|| {
                        if let Op::Binary(f, x, y) = op
                            && f.commutative()
                            && g.ty(x) == g.ty(y)
                            && let Some(&a) = expressions.get(&Op::Binary(f, y, x))
                        {
                            return Some(a);
                        }
                        if !self[n].lookup {
                            return None;
                        }
                        earlier.iter().copied().find(|&a| {
                            self[a].lookup
                                && same_function(g, (g.loop_(left).index, data.index), (a, n))
                        })
                    });
                    if let Some(a) = equivalent {
                        names.insert(n, a);
                        if !matches!(self[a].kernel, Kernel::Covered) {
                            aliases.insert(n, a);
                        }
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
