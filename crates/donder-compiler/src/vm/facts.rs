//! Physical placement for one execution. Admission and the encoder use
//! the same register assignments, regions and instruction covers.
use crate::vm::Name;
use crate::vm::Registers;
use crate::vm::{LoopId, VReg};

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
    pub(crate) fn varies(self, graph: &Registers, node: VReg) -> bool {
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
    pub(crate) nodes: Vec<VReg>,
}

#[derive(Default)]
pub(crate) struct RegisterFacts {
    pub(crate) fold: Option<Fold>,
    pub(crate) stage: Stage,
    pub(crate) args: Vec<VReg>,
    pub(crate) users: Vec<VReg>,
    pub(crate) region: Option<RegionId>,
    /// A branch arm may define its parent's result in place.
    pub(crate) destination: Option<VReg>,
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
        direct: Option<VReg>,
    },
    Interval {
        pixel: VReg,
        count: VReg,
    },
    Search,
    Ordered {
        combine: donder_language::vm::Reducer,
        default: Option<VReg>,
    },
}

/// Finite selections. The table is a source-level array
/// value. Tests keep one default arm and the remaining distinct cases.
pub(crate) enum Indexing {
    Table(donder_language::values::Value),
    Tests {
        fallback: VReg,
        cases: Vec<(VReg, Vec<u16>)>,
    },
    Branch {
        base: u16,
        arms: Vec<(VReg, RegionId)>,
        cases: Vec<usize>,
    },
    Clamped,
}

pub(crate) type Searches = std::collections::HashMap<VReg, Search>;

/// Derived index for the chosen Execute expression. No alternative
/// or independent program is stored here. All tables can be discarded and
/// recomputed from the root, its lexical scope and execution annotations.
pub(crate) struct Facts {
    pub(crate) enums: Vec<donder_language::values::Identifier>,
    pub(crate) indexing: std::collections::HashMap<VReg, Indexing>,
    pub(super) baseline: bool,
    pub(crate) local_literals: bool,
    pub(crate) searches: Searches,
    pub(crate) projections: std::collections::HashMap<VReg, Projection>,
    pub(crate) disks: std::collections::HashMap<VReg, Disk>,
    pub(crate) neighbors: std::collections::HashMap<VReg, Vec<VReg>>,
    pub(crate) products: std::collections::HashMap<VReg, Product>,
    pub(crate) nodes: Vec<VReg>,
    pub(crate) terms: Vec<RegisterFacts>,
    pub(crate) regions: Vec<Region>,
    pub(crate) fields: Vec<Field>,
    /// Contiguous ranges of field outputs computed by one producer.
    pub(crate) producers: Vec<std::ops::Range<usize>>,
}

impl std::ops::Index<VReg> for Facts {
    type Output = RegisterFacts;
    fn index(&self, node: VReg) -> &RegisterFacts {
        &self.terms[node.index()]
    }
}

impl std::ops::IndexMut<VReg> for Facts {
    fn index_mut(&mut self, node: VReg) -> &mut RegisterFacts {
        &mut self.terms[node.index()]
    }
}

/// The inner map is evaluated on the distinct image of these keys. Only
/// escaping values are expanded, at the original consumer's selection.
pub(crate) struct Projection {
    pub(crate) keys: [VReg; 2],
    pub(crate) shifts: Option<[(VReg, VReg); 2]>,
    pub(crate) terms: Vec<VReg>,
    pub(crate) outputs: Vec<VReg>,
}

/// Exact squared-distance filter. The distance is also available to the
/// contribution. A false proof flag disables the cutoff for this iteration.
pub(crate) struct Disk {
    pub(crate) pixels: [VReg; 2],
    pub(crate) center: [VReg; 2],
    pub(crate) distance: VReg,
    pub(crate) cutoff: VReg,
    pub(crate) enabled: Option<VReg>,
    pub(crate) inclusive: bool,
    /// Optional trailing filter evaluated only on lanes accepted by the disk.
    pub(crate) trailing: Option<(RegionId, VReg)>,
}

pub(crate) struct Guard {
    pub(crate) conditions: Vec<(VReg, bool)>,
    pub(crate) rest: VReg,
}

/// Constants and resource handles load on first use.
pub(crate) fn is_leaf(graph: &Registers, node: VReg) -> bool {
    match graph.form(node) {
        Name::Const => true,
        Name::Param => !matches!(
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
    ScaledSum {
        x: VReg,
        a: VReg,
        y: VReg,
        subtract: bool,
    },
    Pair {
        distance: bool,
        args: [VReg; 4],
    },
    /// Compute the index along with an extremum, then project it at the use.
    Extremum {
        projection: VReg,
    },
    Winner {
        best: VReg,
        default: VReg,
    },
    Gradient {
        gradient: VReg,
        position: VReg,
        scale: VReg,
    },
    Recolor {
        color: VReg,
        hue: VReg,
        shift: bool,
    },
    Mix {
        a: VReg,
        b: VReg,
        amount: VReg,
        colors: Colors,
    },
}

#[derive(Clone, Copy)]
pub(crate) enum Operand {
    Fraction,
    Field {
        op: FloatBinary,
        index: VReg,
    },
    Entry {
        op: FloatBinary,
        table: VReg,
        index: VReg,
    },
}

/// Two sums over the same ordered domain can be reduced in lockstep.
/// Only pair straight-line pixel sums whose common work survives lowering.
/// Aliases are witnesses of equality under index renaming.
pub(crate) struct Product {
    pub(crate) second: VReg,
    pub(crate) aliases: std::collections::HashMap<VReg, VReg>,
}

pub(crate) struct Field {
    pub(crate) owner: VReg,
    pub(crate) index: LoopId,
    pub(crate) value: VReg,
    pub(crate) terms: Vec<VReg>,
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
    Interval(Stage, VReg, VReg),
}

impl Field {
    pub(crate) fn at(&self, stage: Stage) -> bool {
        matches!(self.binding,Binding::At(s)|Binding::Interval(s,..) if s==stage)
    }
}

pub(crate) struct Search {
    pub(crate) points: [VReg; 2],
    pub(crate) pixels: [VReg; 2],
    pub(crate) radii: [VReg; 2],
    pub(crate) terms: Vec<VReg>,
    pub(crate) inputs: Vec<VReg>,
}
