//! Rule inventory. The show rule closes the source applications and
//! rewrites signals. Partial application matches residual calls. A function
//! rule saturates scalar equalities in its binder and hands each closed witness to the backend.
//! No family compares alternatives by cost.
pub(crate) mod application;
pub(crate) mod normalize;
mod partial;
pub(crate) mod rebuild;
mod shape;
mod show;
mod signals;

mod affine;
mod binder;
mod rules;
mod saturate;
use crate::LowerError;
use crate::backend::Choice;
use donder_language::Shared;
mod realize;
mod templates;
#[cfg(test)]
pub(crate) use templates::Scalar;
pub(crate) use templates::{Key, Pattern, Templates};

use crate::optimize::rebuild::{Rebuild, Substitute};
use application::Residual;
use donder_language::ir::interval::{Bounds, interval};
use donder_language::ir::{
    Binary, Domain, Evaluator, Graph, Node, Op, Param, TooManyLoops, reachable, structural_operands,
};
use donder_language::{Type, Value};
use std::collections::{HashMap, HashSet};

impl Residual {
    pub(crate) fn fixed(&self) -> Result<Self, TooManyLoops> {
        let mut module = crate::show::Module::default();
        let domain = module.add(crate::show::Head::Domain(None, None, None), []);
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
    body: donder_language::checked::Body<'_>,
    baseline: bool,
) -> Result<Vec<Shared<Choice>>, LowerError> {
    struct Generic {
        baseline: bool,
    }
    impl Substitute for Generic {
        fn prune_choices(&self) -> bool {
            !self.baseline
        }
        fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
            application::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut module = crate::show::Module::default();
    let binder = module.function(body.graph, body.root);
    module.rewrite(binder, "open-definition", |m, id| {
        let mut graph = if baseline {
            Graph::with_rewrite(body.graph.params().to_vec(), inputs, normalize::legalize)
        } else {
            crate::optimize::normalize::graph(body.graph.params().to_vec(), inputs)
        };
        let root =
            Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic { baseline })?;
        let other = m.function(&graph, root);
        m.equate(id, other);
        if !baseline {
            return Ok(implementations(graph, root));
        }
        let facts = crate::backend::baseline(&graph, root);
        Ok(vec![Shared::new(Choice::new(
            Shared::new(graph.close()),
            root,
            facts,
        ))])
    })
}

mod fixed;
use fixed::frontier;
