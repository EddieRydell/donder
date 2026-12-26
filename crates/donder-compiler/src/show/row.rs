//! Decode a single constructor row on demand. These records are never
//! stored. All dependencies refer to native terms via builder addresses.
use donder_language::surface::DeclarationKind;

use super::{Handle, Id};
use crate::Compiler;
use crate::equations::checked;
use egglog::{prelude::*, sort::VecContainer};

// The index stores only a table tag. Decode the payload at the point
// of use. Listings use the constructor names from the native schema.
macro_rules! tables {
    ($($t:ident $(($($field:ty),+))?),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(crate) enum Table { $($t),+ }
        impl Table {
            pub(super) fn name(self) -> &'static str {
                match self { $(Self::$t => stringify!($t)),+ }
            }
        }
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Head { $($t $(($($field),+))?),+ }
    }
}
tables!(
    Lambda(Handle),
    BoundArguments(Handle, u32),
    Placement(Option<u32>, Option<i32>, Option<u32>, DeclarationKind),
    Slots(Handle, Handle),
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
);

pub(crate) struct Row {
    pub(crate) head: Head,
    pub(crate) children: Box<[Id]>,
}

impl Row {
    pub(crate) fn signals(&self) -> &[Id] {
        match self.head {
            Head::Invoke => &self.children[2..],
            Head::Mix => &self.children,
            _ => &[],
        }
    }
}

impl Compiler {
    pub(crate) fn add(&mut self, table: Table, fields: impl egglog::IntoValues) -> Id {
        let t = checked(self.db.eg.update(|mut db| db.add(table.name(), fields)));
        self.index(t, table)
    }
    pub(crate) fn pack(&mut self, children: impl IntoIterator<Item = Id>) -> Handle {
        let data = children.into_iter().map(|id| self.term(id)).collect();
        self.db.eg.container_to_value(VecContainer {
            do_rebuild: true,
            data,
        })
    }
    pub(super) fn index(&mut self, t: Handle, table: Table) -> Id {
        let (i, _) = self.show.terms.insert_full(t, table);
        checked(self.db.eg.update(|mut db| db.set("number", (t,), i as i64)));
        Id(i)
    }
    pub(crate) fn id(&self, t: Handle) -> Id {
        Id(self
            .show
            .terms
            .get_index_of(&t)
            .unwrap_or_else(|| unreachable!("unknown show term")))
    }
    pub(crate) fn term(&self, id: Id) -> Handle {
        *self
            .show
            .terms
            .get_index(id.0)
            .unwrap_or_else(|| unreachable!("unknown show id"))
            .0
    }
    pub(super) fn fields(&self, t: Handle, table: Table) -> Vec<Handle> {
        let mut fields = None;
        self.db.eg.read(|db| {
            checked(db.enodes_for_eclass(table.name(), t, |row| {
                fields = Some(row.children.to_vec());
            }))
        });
        fields.unwrap_or_else(|| unreachable!("missing constructor {}", table.name()))
    }

    pub(crate) fn node(&self, id: Id) -> Row {
        let t = self.term(id);
        let table = self.show.terms[&t];
        let xs = self.fields(t, table);
        let db = &self.db.eg;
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
            Table::Lambda => Head::Lambda(xs[1]),
            Table::Placement => Head::Placement(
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
                Head::BoundArguments(xs[0], int(1) as u32)
            }
            Table::Slots => {
                args(1, 1, false);
                Head::Slots(xs[0], xs[2])
            }
            Table::Timing => Head::Timing(int(0) as u32, int(1) as u32),
            Table::Snapshot => Head::Snapshot(int(0) as usize),
            Table::Invoke => {
                args(0, 2, true);
                Head::Invoke
            }
            Table::Calls => {
                args(0, 0, true);
                Head::Calls
            }
            Table::Execute => Head::Execute(flag(4)),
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
        Row {
            head,
            children: children.into_boxed_slice(),
        }
    }
}
