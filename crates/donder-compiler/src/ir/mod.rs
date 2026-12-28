//! Compact hash-consed semantic IR arena with inductive lattice metadata
//! (`Type`, `Domain`, `Free`, `Band`) computed once at interning time.
pub(crate) mod analysis;
pub(crate) mod bind;
pub(crate) mod eval;
pub(crate) mod facts;
pub(crate) mod lower;
pub(crate) mod normalize;

use crate::ir::normalize::{CurveInfo, GradientInfo};
use crate::optimize::Band;
use donder_language::{
    Direction, Edges,
    ir::{Binary, Constant, Context, Domain, Quaternary, Reducer, Ternary, Unary},
    values::{Color, Type, Value},
};
use indexmap::{Equivalent, IndexSet};
use std::hash::{Hash, Hasher};

/// An interned lexical environment (declaration scope or closed interface).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct EnvId(pub(crate) u32);

/// An interned IR expression node in an [`Arena`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct TermId(pub(crate) u32);

impl TermId {
    pub(crate) fn index(self) -> usize {
        self.0 as usize
    }
}

/// Signal read addressing mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ReadMode {
    Current,
    Local,
    Shifted(Edges),
}

/// Resource-shape metadata attached to a packaged interface environment so
/// `donder-esat` can apply confluent curve/gradient rewrites directly inside
/// the e-graph without carrying dead or unit coefficient parameter slots.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ResourceShapes {
    pub(crate) curves: Box<[(u32, CurveInfo)]>,
    pub(crate) gradients: Box<[(u32, GradientInfo)]>,
}

impl ResourceShapes {
    pub(crate) fn is_empty(&self) -> bool {
        self.curves.is_empty() && self.gradients.is_empty()
    }
}

/// Environment identity: local declaration scopes stay distinct by `scope`;
/// closed interfaces share identity by their parameter signature and resource shapes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EnvSpec {
    Local {
        scope: u32,
        params: Box<[ParamKey]>,
    },
    Interface {
        params: Box<[ParamKey]>,
        shapes: ResourceShapes,
    },
}

impl Hash for EnvSpec {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Local { scope, params } => {
                0u8.hash(state);
                scope.hash(state);
                params.as_ref().hash(state);
            }
            Self::Interface { params, shapes } => {
                1u8.hash(state);
                params.as_ref().hash(state);
                shapes.hash(state);
            }
        }
    }
}

struct InterfaceLookup<'a> {
    params: &'a [ParamKey],
    curves: &'a [(u32, CurveInfo)],
    gradients: &'a [(u32, GradientInfo)],
}

impl Hash for InterfaceLookup<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        1u8.hash(state);
        self.params.hash(state);
        self.curves.hash(state);
        self.gradients.hash(state);
    }
}

impl Equivalent<EnvSpec> for InterfaceLookup<'_> {
    fn equivalent(&self, key: &EnvSpec) -> bool {
        matches!(
            key,
            EnvSpec::Interface { params, shapes }
                if params.as_ref() == self.params
                    && shapes.curves.as_ref() == self.curves
                    && shapes.gradients.as_ref() == self.gradients
        )
    }
}

/// Hashable, canonical parameter formal (exact match to `SlotType(Ty, Domain, Band)`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ParamKey {
    pub(crate) ty: Type,
    pub(crate) domain: Domain,
    pub(crate) bounds: Band,
}

/// Exact syntax of a semantic IR node.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Op {
    Absent,
    Const(Constant),
    Param(EnvId, u32),
    Integral(EnvId, u32),
    Context(Context),
    Unary(Unary, TermId),
    Binary(Binary, TermId, TermId),
    Ternary(Ternary, TermId, TermId, TermId),
    Quaternary(Quaternary, TermId, TermId, TermId, TermId),
    Choose(TermId, TermId, TermId),
    Switch(TermId, Box<[TermId]>),
    Items(Box<[TermId]>),
    Pick(TermId, Box<[TermId]>),
    Index {
        scope: u32,
        binder: u32,
        start: TermId,
        end: TermId,
        shared: bool,
        limit: u32,
    },
    Fold {
        reducer: Reducer,
        index: TermId,
        body: TermId,
        filter: TermId,
        default: TermId,
    },
    Read {
        env: EnvId,
        port: u32,
        mode: ReadMode,
        index: TermId,
    },
    Neighbor(EnvId),
    Scan {
        env: EnvId,
        port: u32,
        direction: Direction,
        decay: TermId,
        body: TermId,
    },
}

/// Inductive lattice facts computed once when an [`Op`] is interned.
#[derive(Clone, Debug)]
pub(crate) struct NodeMeta {
    pub(crate) ty: Type,
    pub(crate) domain: Domain,
    pub(crate) stage: u8,
    pub(crate) free: Box<[TermId]>,
    pub(crate) bounds: Band,
}

pub(crate) use donder_esat::stage;

/// Pre-interned sentinel and literal [`TermId`]s.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CommonTerms {
    pub(crate) absent: TermId,
    pub(crate) iz: TermId,
    pub(crate) io: TermId,
    pub(crate) zero: TermId,
    pub(crate) one: TermId,
    pub(crate) black: TermId,
    pub(crate) missing: TermId,
    pub(crate) yes: TermId,
    pub(crate) no: TermId,
}

/// Hash-consed semantic IR arena. Every node is immutable once interned and
/// carries its exact inductive type, domain, free binders, and numeric bounds.
pub(crate) struct Arena {
    envs: IndexSet<EnvSpec>,
    nodes: IndexSet<Op>,
    meta: Vec<NodeMeta>,
    pub(crate) common: CommonTerms,
}

impl Default for Arena {
    fn default() -> Self {
        Self::new()
    }
}

impl Arena {
    pub(crate) fn new() -> Self {
        let mut arena = Self {
            envs: IndexSet::new(),
            nodes: IndexSet::new(),
            meta: Vec::new(),
            common: CommonTerms {
                absent: TermId(0),
                iz: TermId(0),
                io: TermId(0),
                zero: TermId(0),
                one: TermId(0),
                black: TermId(0),
                missing: TermId(0),
                yes: TermId(0),
                no: TermId(0),
            },
        };
        arena.common = CommonTerms {
            absent: arena.intern(Op::Absent),
            iz: arena.const_val(Value::Int(0)),
            io: arena.const_val(Value::Int(1)),
            zero: arena.const_val(Value::Float(0.0)),
            one: arena.const_val(Value::Float(1.0)),
            black: arena.const_val(Value::Color(Color::BLACK)),
            missing: arena.const_val(Value::Float(f32::NAN)),
            yes: arena.const_val(Value::Bool(true)),
            no: arena.const_val(Value::Bool(false)),
        };
        arena
    }

    pub(crate) fn intern_env(&mut self, spec: EnvSpec) -> EnvId {
        let (idx, _) = self.envs.insert_full(spec);
        EnvId(idx as u32)
    }

    pub(crate) fn intern_env_interface(&mut self, params: &[ParamKey]) -> EnvId {
        self.intern_env_interface_with_shapes(params, &[], &[])
    }

    pub(crate) fn intern_env_interface_with_shapes(
        &mut self,
        params: &[ParamKey],
        curves: &[(u32, CurveInfo)],
        gradients: &[(u32, GradientInfo)],
    ) -> EnvId {
        let lookup = InterfaceLookup {
            params,
            curves,
            gradients,
        };
        if let Some(idx) = self.envs.get_index_of(&lookup) {
            return EnvId(idx as u32);
        }
        let (idx, _) = self.envs.insert_full(EnvSpec::Interface {
            params: params.into(),
            shapes: ResourceShapes {
                curves: curves.into(),
                gradients: gradients.into(),
            },
        });
        EnvId(idx as u32)
    }

    pub(crate) fn env_spec(&self, env: EnvId) -> &EnvSpec {
        self.envs
            .get_index(env.0 as usize)
            .unwrap_or_else(|| unreachable!("invalid EnvId {:?}", env))
    }

    pub(crate) fn env_params(&self, env: EnvId) -> &[ParamKey] {
        match self.env_spec(env) {
            EnvSpec::Local { params, .. } | EnvSpec::Interface { params, .. } => params,
        }
    }

    pub(crate) fn env_shapes(&self, env: EnvId) -> Option<&ResourceShapes> {
        match self.env_spec(env) {
            EnvSpec::Interface { shapes, .. } if !shapes.is_empty() => Some(shapes),
            _ => None,
        }
    }

    pub(crate) fn param_key(&self, env: EnvId, slot: u32) -> &ParamKey {
        &self.env_params(env)[slot as usize]
    }

    pub(crate) fn intern(&mut self, op: Op) -> TermId {
        if let Some(idx) = self.nodes.get_index_of(&op) {
            return TermId(idx as u32);
        }
        let id = TermId(self.nodes.len() as u32);
        let meta = analysis::infer_meta(self, id, &op);
        self.nodes.insert(op);
        self.meta.push(meta);
        id
    }

    pub(crate) fn const_val(&mut self, value: Value) -> TermId {
        self.intern(Op::Const(Constant {
            ty: donder_language::scalar::value_type(&value),
            value: donder_language::scalar::numeric(value),
        }))
    }

    pub(crate) fn const_typed(&mut self, value: Value, ty: Type) -> TermId {
        self.intern(Op::Const(Constant {
            ty,
            value: donder_language::scalar::numeric(value),
        }))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.nodes.len()
    }

    pub(crate) fn op(&self, id: TermId) -> &Op {
        self.nodes
            .get_index(id.index())
            .unwrap_or_else(|| unreachable!("invalid TermId {:?}", id))
    }

    pub(crate) fn ty(&self, id: TermId) -> &Type {
        &self.meta[id.index()].ty
    }

    pub(crate) fn domain(&self, id: TermId) -> Domain {
        self.meta[id.index()].domain
    }

    pub(crate) fn stage(&self, id: TermId) -> u8 {
        self.meta[id.index()].stage
    }

    pub(crate) fn free(&self, id: TermId) -> &[TermId] {
        &self.meta[id.index()].free
    }

    pub(crate) fn bounds(&self, id: TermId) -> Band {
        self.meta[id.index()].bounds
    }

    pub(crate) fn is_const(&self, id: TermId) -> bool {
        matches!(self.op(id), Op::Const(_))
    }

    pub(crate) fn as_const(&self, id: TermId) -> Option<&Constant> {
        match self.op(id) {
            Op::Const(c) => Some(c),
            _ => None,
        }
    }

    /// Proven upper bound on iterations of an `Index` node.
    pub(crate) fn index_capacity(&self, index: TermId) -> u32 {
        let Op::Index {
            start, end, limit, ..
        } = *self.op(index)
        else {
            unreachable!("expected Index term")
        };
        let count = Band::cardinality(self.bounds(start), self.bounds(end));
        limit.min(count.upper_int())
    }
}

pub(crate) fn contains_free(free: &[TermId], binder: TermId) -> bool {
    free.binary_search(&binder).is_ok()
}
