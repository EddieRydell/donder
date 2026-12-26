//! Pure-Rust show DAG nodes and on-demand decoded view rows.
use super::Id;
use crate::Compiler;
use crate::ir::{EnvId, TermId};
use donder_language::{
    ir::Constant,
    surface::DeclarationKind,
    values::{Color, Value},
};

/// Interned index of a closed call's constant argument slice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ArgListId(pub(crate) usize);

/// Hash-consed whole-show node stored in [`super::Addresses`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ShowNode {
    Lambda {
        root: Option<TermId>,
        env: EnvId,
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
        root: TermId,
        env: EnvId,
        arity: u32,
        keep: Box<[usize]>,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Head {
    Lambda(EnvId),
    BoundArguments(u64, u32),
    Placement(Option<u32>, Option<i32>, Option<u32>, DeclarationKind),
    Slots(Option<Color>, ArgListId),
    Timing(u32, u32),
    Snapshot(usize),
    Invoke,
    Calls,
    Execute(bool),
    Clip(usize, Option<u32>, bool),
    Layer(usize, bool),
    Mix,
    Black,
    Show,
}

impl ShowNode {
    pub(crate) fn signals(&self) -> &[Id] {
        match self {
            Self::Invoke { signals, .. } => signals,
            Self::Mix(inputs) => inputs,
            _ => &[],
        }
    }
}

pub(crate) struct Row {
    pub(crate) head: Head,
    pub(crate) children: Box<[Id]>,
}

impl Row {
    #[cfg(test)]
    pub(crate) fn signals(&self) -> &[Id] {
        match self.head {
            Head::Invoke => &self.children[2..],
            Head::Mix => &self.children,
            _ => &[],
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
        let (i, _) = self.show.arg_lists.insert_full(args.into_boxed_slice());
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

    pub(crate) fn node(&self, id: Id) -> Row {
        match self.raw_node(id) {
            ShowNode::Lambda { env, .. } => Row {
                head: Head::Lambda(*env),
                children: Box::new([]),
            },
            ShowNode::BoundArguments {
                serial,
                arity,
                site,
            } => Row {
                head: Head::BoundArguments(*serial, *arity),
                children: Box::new([*site]),
            },
            ShowNode::Placement {
                target,
                pixel_count,
                duration_bits,
                kind,
            } => Row {
                head: Head::Placement(*target, *pixel_count, *duration_bits, *kind),
                children: Box::new([]),
            },
            ShowNode::Slots { dark, site, args } => Row {
                head: Head::Slots(*dark, *args),
                children: Box::new([*site]),
            },
            ShowNode::Timing(start, duration) => Row {
                head: Head::Timing(*start, *duration),
                children: Box::new([]),
            },
            ShowNode::Snapshot(index) => Row {
                head: Head::Snapshot(*index),
                children: Box::new([]),
            },
            ShowNode::Invoke {
                func,
                argv,
                signals,
            } => {
                let mut children = Vec::with_capacity(2 + signals.len());
                children.push(*func);
                children.push(*argv);
                children.extend_from_slice(signals);
                Row {
                    head: Head::Invoke,
                    children: children.into_boxed_slice(),
                }
            }
            ShowNode::Calls(calls) => Row {
                head: Head::Calls,
                children: calls.clone(),
            },
            ShowNode::Execute { local, .. } => Row {
                head: Head::Execute(*local),
                children: Box::new([]),
            },
            ShowNode::Clip {
                serial,
                event,
                voice,
                app,
                timing,
                held,
            } => {
                let mut children = Vec::with_capacity(2 + held.len());
                children.push(*app);
                children.push(*timing);
                children.extend_from_slice(held);
                Row {
                    head: Head::Clip(*serial, *event, *voice),
                    children: children.into_boxed_slice(),
                }
            }
            ShowNode::Layer {
                index,
                enabled,
                sites,
            } => Row {
                head: Head::Layer(*index, *enabled),
                children: sites.clone(),
            },
            ShowNode::Mix(inputs) => Row {
                head: Head::Mix,
                children: inputs.clone(),
            },
            ShowNode::Black => Row {
                head: Head::Black,
                children: Box::new([]),
            },
            ShowNode::Show {
                output,
                declarations,
            } => {
                let mut children = Vec::with_capacity(1 + declarations.len());
                children.push(*output);
                children.extend_from_slice(declarations);
                Row {
                    head: Head::Show,
                    children: children.into_boxed_slice(),
                }
            }
        }
    }
}
