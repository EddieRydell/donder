//! Storage rules for fields. A script table and an index-only subexpression
//! of a fold have the same producer. Their consumers supply the coordinate.
use super::facts::{Binding, Facts, Field, Stage, is_leaf};
use donder_language::ir::{Binary, Context, Graph, LoopId, LoopSet, Node, Op, Reducer};
use donder_runtime_types::bytecode::STRIP;
use donder_runtime_types::{Type, Value};

impl Facts {
    pub(super) fn interval(&self, node: Node) -> Option<(Node, Node)> {
        self.fields.iter().find_map(|field| match field.binding {
            Binding::Interval(_, p, n) if field.owner == node => Some((p, n)),
            _ => None,
        })
    }

    /// Bucket terms once by their sole free index. Taking a field out of
    /// the pixel loop requires independence from pixels and outer binders.
    pub(super) fn fields(&mut self, g: &Graph, nodes: &[Node], materialize: bool) {
        let mut by_index: [Vec<Node>; LoopSet::LIMIT] = std::array::from_fn(|_| Vec::new());
        for &n in nodes {
            if let Some(id) = g.loops_of(n).only()
                && !is_leaf(g, n)
                && !matches!(g.op(n), Op::LoopIndex(_))
            {
                by_index[id.index()].push(n);
            }
        }
        for &owner in nodes {
            let Op::Reduce(id) = *g.op(owner) else {
                continue;
            };
            let data = g.loop_(id);
            let terms = std::mem::take(&mut by_index[id.index()]);
            if data.reducer.tabulates() {
                for &n in &terms {
                    self[n].stage = Stage::Field;
                }
                let end = if self.execution.baseline {
                    None
                } else {
                    self.demand_end(g, owner, data.start, data.end)
                };
                self.fields.push(Field {
                    owner,
                    index: id,
                    value: data.body,
                    terms,
                    end,
                    batch: false,
                    prefix: data.reducer == Reducer::RunningSum,
                    binding: Binding::Value,
                });
            } else if materialize || matches!(g.op(data.body), Op::Tap { .. }) {
                self.infer(g, owner, id, terms);
            }
        }
        if self.execution.baseline {
            return;
        }
        for field in &mut self.fields {
            let data = g.loop_(field.index);
            let (Some(Value::Int(start)), Some(Value::Int(end))) =
                (g.constant_value(data.start), g.constant_value(data.end))
            else {
                continue;
            };
            let span = field.end.unwrap_or(*end).saturating_sub(*start).max(0) as usize;
            field.batch = !field.prefix
                && span <= STRIP
                && super::premises::batch(g, &field.terms, span)
                && field.terms.iter().all(|&n| {
                    matches!(g.ty(n), Type::Int | Type::Float | Type::Bool | Type::Color)
                        && matches!(
                            g.op(n),
                            Op::Unary(..) | Op::Binary(..) | Op::Ternary(..) | Op::Select(..)
                        )
                });
        }
    }

    /// An entry reads a zero-based offset, even for a nonzero table origin.
    /// Only trim the producer. The logical length and indexing semantics stay
    /// those of the original table.
    fn demand_end(&self, g: &Graph, table: Node, start: Node, end: Node) -> Option<i32> {
        let (Value::Int(start), Value::Int(end)) =
            (g.constant_value(start)?, g.constant_value(end)?)
        else {
            return None;
        };
        let mut count = 0;
        for &user in &self[table].users {
            let Op::Binary(Binary::Entry, _, index) = *g.op(user) else {
                return None;
            };
            let upper = match *g.op(index) {
                Op::LoopIndex(id) => g.constant_value(g.loop_(id).end)?,
                Op::Constant(_) => {
                    let Value::Int(i) = g.constant_value(index)? else {
                        return None;
                    };
                    count = count.max(i.checked_add(1)?);
                    continue;
                }
                _ => return None,
            };
            let Value::Int(limit) = upper else {
                return None;
            };
            count = count.max(*limit);
        }
        let demand = start.checked_add(count)?;
        (demand < *end).then_some(demand)
    }

    fn infer(&mut self, g: &Graph, owner: Node, id: LoopId, terms: Vec<Node>) {
        let data = g.loop_(id);
        let stencil = matches!(g.op(data.body), Op::Tap { .. });
        let mut at = self[data.start].stage.max(self[data.end].stage);
        let span = match (g.constant_value(data.start), g.constant_value(data.end)) {
            (Some(Value::Int(a)), Some(Value::Int(b))) => {
                Some(b.saturating_sub(*a).max(0) as usize)
            }
            _ => None,
        };
        if at > Stage::Target || (!stencil && !span.is_some_and(|n| n <= STRIP)) {
            return;
        }
        let mut members = Vec::new();
        for n in terms {
            if self[n].stage != Stage::Body
                || g.domain(n).per_pixel()
                || !matches!(g.ty(n), Type::Int | Type::Float | Type::Bool)
                || matches!(g.op(n), Op::Reduce(_) | Op::Items(_))
            {
                continue;
            }
            if self[n].args.iter().all(|&a| {
                a == data.index
                    || matches!(self[a].stage, Stage::Query | Stage::Target)
                    || (self[a].stage == Stage::Field && g.loops_of(a).only() == Some(id))
            }) {
                for &a in &self[n].args {
                    if self[a].stage == Stage::Target {
                        at = Stage::Target;
                    }
                }
                self[n].stage = Stage::Field;
                members.push(n);
            }
        }
        let interval = present(g, data.filter, data.index).filter(|_| {
            data.reducer == Reducer::Sum
                && self[data.body].stage == Stage::Field
                && g.loops_of(data.body).only() == Some(id)
                && matches!(g.ty(owner), Type::Int | Type::Float)
                && span.is_some_and(|n| n < STRIP)
        });
        let outputs: Vec<_> = members
            .iter()
            .copied()
            .filter(|&n| match interval {
                Some(_) => n == data.body,
                None => self[n].users.iter().any(|&u| self[u].stage != Stage::Field),
            })
            .collect();
        if outputs.is_empty() {
            for n in members {
                self[n].stage = Stage::Body;
            }
            return;
        }
        for value in outputs {
            let terms = self.cone(value, Stage::Field);
            self[value].lookup = interval.is_none() && !stencil;
            self.fields.push(Field {
                owner,
                index: id,
                value,
                terms,
                end: None,
                batch: false,
                prefix: interval.is_some(),
                binding: interval.map_or(Binding::At(at), |(p, n)| Binding::Interval(at, p, n)),
            });
        }
    }

    /// Terms needed to compute a field element or a neighbor weight.
    pub(super) fn cone(&self, value: Node, stage: Stage) -> Vec<Node> {
        let mut seen = std::collections::HashSet::new();
        let mut pending = vec![value];
        while let Some(n) = pending.pop() {
            if self[n].stage == stage && seen.insert(n) {
                pending.extend(&self[n].args);
            }
        }
        let mut nodes: Vec<_> = seen.into_iter().collect();
        nodes.sort_unstable();
        nodes
    }
}
/// The pixel index and target count of a filter that holds where the pixel
/// `index` offsets away is in the target, `0 <= pixel + index < count`, as
/// checking writes it for an `around` that ignores its neighbor.
fn present(graph: &Graph, filter: Option<Node>, index: Node) -> Option<(Node, Node)> {
    let Op::Select(low, high, no) = *graph.op(filter?) else {
        return None;
    };
    let (Op::Binary(Binary::GreaterEqual, at, zero), Op::Binary(Binary::Less, other, count)) =
        (graph.op(low).clone(), graph.op(high).clone())
    else {
        return None;
    };
    let Op::Binary(Binary::Add, a, b) = *graph.op(at) else {
        return None;
    };
    let pixel = match (a == index, b == index) {
        (true, _) => b,
        (_, true) => a,
        _ => return None,
    };
    let fits = other == at
        && graph.constant_value(zero) == Some(&Value::Int(0))
        && graph.constant_value(no) == Some(&Value::Bool(false))
        && matches!(graph.op(pixel), Op::Context(Context::PixelIndex))
        && matches!(graph.op(count), Op::Context(Context::TargetCount));
    fits.then_some((pixel, count))
}

impl Facts {
    /// Commit the selected fusion and vectorization laws. Each consumer
    /// sees a single ordered producer for every jointly computed field.
    pub(super) fn group(mut self, vector: bool, fuse: bool) -> Self {
        self.execution.vector = vector;
        self.execution.fuse = fuse;
        if !fuse {
            for term in &mut self.terms {
                term.consumed = false;
                term.operand = None;
            }
        }
        let mut first = 0;
        for fields in self.fields.chunk_by_mut(|a, b| a.index == b.index) {
            let start = first;
            first += fields.len();
            for field in fields.iter_mut() {
                field.batch &= vector;
            }
            if matches!(fields[0].binding, Binding::Value)
                || self.products.values().any(|p| {
                    p.second == fields[0].owner
                        && fields.iter().all(|f| p.aliases.contains_key(&f.value))
                })
            {
                continue;
            }
            if fields.len() > 1 && fields.iter().all(|f| f.batch) {
                let (head, tail) = fields.split_at_mut(1);
                let terms = &mut head[0].terms;
                for field in tail {
                    terms.append(&mut field.terms);
                }
                terms.sort_unstable();
                terms.dedup();
                self.producers.push(start..first);
            } else {
                self.producers.extend((start..first).map(|i| i..i + 1));
            }
        }
        self
    }
}
