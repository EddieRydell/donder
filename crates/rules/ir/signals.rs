//! Rewrites on closed applications. Signal use counts range over the
//! reachable output, never the unused declarations of the show.
use crate::Residual;
use crate::ir::{Expr, Module};
use crate::lower::Templates;
use donder_language::ir::Head;
use donder_runtime_types::Color;
use egg::Id;
use std::collections::HashMap;

impl Expr {
    pub(crate) fn signals(&self) -> &[Id] {
        match self.head {
            Head::Apply => &self.children[2..],
            Head::Mix => &self.children,
            _ => &[],
        }
    }
}

impl Module<'_> {
    pub(crate) fn uses(&self, output: Id) -> Vec<(Id, usize)> {
        // Rewriting can redirect an old edge to a newer representative.
        // Traverse the chosen DAG by edges, independent of insertion order.
        let mut stack = vec![(output, false)];
        let mut uses = HashMap::new();
        let mut result = Vec::new();
        while let Some((id, exit)) = stack.pop() {
            if exit {
                result.push(id);
                continue;
            }
            let count = uses.entry(id).or_insert(0);
            *count += 1;
            if *count > 1 {
                continue;
            }
            stack.push((id, true));
            stack.extend(
                self.node(id)
                    .signals()
                    .iter()
                    .rev()
                    .map(|&input| (self.chosen(input), false)),
            );
        }
        result.into_iter().map(|id| (id, uses[&id])).collect()
    }

    pub(crate) fn signals(
        &mut self,
        output: Id,
        templates: &mut Templates,
    ) -> Result<(), crate::CompileError> {
        let black = self.add(Head::Black, []);
        let order = self.uses(output);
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
                    // Preserve the black seed even with one remaining edge.
                    if inputs.is_empty() {
                        black
                    } else {
                        self.add(Head::Mix, inputs)
                    }
                }
                Head::Apply => {
                    let call = self.application(id);
                    let mut body = call.reduce()?;
                    let domain = self.domain(id);
                    let error = |e| crate::CompileError::limit(&call.definition, e);
                    for port in (0..inputs.len()).rev() {
                        if inputs[port] == black {
                            inputs.remove(port);
                            body = body.with_black_input(port);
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
                            if let Some(upstream) = bodies.get(&source)
                                && exclusive.contains(&source)
                                && let Some(fused) = body.fuse_input(port, upstream)
                            {
                                let mut args = inputs.clone();
                                args.remove(port);
                                args.extend_from_slice(self.node(source).signals());
                                let fused = fused.canonicalize_inputs(&mut args);
                                let other = self
                                    .close(domain, &fused, &args, templates)
                                    .map_err(error)?;
                                self.equate(app, other);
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
        Ok(())
    }

    fn close(
        &mut self,
        domain: Id,
        body: &Residual,
        inputs: &[Id],
        templates: &mut Templates,
    ) -> Result<Id, crate::LowerError> {
        let (key, values) = templates.intern(body)?;
        let f = self.execute(templates.get(key).base.clone());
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
