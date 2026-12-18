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
#[path = "../../../rules/ir/covers.rs"]
mod kernel;
#[path = "../../../rules/vm/pointwise.rs"]
mod pointwise;
#[path = "../../../rules/ir/equations.rs"]
mod rules;
mod saturate;
#[path = "../../../rules/ir/select.rs"]
mod select;
pub(crate) use select::Choice;
use select::allocate;
#[path = "../../../rules/ir/search.rs"]
mod search;
#[path = "../../../rules/vm/seed.rs"]
mod seed;
#[path = "../../../rules/vm/scratch.rs"]
mod slots;
#[path = "../../../rules/ir/specialize.rs"]
mod templates;
pub(crate) use templates::Templates;

use super::instance::Instance;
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
pub(crate) enum LowerError {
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

impl Instance {
    /// The reusable program and its parameter values. Numeric identities
    /// remain ordinary slots, so callers can share the same template.
    pub fn lower(&self) -> Lowered {
        let Instance {
            graph,
            root,
            values,
        } = self.prepared();
        Lowered {
            program: templates::generic(graph, root),
            values,
        }
    }

    fn prepared(&self) -> Instance {
        prepare(self).unwrap_or_else(|_| unreachable!("checked loop count"))
    }

    pub(crate) fn check_limits(&self) -> Result<(), LowerError> {
        let prepared = prepare(self)?;
        // Admission is existential. The ordinary stored implementation
        // is a witness whenever it fits. Only a failed proof needs search.
        let facts = facts::Facts::derive(&prepared.graph, prepared.root, select::STORED);
        if emit::compile(&prepared.graph, prepared.root, &facts).is_ok() {
            return Ok(());
        }
        allocate(prepared.graph, prepared.root).map(drop)
    }
}

/// A generic translation of the original Core with all parameters left
/// in declaration order. The same target rules and allocator serve both paths.
pub(crate) fn baseline(body: donder_language::script::Body<'_>) -> Result<Program, LowerError> {
    struct Generic;
    impl Substitute for Generic {
        fn param_integral(&mut self, target: &mut Graph, index: u32) -> Node {
            super::instance::constant_integral(target, index)
        }
    }
    let inputs = body.graph.inputs();
    let mut graph = Graph::baseline(body.graph.params().to_vec(), inputs);
    let root = Rebuild::new(body.graph).node(&mut graph, body.root, &mut Generic)?;
    let facts = facts::Facts::derive(
        &graph,
        root,
        donder_language::ir::Execution {
            baseline: true,
            ..Default::default()
        },
    );
    let bytecode = emit::compile(&graph, root, &facts)?.encode();
    Ok(Program {
        inputs: inputs as usize,
        bytecode,
    })
}

#[path = "../../../rules/ir/prepare.rs"]
mod prepare;
use prepare::prepare;
