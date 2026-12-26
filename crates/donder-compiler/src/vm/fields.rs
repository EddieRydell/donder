//! Storage rules for fields. A script table and an index-only subexpression
//! of a fold have the same producer. Their consumers supply the coordinate.
use super::facts::{Binding, Facts, Field, Stage, is_leaf};
use crate::vm::Name;
use crate::vm::Registers;
use crate::vm::{LoopId, VReg};
use donder_language::ir::Reducer;
use donder_language::vm::STRIP;
use donder_language::{values::Type, values::Value};

/// Both field and window producers admit only pointwise operations.
/// Pay two setup instructions and one operation per batched producer.
pub(super) fn batch(size: usize, span: usize) -> bool {
    size * span > size + 2
}

impl Facts {
    pub(super) fn interval(&self, node: VReg) -> Option<(VReg, VReg)> {
        self.fields.iter().find_map(|field| match field.binding {
            Binding::Interval(_, p, n) if field.owner == node => Some((p, n)),
            _ => None,
        })
    }

    /// Bucket terms once by their sole free index. Taking a field out of
    /// the pixel loop requires independence from pixels and outer binders.
    pub(super) fn fields(&mut self, g: &Registers, nodes: &[VReg]) {
        let mut by_index = vec![Vec::new(); g.loop_count()];
        for &n in nodes {
            if let Some(id) = g.loops_of(n).only()
                && !is_leaf(g, n)
                && !matches!(g.form(n), Name::Binder)
            {
                by_index[id.index()].push(n);
            }
        }
        for &owner in nodes {
            let Some(id) = g.fold(owner) else {
                continue;
            };
            let data = g.loop_(id);
            let terms = std::mem::take(&mut by_index[id.index()]);
            if data.reducer.tabulates() {
                for &n in &terms {
                    self[n].stage = Stage::Field;
                }
                let end = if self.baseline {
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
            } else if !self.baseline || matches!(g.form(data.body), Name::Tap) {
                self.infer(g, owner, id, terms);
            }
        }
        if self.baseline {
            return;
        }
        for field in &mut self.fields {
            let data = g.loop_(field.index);
            let span = match (g.constant_value(data.start), field.end) {
                (Some(Value::Int(start)), Some(end)) => end.saturating_sub(start).max(0) as usize,
                _ => data.max_span as usize,
            };
            field.batch = !field.prefix
                && span <= STRIP
                && batch(field.terms.len(), span)
                && field.terms.iter().all(|&n| {
                    matches!(g.ty(n), Type::Int | Type::Float | Type::Bool | Type::Color)
                        && matches!(
                            g.form(n),
                            Name::Unary | Name::Binary | Name::Ternary | Name::Choose
                        )
                });
        }
    }

    /// An entry reads a zero-based offset, even for a nonzero table origin.
    /// Only trim the producer. The logical length and indexing semantics stay
    /// those of the original table.
    fn demand_end(&self, g: &Registers, table: VReg, start: VReg, end: VReg) -> Option<i32> {
        let (Value::Int(start), Value::Int(end)) =
            (g.constant_value(start)?, g.constant_value(end)?)
        else {
            return None;
        };
        let mut count = 0;
        for &user in &self[table].users {
            let k = g.entries_needed(user)?;
            count = count.max(i32::try_from(k).ok()?);
        }
        let demand = start.checked_add(count)?;
        (demand < end).then_some(demand)
    }

    fn infer(&mut self, g: &Registers, owner: VReg, id: LoopId, terms: Vec<VReg>) {
        let data = g.loop_(id);
        let stencil = matches!(g.form(data.body), Name::Tap);
        let mut at = self[data.start].stage.max(self[data.end].stage);
        if at > Stage::Target || (!stencil && data.max_span as usize > STRIP) {
            return;
        }
        let mut members = Vec::new();
        for n in terms {
            if self[n].stage != Stage::Body
                || g.domain(n).per_pixel()
                || !matches!(g.ty(n), Type::Int | Type::Float | Type::Bool | Type::Color)
                || matches!(g.form(n), Name::Fold | Name::Items)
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
        let interval = g
            .around_interval(owner)
            .filter(|_| {
                self[data.body].stage == Stage::Field && g.loops_of(data.body).only() == Some(id)
            })
            .map(|[p, n]| (p, n));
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
    pub(super) fn cone(&self, value: VReg, stage: Stage) -> Vec<VReg> {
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
impl Facts {
    /// Emit one producer per group of compatible physical fields.
    pub(super) fn group(&mut self) {
        let mut first = 0;
        for fields in self.fields.chunk_by_mut(|a, b| a.index == b.index) {
            let start = first;
            first += fields.len();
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
    }
}
