//! Rule inventory. The show rule closes the source applications and
//! rewrites signals. Partial application matches residual calls. A function
//! rule saturates scalar equalities in its binder and exposes schedules.
//! No family compares alternatives by cost.
pub(crate) mod application;
mod partial;
mod shape;
mod show;
mod signals;

mod affine;
mod binder;
#[path = "masks.rs"]
mod cull;
mod fields;
#[path = "covers.rs"]
mod kernel;
mod premises;
#[path = "equations.rs"]
mod rules;
mod saturate;
mod schedule;
use crate::LowerError;
use crate::ir::{Choice, facts, pointwise};
use donder_runtime_types::Shared;
mod realize;
mod search;
#[path = "specialize.rs"]
mod templates;
#[cfg(test)]
pub(crate) use templates::Scalar;
pub(crate) use templates::{Key, Pattern, Templates};

use application::Residual;
use donder_language::ir::interval::{Bounds, interval};
use donder_language::ir::{
    Binary, Domain, Evaluator, Graph, Node, Op, Param, Rebuild, Substitute, TooManyLoops,
    reachable, structural_operands,
};
use donder_runtime_types::{Type, Value};
use std::collections::{HashMap, HashSet};

impl Residual {
    pub(crate) fn fixed(&self) -> Result<Self, TooManyLoops> {
        let mut module = crate::ir::Module::default();
        let domain = module.add(donder_language::ir::Head::Domain(None, None, None), []);
        let ports = module.ports(self.graph.inputs());
        let call = module.residual_term(self, domain, ports.clone());
        module.rewrite(call, "fixed-frontier", |m, id| {
            let result = frontier(self)?;
            let other = m.residual_term(&result, domain, ports);
            m.equate(id, other);
            Ok::<_, TooManyLoops>(result)
        })
    }
}

pub(crate) use realize::implementations;

/// A generic translation of the original Core with all parameters left
/// in declaration order. The same target rules and allocator serve both paths.
pub(crate) fn open(
    body: donder_language::script::Body<'_>,
    baseline: bool,
) -> Result<Vec<Shared<Choice>>, LowerError> {
    struct Generic;
    impl Substitute for Generic {
        fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
            application::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut module = crate::ir::Module::default();
    let binder = module.function(body.graph, body.root);
    module.rewrite(binder, "open-definition", |m, id| {
        let mut graph = if baseline {
            Graph::baseline(body.graph.params().to_vec(), inputs)
        } else {
            Graph::rewriting(body.graph.params().to_vec(), inputs)
        };
        let root = Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic)?;
        let other = m.function(&graph, root);
        m.equate(id, other);
        if !baseline {
            return Ok(implementations(graph, root));
        }
        let facts = facts::Facts::derive(
            &graph,
            root,
            donder_language::ir::Execution {
                baseline: true,
                ..Default::default()
            },
        )
        .group(false, false);
        Ok(vec![Shared::new(Choice::new(
            Shared::new(graph.close()),
            root,
            facts,
        ))])
    })
}

#[path = "frontier.rs"]
mod fixed;
use fixed::frontier;
