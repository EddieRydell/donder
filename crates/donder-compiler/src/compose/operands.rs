//! Supply the native constructors with checked calls and external addresses.
use crate::equations::checked;
use crate::show::{Binding, Id, PendingCall, Site, Table};
use donder_language::surface::DeclarationKind;
use egglog::prelude::*;

impl crate::Compiler {
    pub(crate) fn apply(&mut self, b: Binding<'_>, target: Option<u32>, inputs: Vec<Id>) -> Id {
        let call = b.invocation;
        let d = call.definition();
        let site = self.add(
            Table::Placement,
            (
                target.map_or(-1, i64::from),
                b.constants.pixel_count.map_or(i64::MIN, i64::from),
                b.constants
                    .duration_seconds
                    .map_or(-1, |d| i64::from(d.to_bits())),
                d.kind() == DeclarationKind::Effect,
            ),
        );
        let arity = call.params().values().len() as i64;
        let (local_env, raw_inputs) = self.db.local_env_for(&d);
        let bound = self.db.bind_call(b, &[]);
        let serial = self.show.pending_calls.len() as i64;
        let (absent, token) = checked(self.db.eg.update(|mut db| {
            let absent = db.add("Absent", egglog::RawValues(vec![]))?;
            let empty_vals = db.container_to_value(egglog::sort::VecContainer {
                do_rebuild: false,
                data: Vec::new(),
            });
            let frame = db.add("Actual", (empty_vals,))?;
            let token = db.add("Bound", (absent, local_env, serial, frame))?;
            Ok((absent, token))
        }));
        let f = self.add(Table::Lambda, (absent, local_env, i64::from(raw_inputs)));
        let args = self.add(Table::BoundArguments, (token, arity, self.term(site)));
        let signals = self.pack(inputs);
        let id = self.add(Table::Invoke, (self.term(f), self.term(args), signals));
        self.show
            .pending_calls
            .insert(id, PendingCall { call: bound, site });
        id
    }

    pub(crate) fn clip(&mut self, b: Binding<'_>, site: Site) -> Id {
        let app = self.apply(b, Some(site.target), vec![]);
        let time = self.add(
            Table::Timing,
            (
                i64::from(site.start.as_ticks()),
                i64::from(site.duration.as_ticks()),
            ),
        );
        let held = site
            .snapshots
            .into_iter()
            .map(|i| self.add(Table::Snapshot, (i as i64,)))
            .collect::<Vec<_>>();
        let held = self.pack(held);
        let serial = self.nodes().len() as i64;
        self.add(
            Table::Clip,
            (
                serial,
                site.id.map_or(-1, i64::from),
                site.voice,
                self.term(app),
                self.term(time),
                held,
            ),
        )
    }

    pub(crate) fn layer(
        &mut self,
        index: usize,
        enabled: bool,
        sites: impl IntoIterator<Item = Id>,
    ) -> Id {
        let sites = self.pack(sites);
        self.add(Table::Layer, (index as i64, enabled, sites))
    }

    pub(crate) fn root(&mut self, output: Id, declarations: impl IntoIterator<Item = Id>) -> Id {
        let declarations = self.pack(declarations);
        self.add(Table::Show, (self.term(output), declarations))
    }
}
