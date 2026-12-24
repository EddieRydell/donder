//! Link open signal bodies in their shared egglog database. Only the
//! actual arguments and the external signal handles belong to the caller.
use super::native::{self, Datum, Term};
use crate::{
    compose::application::Bound,
    equations::checked,
    lower::{Body, Database},
};
use donder_language::values::{Color, Value as Lit};
use egglog::{prelude::*, sort::VecContainer};

fn ports(db: &mut FullState<'_, '_>, indices: impl Iterator<Item = i64>) -> Term {
    let data = indices.map(|i| db.base_to_value(i)).collect();
    db.container_to_value(VecContainer {
        do_rebuild: false,
        data,
    })
}
pub(crate) enum Response {
    Black,
    Input(usize),
}

struct Wire {
    env: i64,
    offset: i64,
    scope: i64,
    ports: Term,
    source: Term,
}

impl Database {
    pub(crate) fn response(&mut self, call: &Bound) -> Option<Response> {
        let f = self.observe(call);
        checked(
            self.eg
                .read(|db| db.lookup("response", (f, call.body.root))),
        )
        .map(|x| match self.eg.value_to_base::<i64>(x) {
            -1 => Response::Black,
            i => Response::Input(
                usize::try_from(i).unwrap_or_else(|_| unreachable!("negative signal index")),
            ),
        })
    }
    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn direct(&self, body: Body) -> Option<usize> {
        checked(self.eg.read(|db| db.lookup("direct", (body.root,))))
            .map(|v| self.eg.value_to_base::<i64>(v) as usize)
    }
    pub(crate) fn fixed_color(&mut self, call: &Bound) -> Option<Color> {
        let f = self.observe(call);
        match self.known(f, call.body.root)? {
            Lit::Color(c) => Some(c),
            _ => None,
        }
    }
    pub(crate) fn on_black(&mut self, call: &Bound) -> Option<Color> {
        if call.body.inputs == 0 {
            return self.fixed_color(call);
        }
        let dark = self.black(call, None);
        self.fixed_color(&dark)
    }

    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn finite_color(&mut self, call: &Bound) -> Option<Color> {
        if let Some(c) = self.fixed_color(call) {
            return Some(c);
        }
        let r = call.body.root;
        checked(self.eg.update(|mut db| db.add("FiniteSignals", (r,))));
        native::saturate(&mut self.eg, "port-uses");
        native::saturate(&mut self.eg, "layout");
        native::saturate(&mut self.eg, "ranges");
        native::saturate(&mut self.eg, "finite-result");
        checked(self.eg.read(|db| db.lookup("finite-black", (r,)))).map(|_| Color::BLACK)
    }
    fn wire(&mut self, call: &Bound, config: Wire) -> Term {
        let f = self.frames(std::slice::from_ref(call))[0];
        let Wire {
            env,
            offset,
            scope,
            ports,
            source,
        } = config;
        let p = checked(
            self.eg
                .update(|mut db| db.add("Wire", (env, offset, scope, ports, source, f))),
        );
        native::traverse::apply(&mut self.eg, "wire", p, &[call.body.root])[0]
    }
    fn linked(&mut self, root: Term, env: i64, inputs: u32, values: Vec<Lit>) -> Bound {
        let root = native::normalize(&mut self.eg, root, true);
        let mut call = Bound {
            body: Body { root, env, inputs },
            values,
        };
        self.prepare(std::slice::from_mut(&mut call));
        call
    }
    /// Supply black for one port, or for the whole input tuple.
    pub(crate) fn black(&mut self, call: &Bound, port: Option<u32>) -> Bound {
        let Body { env, inputs, .. } = call.body;
        assert!(port.is_none_or(|i| i < inputs));
        let (ps, source) = checked(self.eg.update(|mut db| {
            let ps = ports(
                &mut db,
                (0..inputs).map(|i| match port {
                    Some(j) if i < j => i64::from(i),
                    Some(j) if i > j => i64::from(i - 1),
                    _ => -1,
                }),
            );
            let value = db.base_to_value(Datum::new(Lit::Color(Color::BLACK)));
            Ok((ps, db.add("Const", (value,))?))
        }));
        let root = self.wire(
            call,
            Wire {
                env,
                offset: 0,
                scope: 0,
                ports: ps,
                source,
            },
        );
        self.linked(
            root,
            env,
            if port.is_some() { inputs - 1 } else { 0 },
            call.values.clone(),
        )
    }
    /// External signal IDs are meaningful only in this invocation.
    pub(crate) fn canonicalize<T: Copy + Eq>(&mut self, call: Bound, inputs: &mut Vec<T>) -> Bound {
        let Body {
            env,
            root,
            inputs: n,
        } = call.body;
        assert_eq!(n as usize, inputs.len());
        if inputs.is_empty() {
            return call;
        }
        let labels = inputs.iter().map(|v| {
            inputs
                .iter()
                .position(|x| x == v)
                .unwrap_or_else(|| unreachable!("own signal")) as i64
        });
        let xs = checked(self.eg.update(|mut db| {
            let xs = ports(&mut db, labels);
            db.add("Reach", (root, root))?;
            db.add("Wiring", (root, xs))?;
            Ok(xs)
        }));
        native::saturate(&mut self.eg, "reach");
        native::saturate(&mut self.eg, "port-uses");
        native::saturate(&mut self.eg, "layout");
        let column = |name| {
            checked(self.eg.read(|db| db.lookup(name, (root, xs))))
                .unwrap_or_else(|| unreachable!("complete wiring"))
        };
        let live = self
            .eg
            .value_to_container::<VecContainer>(column("live-ports"))
            .unwrap_or_else(|| unreachable!("port vector"));
        if live.data.len() == inputs.len() {
            return call;
        }
        let ps = column("port-numbers");
        *inputs = live
            .data
            .iter()
            .map(|&i| inputs[self.eg.value_to_base::<i64>(i) as usize])
            .collect();
        drop(live);
        let source = checked(
            self.eg
                .update(|mut db| db.add("Absent", egglog::RawValues(vec![]))),
        );
        let t = self.wire(
            &call,
            Wire {
                env,
                offset: 0,
                scope: 0,
                ports: ps,
                source,
            },
        );
        self.linked(t, env, inputs.len() as u32, call.values)
    }

    pub(crate) fn fuse(&mut self, call: &Bound, port: u32, upstream: &Bound) -> Option<Bound> {
        let r = call.body.root;
        checked(self.eg.update(|mut db| db.add("Reach", (r, r))));
        native::saturate(&mut self.eg, "reach");
        native::saturate(&mut self.eg, "port-uses");
        native::saturate(&mut self.eg, "layout");
        checked(
            self.eg
                .read(|db| db.lookup("inlineable", (r, i64::from(port)))),
        )?;
        let scope = native::read(&self.eg, "scope-offset", r);
        let mut params = self.params(call.body.env).to_vec();
        let offset = params.len() as i64;
        params.extend_from_slice(self.params(upstream.body.env));
        let env = self.convention(params);
        let count = call.body.inputs - 1;
        let inputs = count + upstream.body.inputs;
        let (inner, outer, absent) = checked(self.eg.update(|mut db| {
            let inner = ports(&mut db, (count..inputs).map(i64::from));
            let outer = ports(
                &mut db,
                (0..=count).map(|i| {
                    if i == port {
                        -1
                    } else {
                        i64::from(i - u32::from(i > port))
                    }
                }),
            );
            Ok((inner, outer, db.add("Absent", egglog::RawValues(vec![]))?))
        }));
        let source = self.wire(
            upstream,
            Wire {
                env,
                offset,
                scope,
                ports: inner,
                source: absent,
            },
        );
        let root = self.wire(
            call,
            Wire {
                env,
                offset: 0,
                scope: 0,
                ports: outer,
                source,
            },
        );
        let mut values = call.values.clone();
        values.extend_from_slice(&upstream.values);
        Some(self.linked(root, env, inputs, values))
    }
}
