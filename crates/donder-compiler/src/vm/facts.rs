//! Execution annotations of an IR function. These are the data that
//! identify one scheduling choice for a typed lexical body. Rule bodies
//! populate them before resource evaluation. Neither consumer changes them.
use crate::vm::Selection;
use donder_language::ir::{LoopId, Node, Op};
use donder_language::{
    values::Type,
    {FloatBinary, vm::Colors},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    #[default]
    Query,
    Neighbor,
    Target,
    Field,
    Body,
}

/// The independent variable carried by a row. A lifted operation broadcasts
/// every operand independent of the current axis.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum Axis {
    #[default]
    Pixel,
    Index(LoopId),
}

impl Axis {
    pub(crate) fn varies(self, graph: &Selection, node: Node) -> bool {
        match self {
            Self::Pixel => graph.domain(node).per_pixel(),
            Self::Index(id) => graph.loops_of(node).contains(id),
        }
    }
}

pub(crate) type RegionId = usize;

#[derive(Default)]
pub(crate) struct Region {
    pub(crate) parent: RegionId,
    pub(crate) depth: usize,
    pub(crate) loops: usize,
    pub(crate) nodes: Vec<Node>,
}

#[derive(Default)]
pub(crate) struct Term {
    pub(crate) fold: Option<Fold>,
    pub(crate) stage: Stage,
    pub(crate) args: Vec<Node>,
    pub(crate) users: Vec<Node>,
    pub(crate) region: Option<RegionId>,
    /// A branch arm may define its parent's result in place.
    pub(crate) destination: Option<Node>,
    pub(crate) children: Vec<RegionId>,
    pub(crate) guard: Option<Guard>,
    pub(crate) lookup: bool,
    pub(crate) consumed: bool,
    pub(crate) operand: Option<Operand>,
    pub(crate) kernel: Kernel,
}

/// The realization of a source binder. Selection is complete before
/// virtual instructions are produced. Each case has one target rule.
#[derive(Clone, Copy)]
pub(crate) enum Fold {
    Table(usize),
    Stencil {
        direct: Option<Node>,
    },
    Interval {
        pixel: Node,
        count: Node,
    },
    Search,
    Ordered {
        combine: donder_language::vm::Reducer,
        default: Option<Node>,
    },
}

/// Finite selections. The table is a source-level array
/// value. Tests keep one default arm and the remaining distinct cases.
pub(crate) enum Indexing {
    Table(donder_language::values::Value),
    Tests {
        fallback: Node,
        cases: Vec<(Node, Vec<u16>)>,
    },
    Branch {
        base: u16,
        arms: Vec<(Node, RegionId)>,
        cases: Vec<usize>,
    },
    Clamped,
}

pub(crate) type Searches = std::collections::HashMap<Node, Search>;

/// Derived index for the chosen Execute expression. No alternative
/// or independent program is stored here. All tables can be discarded and
/// recomputed from the root, its lexical scope and execution annotations.
pub(crate) struct Facts {
    pub(crate) enums: Vec<donder_language::values::Identifier>,
    pub(crate) indexing: std::collections::HashMap<Node, Indexing>,
    pub(crate) execution: crate::vm::Execution,
    pub(crate) searches: Searches,
    pub(crate) projections: std::collections::HashMap<Node, Projection>,
    pub(crate) disks: std::collections::HashMap<Node, Disk>,
    pub(crate) neighbors: std::collections::HashMap<Node, Vec<Node>>,
    pub(crate) products: std::collections::HashMap<Node, Product>,
    pub(crate) nodes: Vec<Node>,
    pub(crate) terms: Vec<Term>,
    pub(crate) regions: Vec<Region>,
    pub(crate) fields: Vec<Field>,
    /// Contiguous ranges of field outputs computed by one producer.
    pub(crate) producers: Vec<std::ops::Range<usize>>,
}

impl std::ops::Index<Node> for Facts {
    type Output = Term;
    fn index(&self, node: Node) -> &Term {
        &self.terms[node.index()]
    }
}

impl std::ops::IndexMut<Node> for Facts {
    fn index_mut(&mut self, node: Node) -> &mut Term {
        &mut self.terms[node.index()]
    }
}

/// The inner map is evaluated on the distinct image of these keys. Only
/// escaping values are expanded, at the original consumer's selection.
pub(crate) struct Projection {
    pub(crate) keys: [Node; 2],
    pub(crate) shifts: Option<[(Node, Node); 2]>,
    pub(crate) terms: Vec<Node>,
    pub(crate) outputs: Vec<Node>,
}

/// Exact squared-distance filter. The distance is also available to the
/// contribution. A false proof flag disables the cutoff for this iteration.
pub(crate) struct Disk {
    pub(crate) pixels: [Node; 2],
    pub(crate) center: [Node; 2],
    pub(crate) distance: Node,
    pub(crate) cutoff: Node,
    pub(crate) enabled: Option<Node>,
    pub(crate) inclusive: bool,
}

pub(crate) struct Guard {
    pub(crate) conditions: Vec<(Node, bool)>,
    pub(crate) rest: Node,
}

/// Constants and resource handles load on first use.
pub(crate) fn is_leaf(graph: &Selection, node: Node) -> bool {
    match graph.op(node) {
        Op::Constant(_) => true,
        Op::Param(_) => !matches!(
            graph.ty(node),
            Type::Int | Type::Float | Type::Bool | Type::Color
        ),
        _ => false,
    }
}

#[derive(Default, Clone, Copy)]
pub(crate) enum Kernel {
    #[default]
    Direct,
    Covered,
    Pair {
        distance: bool,
        args: [Node; 4],
    },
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

#[derive(Clone, Copy)]
pub(crate) enum Operand {
    Fraction,
    Field {
        op: FloatBinary,
        index: Node,
    },
    Entry {
        op: FloatBinary,
        table: Node,
        index: Node,
    },
}

/// Two sums over the same ordered domain can be reduced in lockstep.
/// Only pair straight-line pixel sums whose common work survives lowering.
/// Aliases are witnesses of equality under index renaming.
pub(crate) struct Product {
    pub(crate) second: Node,
    pub(crate) aliases: std::collections::HashMap<Node, Node>,
}

pub(crate) struct Field {
    pub(crate) owner: Node,
    pub(crate) index: LoopId,
    pub(crate) value: Node,
    pub(crate) terms: Vec<Node>,
    pub(crate) prefix: bool,
    pub(crate) end: Option<i32>,
    pub(crate) batch: bool,
    pub(crate) binding: Binding,
}

#[derive(Clone, Copy)]
pub(crate) enum Binding {
    /// A first-class source table is filled at its definition.
    Value,
    /// An inferred field is evaluated at the end of its stage.
    At(Stage),
    /// Replace an interval sum by two prefix lookups.
    Interval(Stage, Node, Node),
}

impl Field {
    pub(crate) fn at(&self, stage: Stage) -> bool {
        matches!(self.binding,Binding::At(s)|Binding::Interval(s,..) if s==stage)
    }
}

pub(crate) struct Search {
    pub(crate) points: [Node; 2],
    pub(crate) pixels: [Node; 2],
    pub(crate) radii: [Node; 2],
    pub(crate) terms: Vec<Node>,
    pub(crate) inputs: Vec<Node>,
}
