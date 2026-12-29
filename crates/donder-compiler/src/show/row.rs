//! Pure-Rust hash-consed whole-show DAG nodes.
use super::Id;
use crate::Compiler;
use donder_esat::{
    engine::{Env, Term},
    runtime::Applied,
};
use donder_language::{
    ir::Constant,
    surface::DeclarationKind,
    values::{Color, Value},
};
use donder_runtime::builder::PortBlack;
use std::sync::Arc;

/// Interned index of a closed call's constant argument slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ArgListId(pub(crate) usize);

/// Hash-consed whole-show node stored in [`super::Addresses`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ShowNode {
    Lambda {
        root: Option<Applied<Term>>,
        env: Env,
        ports: u32,
    },
    BoundArguments {
        serial: u64,
        arity: u32,
        site: Id,
    },
    Placement {
        target: Option<u32>,
        pixel_count: Option<i32>,
        duration_bits: Option<u32>,
        kind: DeclarationKind,
    },
    Slots {
        dark: Option<Color>,
        black_ports: Box<[PortBlack]>,
        finite_nonneg: bool,
        site: Id,
        args: ArgListId,
    },
    Timing(u32, u32),
    Snapshot(usize),
    Invoke {
        func: Id,
        argv: Id,
        signals: Box<[Id]>,
    },
    Calls(Box<[Id]>),
    Execute {
        fingerprint: u128,
        arity: u32,
        argc: usize,
        local: bool,
    },
    Clip {
        serial: usize,
        event: Option<u32>,
        voice: bool,
        app: Id,
        timing: Id,
        held: Box<[Id]>,
    },
    Layer {
        index: usize,
        enabled: bool,
        sites: Box<[Id]>,
    },
    Mix(Box<[Id]>),
    Black,
    Show {
        output: Id,
        declarations: Box<[Id]>,
    },
}

impl ShowNode {
    pub(crate) fn signals(&self) -> &[Id] {
        match self {
            Self::Invoke { signals, .. } => signals,
            Self::Mix(inputs) => inputs,
            _ => &[],
        }
    }

    pub(crate) fn for_each_child(&self, mut f: impl FnMut(Id)) {
        match self {
            Self::Lambda { .. }
            | Self::Placement { .. }
            | Self::Timing(..)
            | Self::Snapshot(_)
            | Self::Execute { .. }
            | Self::Black => {}
            Self::BoundArguments { site, .. } | Self::Slots { site, .. } => f(*site),
            Self::Invoke {
                func,
                argv,
                signals,
            } => {
                f(*func);
                f(*argv);
                for &s in signals.iter() {
                    f(s);
                }
            }
            Self::Calls(xs) | Self::Mix(xs) => {
                for &x in xs.iter() {
                    f(x);
                }
            }
            Self::Clip {
                app, timing, held, ..
            } => {
                f(*app);
                f(*timing);
                for &h in held.iter() {
                    f(h);
                }
            }
            Self::Layer { sites, .. } => {
                for &s in sites.iter() {
                    f(s);
                }
            }
            Self::Show {
                output,
                declarations,
            } => {
                f(*output);
                for &d in declarations.iter() {
                    f(d);
                }
            }
        }
    }
}

impl Compiler {
    pub(crate) fn add_node(&mut self, node: ShowNode) -> Id {
        let (i, _) = self.show.nodes.insert_full(node);
        Id(i)
    }

    pub(crate) fn node_count(&self) -> usize {
        self.show.nodes.len()
    }

    pub(crate) fn intern_args(&mut self, mut args: Vec<Constant>) -> ArgListId {
        for c in &mut args {
            let bound =
                c.ty.bind_value(std::mem::replace(&mut c.value, Value::Void))
                    .unwrap_or_else(|| unreachable!("invalid prepared argument"));
            c.value = bound;
        }
        let (i, _) = self.show.arg_lists.insert_full(Arc::from(args));
        ArgListId(i)
    }

    pub(crate) fn intern_bound_args(&mut self, args: Arc<[Constant]>) -> ArgListId {
        let (i, _) = self.show.arg_lists.insert_full(args);
        ArgListId(i)
    }

    pub(crate) fn arg_constants(&self, id: ArgListId) -> &[Constant] {
        self.show
            .arg_lists
            .get_index(id.0)
            .unwrap_or_else(|| unreachable!("unknown show argument list"))
    }

    pub(crate) fn raw_node(&self, id: Id) -> &ShowNode {
        self.show
            .nodes
            .get_index(id.0)
            .unwrap_or_else(|| unreachable!("unknown show id"))
    }
}
