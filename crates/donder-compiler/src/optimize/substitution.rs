//! Partial application specializes a subset of the fixed frontier. All
//! residual calls pass exactly the surviving formals in declaration order.
use super::directed::{Fact, Kind, Plan};
use crate::optimize::rebuild::{Rebuild, Substitute};
use crate::semantics::Graph;
use donder_language::ir::{Domain, Node, Op};
use donder_language::values::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Scalar {
    Int(i32),
    Float(u32),
}

impl Scalar {
    fn classification(self, parameter: bool) -> Fact {
        let (ty, finite, value) = match self {
            Self::Int(i) => (Kind::Int, true, Value::Int(i)),
            Self::Float(bits) => {
                let f = f32::from_bits(bits);
                (Kind::Float, f.is_finite(), Value::Float(f))
            }
        };
        Fact::Assignment {
            parameter,
            ty,
            finite,
            value: Kind::literal(Some(&value)),
        }
    }
}

/// Sorted by formal index. Float bits retain signed zero.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Pattern(pub(crate) Vec<(u32, Scalar)>);

impl Pattern {
    pub(crate) fn fixed(graph: &Graph, values: &[Value]) -> Self {
        Self(
            graph
                .params()
                .iter()
                .zip(values)
                .enumerate()
                .filter_map(|(i, (p, v))| {
                    let scalar = match v {
                        Value::Int(n) => Scalar::Int(*n),
                        Value::Float(n) => Scalar::Float(n.to_bits()),
                        _ => return None,
                    };
                    let fact = scalar.classification(p.domain == Domain::PARAM);
                    matches!(*fact.plan(), Plan::Identity | Plan::Literal)
                        .then_some((i as u32, scalar))
                })
                .collect(),
        )
    }
    pub(crate) fn formals(&self) -> Vec<u32> {
        self.0.iter().map(|&(index, _)| index).collect()
    }
    pub(crate) fn identities(&self) -> Self {
        Self(
            self.0
                .iter()
                .copied()
                .filter(|(_, n)| matches!(*n.classification(true).plan(), Plan::Identity))
                .collect(),
        )
    }
    pub(crate) fn specialize(
        &mut self,
        graph: &Graph,
        root: Node,
    ) -> Option<(Graph, Node, Vec<usize>)> {
        if self.0.is_empty() {
            return None;
        }
        let mut target = crate::optimize::normalize::graph(graph.params().to_vec(), graph.inputs());
        let result = Rebuild::new(graph).node(&mut target, root, self).ok()?;
        // Substitution can make other arguments dead, e.g. an untaken
        // branch. Compact after folding, including integral-only uses.
        let mut live = vec![false; target.params().len()];
        for node in donder_language::ir::reachable(&target, result) {
            if let Op::Param(i) | Op::ParamIntegral(i) = *target.op(node) {
                live[i as usize] = true;
            }
        }
        let keep = (0..live.len())
            .filter(|&i| {
                matches!(
                    *(Fact::Rebind {
                        assigned: false,
                        live: live[i]
                    })
                    .plan(),
                    Plan::Slot
                )
            })
            .collect::<Vec<_>>();
        let params = keep.iter().map(|&i| target.params()[i].clone()).collect();
        let mut compact = crate::optimize::normalize::graph(params, graph.inputs());
        let root = Rebuild::new(&target)
            .node(&mut compact, result, &mut Compact(&keep))
            .ok()?;
        Some((compact, root, keep))
    }
}
struct Compact<'a>(&'a [usize]);
impl Compact<'_> {
    fn index(&self, i: u32) -> u32 {
        self.0
            .binary_search(&(i as usize))
            .unwrap_or_else(|_| unreachable!("missing live parameter")) as u32
    }
}
impl Substitute for Compact<'_> {
    fn param(&mut self, target: &mut Graph, i: u32) -> Node {
        target.add(Op::Param(self.index(i)))
    }
    fn param_integral(&mut self, target: &mut Graph, i: u32) -> Node {
        target.add(Op::ParamIntegral(self.index(i)))
    }
}

impl Substitute for Pattern {
    fn param(&mut self, target: &mut Graph, index: u32) -> Node {
        let slot = self.0.binary_search_by_key(&index, |(slot, _)| *slot);
        let binding = Fact::Rebind {
            assigned: slot.is_ok(),
            live: true,
        };
        let i = match (binding.plan(), slot) {
            (Plan::Slot, Err(_)) => return target.add(Op::Param(index)),
            (Plan::Literal, Ok(i)) => i,
            _ => unreachable!("parameter binding"),
        };
        match self.0[i].1 {
            Scalar::Int(n) => target.int(n),
            Scalar::Float(n) => target.float(f32::from_bits(n)),
        }
    }
}
