//! Lowering an instance to a portable program. Values fixed for the instance
//! are computed now and become parameter slots; scheduling places every other
//! node in a stage and region; the backend emits strip bytecode.
#[path = "../../../rules/ir/affine.rs"]
mod affine;
#[path = "../../../rules/ir/masks.rs"]
mod cull;
#[path = "../../../rules/vm/mod.rs"]
mod emit;
#[path = "../../../rules/ir/cost.rs"]
mod extract;
#[path = "../../../rules/ir/schedule.rs"]
mod facts;
#[path = "../../../rules/ir/fields.rs"]
mod fields;
#[path = "../../../rules/ir/interpret.rs"]
mod interpret;
#[path = "../../../rules/ir/covers.rs"]
mod kernel;
#[path = "../../../rules/ir/pointwise.rs"]
mod pointwise;
#[path = "../../../rules/ir/equations.rs"]
mod rules;
mod saturate;
#[path = "../../../rules/ir/select.rs"]
mod select;
pub(crate) use select::Choice;
use select::allocate;
#[path = "../../../rules/ir/lifetimes.rs"]
mod lifetimes;
#[path = "../../../rules/ir/search.rs"]
mod search;
#[path = "../../../rules/vm/seed.rs"]
mod seed;
#[path = "../../../rules/ir/specialize.rs"]
mod templates;
#[cfg(test)]
pub(crate) use templates::Scalar;
pub(crate) use templates::{Key, Pattern, Templates};

use super::application::Residual;
use donder_language::ir::interval::{Bounds, interval};
use donder_language::ir::{
    Binary, Domain, Evaluator, Graph, Node, Op, Param, Rebuild, Substitute, TooManyLoops,
    reachable, structural_operands,
};
use donder_runtime_types::Program;
use donder_runtime_types::{Type, Value};
use std::collections::{HashMap, HashSet};

/// A lowered program and the parameter values it reads, not yet bound: preparation shares equal programs before binding them.
#[derive(Clone, Debug)]
pub struct Lowered {
    pub program: Program,
    pub values: Vec<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LowerError {
    Table(u32),
    /// Bytes of per-pixel rows the program needs, beyond the limit.
    Rows(u32),
    /// Selections the program holds open at once, beyond the limit.
    Depth(u16),
    /// More whole-frame scans than an instruction names.
    Scans,
    /// More slots of one bank, or more code, than the format addresses.
    Slots,
    Code,
    Loops,
}

impl From<TooManyLoops> for LowerError {
    fn from(_: TooManyLoops) -> Self {
        Self::Loops
    }
}

impl Residual {
    /// The reusable program and its parameter values. Numeric identities
    /// remain ordinary slots, so callers can share the same template.
    pub fn lower(&self) -> Result<Lowered, LowerError> {
        let Residual {
            graph,
            root,
            values,
        } = frontier(self)?;
        Ok(Lowered {
            program: allocate(graph, root)?.encode(),
            values,
        })
    }

    pub(crate) fn check_limits(&self) -> Result<(), LowerError> {
        let prepared = frontier(self)?;
        crate::script::tables(donder_language::script::Body {
            graph: &prepared.graph,
            root: prepared.root,
        })?;
        // Admission is existential. The ordinary stored implementation
        // is a witness whenever it fits. Only a failed proof needs search.
        let facts = facts::Facts::derive(&prepared.graph, prepared.root, select::STORED);
        if extract::Cost::infer(&prepared.graph, prepared.root, &facts).is_ok() {
            return Ok(());
        }
        allocate(prepared.graph, prepared.root).map(drop)
    }
}

/// A generic translation of the original Core with all parameters left
/// in declaration order. The same target rules and allocator serve both paths.
pub(crate) fn open(
    body: donder_language::script::Body<'_>,
    baseline: bool,
) -> Result<Program, LowerError> {
    struct Generic;
    impl Substitute for Generic {
        fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
            super::application::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut graph = if baseline {
        Graph::baseline(body.graph.params().to_vec(), inputs)
    } else {
        Graph::new(body.graph.params().to_vec(), inputs)
    };
    let root = Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic)?;
    if !baseline {
        return Ok(allocate(graph, root)?.encode());
    }
    crate::script::tables(donder_language::script::Body {
        graph: &graph,
        root,
    })?;
    let facts = facts::Facts::derive(
        &graph,
        root,
        donder_language::ir::Execution {
            baseline: true,
            ..Default::default()
        },
    );
    let cost = extract::Cost::infer(&graph, root, &facts)?;
    let bytecode = emit::encode(&graph, root, facts.execution, &cost);
    Ok(Program {
        inputs: inputs as usize,
        bytecode,
    })
}

#[path = "../../../rules/ir/frontier.rs"]
mod fixed;
use fixed::frontier;
