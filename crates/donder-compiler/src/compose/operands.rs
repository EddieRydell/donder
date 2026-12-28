//! Supply the show DAG constructors with checked calls and external addresses.
use crate::show::{Binding, Id, PendingCall, ShowNode, Site};
use donder_language::surface::DeclarationKind;

impl crate::Compiler {
    pub(crate) fn apply(&mut self, b: Binding<'_>, target: Option<u32>, inputs: Vec<Id>) -> Id {
        let call = b.invocation;
        let d = call.definition();
        let kind = d.kind();
        let site = self.add_node(ShowNode::Placement {
            target,
            pixel_count: b.constants.pixel_count,
            duration_bits: b.constants.duration_seconds.map(f32::to_bits),
            kind,
        });
        let arity = call.params().values().len() as u32;
        let (_, local_env, raw_inputs) = self.db.arena_definition(&d);
        let serial = self.node_count() as u64;
        let f = self.add_node(ShowNode::Lambda {
            root: None,
            env: local_env,
            ports: raw_inputs,
        });
        let args = self.add_node(ShowNode::BoundArguments {
            serial,
            arity,
            site,
        });
        let id = self.add_node(ShowNode::Invoke {
            func: f,
            argv: args,
            signals: inputs.into_boxed_slice(),
        });
        if kind == DeclarationKind::Effect {
            // Package effect calls immediately so thousands of clip `BoundCall`s
            // and `NormalizeCtx` maps are never retained across the show.
            let pkg = self.db.package_effect(b);
            let lam = self.add_node(ShowNode::Lambda {
                root: Some(pkg.root),
                env: pkg.env,
                ports: pkg.arity,
            });
            let arg_id = self.intern_bound_args(pkg.values);
            let slots = self.add_node(ShowNode::Slots {
                dark: None,
                black_ports: Box::new([]),
                finite_nonneg: true,
                site,
                args: arg_id,
            });
            let closed = self.add_node(ShowNode::Invoke {
                func: lam,
                argv: slots,
                signals: Box::new([]),
            });
            self.show.close_calls.push((id, closed));
        } else {
            let bound = self.db.bind_call(b, &[]);
            self.show
                .pending_calls
                .insert(id, PendingCall { call: bound, site });
        }
        id
    }

    pub(crate) fn clip(&mut self, b: Binding<'_>, site: Site) -> Id {
        let app = self.apply(b, Some(site.target), vec![]);
        let time = self.add_node(ShowNode::Timing(
            site.start.as_ticks(),
            site.duration.as_ticks(),
        ));
        let held: Box<[Id]> = site
            .snapshots
            .into_iter()
            .map(|i| self.add_node(ShowNode::Snapshot(i)))
            .collect();
        let serial = self.node_count();
        self.add_node(ShowNode::Clip {
            serial,
            event: site.id,
            voice: site.voice,
            app,
            timing: time,
            held,
        })
    }

    pub(crate) fn layer(
        &mut self,
        index: usize,
        enabled: bool,
        sites: impl IntoIterator<Item = Id>,
    ) -> Id {
        self.add_node(ShowNode::Layer {
            index,
            enabled,
            sites: sites.into_iter().collect(),
        })
    }

    pub(crate) fn root(&mut self, output: Id, declarations: impl IntoIterator<Item = Id>) -> Id {
        self.add_node(ShowNode::Show {
            output,
            declarations: declarations.into_iter().collect(),
        })
    }
}
