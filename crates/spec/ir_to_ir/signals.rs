//! Rewrites on closed applications. Signal use counts range over the
//! reachable output, never the unused declarations of the show.
use crate::Residual;
use crate::ir::Module;
use crate::ir_to_ir::Templates;
use donder_language::ir::Head;
use donder_runtime_types::Color;
use egg::Id;
use std::collections::HashMap;

impl Module<'_> {
    pub(crate) fn signals(
        &mut self,
        output: Id,
        templates: &mut Templates,
    ) -> Result<usize, crate::CompileError> {
        let black = self.add(Head::Black, []);
        let order = crate::ir::View {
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
                Head::Layer(_, enabled) if !enabled || e.children.is_empty() => black,
                Head::Layer(..) => id,
                Head::Mix => {
                    inputs.retain(|&x| x != black);
                    // A binary tree releases each accumulated input after
                    // its last reader. Never split a mix after extraction.
                    inputs
                        .into_iter()
                        .reduce(|a, b| self.add(Head::Mix, [a, b]))
                        .unwrap_or(black)
                }
                Head::Apply => {
                    let call = self.application(id);
                    let mut body = call.reduce()?;
                    let domain = self.domain(id);
                    let error = |e| crate::CompileError::limit(&call.definition, e);
                    for port in (0..inputs.len()).rev() {
                        if inputs[port] == black {
                            inputs.remove(port);
                            body = body.black_input(port);
                        }
                    }
                    body = body.canonicalize_inputs(&mut inputs);
                    if let Some(p) = body.direct_input() {
                        inputs[p]
                    } else if body.fixed_color() == Some(Color::BLACK) {
                        black
                    } else {
                        let mut app = self
                            .close(domain, &body, &inputs, templates)
                            .map_err(error)?;
                        // Only inline a use that actually removes the producer.
                        // A hit through an identity may have additional users.
                        let mut port = 0;
                        while port < inputs.len() {
                            let source = inputs[port];
                            if fusions < 4
                                && let Some(upstream) = bodies.get(&source)
                                && exclusive.contains(&source)
                                && let Some(fused) = body.fuse(port as u32, upstream)
                            {
                                let mut args = inputs.clone();
                                args.remove(port);
                                args.extend_from_slice(self.node(source).signals());
                                let fused = fused.canonicalize_inputs(&mut args);
                                let other = self
                                    .close(domain, &fused, &args, templates)
                                    .map_err(error)?;
                                self.equate(app, other);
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
                }
                _ => unreachable!("signal expression"),
            };
            if result != id {
                if consumers[&id] != 1 {
                    exclusive.remove(&result);
                }
                self.equate(id, result);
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
