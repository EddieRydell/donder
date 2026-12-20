//! Close open calls, then schedule substitutions on the original arguments.
//! The source show already contains all clip and signal bindings.
use crate::show::Head;
use crate::{Compiler, TargetError, show::Module};
use egg::Id;
use indexmap::IndexMap;
use std::collections::HashMap;

type Calls = (Vec<(Id, Id)>, HashMap<Id, (u128, usize)>);

impl Module {
    pub(crate) fn saturate(
        &mut self,
        root: Id,
        compiler: &mut Compiler,
        listing: Option<&mut String>,
    ) -> Result<(), TargetError> {
        assert_eq!(self.node(root).head, Head::Show);
        let output = self.node(root).children[0];
        self.graph.rebuild();
        let fusions = self.signals(output, &mut compiler.templates)?;
        self.commit_equations("signal-equations");
        let (sources, ticks) = self.close_clips(root, compiler)?;
        let projections = self.specialize(&mut compiler.templates, &ticks, fusions, listing);
        for (call, plain) in sources {
            self.equate(call, projections[&plain]);
        }
        self.commit_equations("partial-application");
        Ok(())
    }
    pub(crate) fn equate(&mut self, a: Id, b: Id) {
        self.equations.push((a, b))
    }
    fn commit_equations(&mut self, name: &'static str) {
        for (a, b) in self.equations.drain(..) {
            self.graph.union_trusted(a, b, name);
        }
        self.graph.rebuild();
    }

    fn close_clips(&mut self, root: Id, compiler: &mut Compiler) -> Result<Calls, TargetError> {
        let roots = self.node(root).children.clone();
        let mut calls = IndexMap::new();
        for &id in &roots[1..] {
            let Head::Clip(_, event, _) = self.node(id).head else {
                continue;
            };
            let call = self.node(id).children[0];
            let (_, ticks, count) = calls.entry(call).or_insert((event, 0u128, 0usize));
            *count += 1;
            *ticks += u128::from(self.timing(id).1.as_ticks());
        }
        let mut ticks = HashMap::<Id, (u128, usize)>::new();
        let mut sources = Vec::new();
        for (call, (event, duration, count)) in calls {
            let (key, values) = compiler
                .residual(self.application(call))
                .map_err(|e| e.at(event))?;
            let f = self.execute(compiler.templates.get(key).choices[0].clone());
            let args = self.arguments(f, self.domain(call), &values, None);
            let plain = self.add(Head::Apply, [f, args]);
            sources.push((call, plain));
            if !ticks.contains_key(&plain) {
                self.seeds.push((plain, key));
            }
            let item = ticks.entry(plain).or_default();
            item.0 += duration;
            item.1 += count;
        }

        Ok((sources, ticks))
    }
}
