//! Rewrites on closed applications. Signal use counts range over the
//! reachable output, never the unused declarations of the show.
use crate::Residual;
use crate::cache::Templates;
use crate::optimize::directed::{Fact, Plan};
use crate::show::Id;
use crate::show::Module;
use crate::show::{Equation, Head};
use donder_language::values::Color;
use std::collections::HashMap;

impl Module {
    pub(crate) fn signals(
        &mut self,
        output: Id,
        templates: &mut Templates,
    ) -> Result<usize, crate::TargetError> {
        let black = self.add(Head::Black, []);
        let order = crate::show::View {
            module: self,
            selected: &HashMap::new(),
        }
        .uses(output);
        let mut fusions = 0;
        let consumers: HashMap<_, _> = order.iter().copied().collect();
        let mut exclusive = std::collections::HashSet::new();
        let mut bodies = HashMap::<Id, Residual>::new();
        let mut rewritten = HashMap::new();
        for (id, _) in order {
            let e = self.node(id);
            let mut inputs: Vec<_> = e.signals().iter().map(|child| rewritten[child]).collect();
            let result = match e.head {
                Head::Black => black,
                Head::Layer(_, enabled) => {
                    let fact = Fact::Layer {
                        enabled,
                        empty: e.children.is_empty(),
                    };
                    match fact.plan() {
                        Plan::Black => black,
                        Plan::Keep => id,
                        _ => unreachable!("signal layer"),
                    }
                }
                Head::Mix => inputs.into_iter().fold(black, |a, b| {
                    let fact = Fact::SignalMix {
                        empty: a == black,
                        black: b == black,
                    };
                    match fact.plan() {
                        Plan::A => a,
                        Plan::B => b,
                        Plan::Combine => self.add(Head::Mix, [a, b]),
                        _ => unreachable!("signal mix"),
                    }
                }),
                Head::Apply => {
                    let call = self.application(id);
                    let mut body = call.reduce()?;
                    let domain = self.domain(id);
                    let error = |e| crate::TargetError::limit(&call.definition, e);
                    for port in (0..inputs.len()).rev() {
                        if matches!(
                            *(Fact::SignalPort {
                                black: inputs[port] == black
                            })
                            .plan(),
                            Plan::Black
                        ) {
                            inputs.remove(port);
                            body = body.black_input(port);
                        }
                    }
                    body = body.canonicalize_inputs(&mut inputs);
                    let direct = body.direct_input();
                    let result = Fact::CallResult {
                        direct: direct.is_some(),
                        black: body.fixed_color() == Some(Color::BLACK),
                    };
                    match (result.plan(), direct) {
                        (Plan::Port, Some(port)) => inputs[port],
                        (Plan::Black, _) => black,
                        (Plan::Close, _) => {
                            let mut app = self
                                .close(domain, &body, &inputs, templates)
                                .map_err(error)?;
                            // Only inline a use that actually removes the producer.
                            // A hit through an identity may have additional users.
                            let mut port = 0;
                            while port < inputs.len() {
                                let source = inputs[port];
                                let upstream = bodies.get(&source);
                                let fusion = Fact::Fusion {
                                    budget: fusions < 4,
                                    producer: upstream.is_some(),
                                    exclusive: exclusive.contains(&source),
                                };
                                if matches!(*fusion.plan(), Plan::Inline)
                                    && let Some(upstream) = upstream
                                    && let Some(fused) = body.fuse(port as u32, upstream)
                                {
                                    let mut args = inputs.clone();
                                    args.remove(port);
                                    args.extend_from_slice(self.node(source).signals());
                                    let fused = fused.canonicalize_inputs(&mut args);
                                    let other = self
                                        .close(domain, &fused, &args, templates)
                                        .map_err(error)?;
                                    self.equations.push(Equation::Fusion(app, other));
                                    fusions += 1;
                                    body = fused;
                                    inputs = args;
                                    app = other;
                                    continue;
                                }
                                port += 1;
                            }
                            if consumers[&id] == 1 {
                                exclusive.insert(app);
                            }
                            bodies.insert(app, body);
                            app
                        }
                        _ => unreachable!("application result"),
                    }
                }
                _ => unreachable!("signal expression"),
            };
            if result != id {
                if consumers[&id] != 1 {
                    exclusive.remove(&result);
                }
                self.equations.push(Equation::Signal(id, result));
            }
            rewritten.insert(id, result);
        }
        Ok(fusions)
    }

    fn close(
        &mut self,
        domain: Id,
        body: &Residual,
        inputs: &[Id],
        templates: &mut Templates,
    ) -> Result<Id, crate::LowerError> {
        let (key, values) = templates.intern(body)?;
        let f = self.execute(templates.get(key).choices[0].clone());
        let args = self.arguments(f, domain, &values, body.black_input_color());
        let app = self.add(
            Head::Apply,
            [f, args]
                .into_iter()
                .chain(inputs.iter().copied())
                .collect::<Vec<_>>(),
        );
        self.seeds.push((app, key));
        Ok(app)
    }
}
