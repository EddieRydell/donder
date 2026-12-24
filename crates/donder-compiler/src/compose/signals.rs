//! Close only reachable operators. A producer can be inlined into a
//! single current-pixel read when doing so would remove the producer.
//! The two applications are alternatives in the same signal class.
use crate::cache::Templates;
use crate::compose::application::{Arguments, Bound};
use crate::optimize::Response;
use crate::show::{Head, Id, Module};
use std::collections::{HashMap, HashSet};

impl Module {
    pub(crate) fn signals(&mut self, output: Id, templates: &mut Templates) -> usize {
        let black = self.add(Head::Black, []);
        let order = crate::show::View {
            module: self,
            selected: &HashMap::new(),
        }
        .uses(output);
        let mut fusions = 0;
        let consumers: HashMap<_, _> = order.iter().copied().collect();
        let mut exclusive = HashSet::new();
        let mut bodies = HashMap::<Id, Bound>::new();
        let mut rewritten = HashMap::new();
        for (id, _) in order {
            let e = self.node(id);
            let mut inputs: Vec<_> = e.signals().iter().map(|child| rewritten[child]).collect();
            let result = match e.head {
                Head::Black => black,
                Head::Layer(..) => self.layer(id),
                Head::Mix => inputs.into_iter().fold(black, |a, b| self.combine(a, b)),
                Head::Apply => {
                    let call = self.application(id);
                    let mut body = templates.bind(&call, Arguments::new(&call, &[]));
                    let domain = self.domain(id);
                    for port in (0..inputs.len()).rev() {
                        if inputs[port] == black {
                            inputs.remove(port);
                            body = templates.db.black(&body, Some(port as u32));
                        }
                    }
                    body = templates.db.canonicalize(body, &mut inputs);
                    match templates.db.response(&body) {
                        Some(Response::Black) => black,
                        Some(Response::Input(i)) => inputs[i],
                        None => {
                            let mut app = self.close(domain, &body, &inputs, templates);
                            let mut port = 0;
                            while port < inputs.len() && fusions < 4 {
                                let source = inputs[port];
                                if exclusive.contains(&source)
                                    && let Some(upstream) = bodies.get(&source)
                                    && let Some(fused) =
                                        templates.db.fuse(&body, port as u32, upstream)
                                {
                                    inputs.remove(port);
                                    inputs.extend_from_slice(self.node(source).signals());
                                    body = templates.db.canonicalize(fused, &mut inputs);
                                    let other = self.close(domain, &body, &inputs, templates);
                                    self.equivalent(app, other);
                                    fusions += 1;
                                    app = other;
                                } else {
                                    port += 1;
                                }
                            }
                            if consumers[&id] == 1 {
                                exclusive.insert(app);
                            }
                            bodies.insert(app, body);
                            app
                        }
                    }
                }
                _ => unreachable!("signal expression"),
            };
            if result != id {
                if consumers[&id] != 1 {
                    exclusive.remove(&result);
                }
                self.equivalent(id, result);
            }
            rewritten.insert(id, result);
        }
        fusions
    }
    fn close(&mut self, domain: Id, body: &Bound, inputs: &[Id], templates: &mut Templates) -> Id {
        let (key, values) = templates.intern(body);
        let app = self.closure(key, domain, &values, templates.db.on_black(body), inputs);
        self.seeds.push((app, key));
        app
    }
}
