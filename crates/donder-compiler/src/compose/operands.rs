//! A checked invocation supplies the actual terms of an open definition.
//! Intern the checked arguments directly. Rewrites operate on whole calls and signal ports.
use crate::show::Head;
use crate::show::Id;
use crate::show::{Binding, Module, Site};
use donder_language::Shared;

impl Module {
    pub(crate) fn apply(&mut self, b: Binding<'_>, target: Option<u32>, inputs: Vec<Id>) -> Id {
        let call = b.invocation;
        let d = call.definition();
        let g = d.body().graph;
        let f = self.scope(
            crate::show::Scope::Source(d.clone()),
            g.params().len() as u32,
            g.inputs(),
        );
        self.definitions
            .entry(f)
            .or_insert_with(|| call.definition());
        let domain = self.add(
            Head::Domain(
                target,
                b.constants.pixel_count,
                b.constants.duration_seconds.map(f32::to_bits),
                d.kind(),
            ),
            [],
        );
        let arity = call.params().values().len() as u32;
        let index = self
            .calls
            .insert_full(Shared::new(crate::compose::application::Call::new(b)))
            .0;
        let args = self.add(Head::BoundArguments(index, arity), [domain]);
        self.add(
            Head::Apply,
            [f, args].into_iter().chain(inputs).collect::<Vec<_>>(),
        )
    }
    pub(crate) fn clip(&mut self, b: Binding<'_>, site: Site) -> Id {
        let app = self.apply(b, Some(site.target), vec![]);
        let time = self.add(
            Head::At(site.start.as_ticks(), site.duration.as_ticks()),
            [],
        );
        let children = [app, time]
            .into_iter()
            .chain(
                site.snapshots
                    .into_iter()
                    .map(|i| self.add(Head::Snapshot(i), [])),
            )
            .collect::<Vec<_>>();
        let serial = self.graph.nodes().len();
        self.add(Head::Clip(serial, site.id, site.voice), children)
    }
}

impl Module {
    pub(crate) fn application(&self, id: Id) -> Shared<crate::compose::application::Call> {
        let Head::BoundArguments(index, _) = self.node(self.node(id).children[1]).head else {
            unreachable!("expected checked arguments")
        };
        self.calls[index].clone()
    }
}
