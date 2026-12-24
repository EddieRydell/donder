//! The show language. Scalar terms stay in the lexical scope of their definition.
use donder_language::surface::DeclarationKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Head {
    // Lexical scope and the arities of the argument and signal packs.
    Function(usize, u32, u32),
    // Literal IDs refer to the module's immutable constant pool.
    Literal(usize),
    BoundArguments(usize, u32),
    // Target relocation, known pixel count, duration in f32 bits.
    // The original declaration kind survives removal of signal inputs.
    Domain(Option<u32>, Option<i32>, Option<u32>, DeclarationKind),
    Slots(bool),
    At(u32, u32),
    Snapshot(usize),
    Apply,
    // A tuple of calls to the same function. One rewrite can choose a
    // shared specialization for the entire tuple. Each projection keeps
    // the caller's own arguments, target, placement and timing.
    Calls,
    Candidate(usize),
    Clip(usize, Option<u32>, bool),
    Layer(usize, bool),
    Mix,
    Black,
    Show,
}
use super::Id;
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Expr {
    pub(crate) head: Head,
    pub(crate) children: Box<[Id]>,
}

impl Expr {
    pub(crate) fn signals(&self) -> &[Id] {
        match self.head {
            Head::Apply => &self.children[2..],
            Head::Mix => &self.children,
            _ => &[],
        }
    }
}

use super::{Arena, Class};
use crate::equations::checked;
use egglog::{prelude::*, sort::VecContainer};

// The index remembers only which constructor table owns each ID.
// The fields and operands are read directly from that table.
macro_rules! tables {
    ($($t:ident),+) => {
        #[derive(Clone,Copy)]
        pub(super) enum Table{$($t),+}
        impl Table{
            fn name(self)->&'static str{match self{$(Self::$t=>stringify!($t)),+}}
        }
    }
}
tables!(
    Function,
    Literal,
    BoundArguments,
    Placement,
    Slots,
    At,
    Snapshot,
    Invoke,
    Calls,
    Execute,
    Clip,
    Layer,
    Mix,
    Black,
    Show
);

impl Arena {
    pub(super) fn add(&mut self, head: Head, children: &[Id]) -> Id {
        let terms = &self.terms;
        let at = |i: usize| {
            terms
                .get_index(children[i].0)
                .unwrap_or_else(|| unreachable!("unknown show operand"))
                .0
                .to_owned()
        };
        let pack = |db: &mut FullState<'_, '_>, start| {
            db.container_to_value(VecContainer {
                do_rebuild: true,
                data: (start..children.len()).map(at).collect(),
            })
        };
        let (t, table) = checked(self.engine.get_mut().update(|mut db| {
            use Head::*;
            macro_rules! add {
                ($tab:ident,$fields:expr) => {{
                    let args = $fields;
                    (db.add(stringify!($tab), args)?, Table::$tab)
                }};
            }
            let opt = |x: Option<u32>| x.map_or(-1, i64::from);
            Ok(match head {
                Function(id, n, p) => add!(Function, (id as i64, i64::from(n), i64::from(p))),
                Literal(id) => add!(Literal, (id as i64,)),
                Domain(target, count, duration, kind) => add!(
                    Placement,
                    (
                        opt(target),
                        count.map_or(i64::MIN, i64::from),
                        opt(duration),
                        kind == DeclarationKind::Effect
                    )
                ),
                BoundArguments(id, n) => add!(BoundArguments, (id as i64, i64::from(n), at(0))),
                Slots(black) => add!(Slots, (black, at(0), pack(&mut db, 1))),
                At(t, d) => add!(At, (i64::from(t), i64::from(d))),
                Snapshot(id) => add!(Snapshot, (id as i64,)),
                Apply => add!(Invoke, (at(0), at(1), pack(&mut db, 2))),
                Calls => add!(Calls, (pack(&mut db, 0),)),
                Candidate(id) => add!(Execute, (id as i64, at(0))),
                Clip(id, event, voice) => add!(
                    Clip,
                    (id as i64, opt(event), voice, at(0), at(1), pack(&mut db, 2))
                ),
                Layer(id, enabled) => add!(Layer, (id as i64, enabled, pack(&mut db, 0))),
                Mix => add!(Mix, (pack(&mut db, 0),)),
                Black => add!(Black, egglog::RawValues(vec![])),
                Show => add!(Show, (at(0), pack(&mut db, 1))),
            })
        }));
        self.index(t, table)
    }
    pub(super) fn index(&mut self, t: Class, table: Table) -> Id {
        let (index, previous) = self.terms.insert_full(t, table);
        let id = Id(index);
        if previous.is_none() {
            self.classes.push(id);
        }
        id
    }
    pub(super) fn id(&self, t: Class) -> Id {
        Id(self
            .terms
            .get_index_of(&t)
            .unwrap_or_else(|| unreachable!("unknown show term")))
    }
    pub(super) fn term(&self, id: Id) -> Class {
        *self
            .terms
            .get_index(id.0)
            .unwrap_or_else(|| unreachable!("unknown show id"))
            .0
    }
    pub(super) fn fields(&self, t: Class, table: Table) -> Vec<Class> {
        let mut fields = None;
        self.engine.borrow().read(|db| {
            checked(db.enodes_for_eclass(table.name(), t, |row| {
                fields = Some(row.children.to_vec());
            }))
        });
        fields.unwrap_or_else(|| unreachable!("missing constructor {}", table.name()))
    }

    pub(super) fn node(&self, id: Id) -> Expr {
        let t = self.term(id);
        let table = self.terms[&t];
        let xs = self.fields(t, table);
        let db = self.engine.borrow();
        let int = |i: usize| db.value_to_base::<i64>(xs[i]);
        let opt = |i: usize| u32::try_from(int(i)).ok();
        let flag = |i: usize| db.value_to_base::<bool>(xs[i]);
        let mut children = Vec::new();
        let mut args = |start: usize, count: usize, packed: bool| {
            children.extend(xs[start..start + count].iter().map(|&x| self.id(x)));
            if packed {
                let seq = db
                    .value_to_container::<VecContainer>(xs[start + count])
                    .unwrap_or_else(|| unreachable!("invalid show operands"));
                children.extend(seq.data.iter().map(|&x| self.id(x)));
            }
        };
        let head = match table {
            Table::Function => Head::Function(int(0) as usize, int(1) as u32, int(2) as u32),
            Table::Literal => Head::Literal(int(0) as usize),
            Table::Placement => Head::Domain(
                opt(0),
                i32::try_from(int(1)).ok(),
                opt(2),
                if flag(3) {
                    DeclarationKind::Effect
                } else {
                    DeclarationKind::Operator
                },
            ),
            Table::BoundArguments => {
                args(2, 1, false);
                Head::BoundArguments(int(0) as usize, int(1) as u32)
            }
            Table::Slots => {
                args(1, 1, true);
                Head::Slots(flag(0))
            }
            Table::At => Head::At(int(0) as u32, int(1) as u32),
            Table::Snapshot => Head::Snapshot(int(0) as usize),
            Table::Invoke => {
                args(0, 2, true);
                Head::Apply
            }
            Table::Calls => {
                args(0, 0, true);
                Head::Calls
            }
            Table::Execute => {
                args(1, 1, false);
                Head::Candidate(int(0) as usize)
            }
            Table::Clip => {
                args(3, 2, true);
                Head::Clip(int(0) as usize, opt(1), flag(2))
            }
            Table::Layer => {
                args(2, 0, true);
                Head::Layer(int(0) as usize, flag(1))
            }
            Table::Mix => {
                args(0, 0, true);
                Head::Mix
            }
            Table::Black => Head::Black,
            Table::Show => {
                args(0, 1, true);
                Head::Show
            }
        };
        Expr {
            head,
            children: children.into_boxed_slice(),
        }
    }
}
