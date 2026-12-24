//! Close open calls, then schedule substitutions on the original arguments.
//! The source show already contains all clip and signal bindings.
use crate::show::Id;
use crate::show::{Equation, Head};
use crate::{Compiler, TargetError, show::Module};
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
        crate::optimize::directed::prepare();
        let fusions = self.signals(output, &mut compiler.templates)?;
        let (sources, ticks) = self.close_clips(root, compiler)?;
        self.specialize(&mut compiler.templates, &ticks, fusions, listing);
        self.equations.extend(
            sources
                .into_iter()
                .map(|(call, plain)| Equation::Closed(call, plain)),
        );
        // The matching domain for every phase is the original environment.
        // All equations are now available. Close the show to a fixed point
        // before exposing any classes to extraction.
        self.graph.rebuild(&std::mem::take(&mut self.equations));
        Ok(())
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
        let residuals = compiler.residuals(
            calls
                .iter()
                .map(|(&call, &(event, ..))| (self.application(call), event)),
        )?;
        for ((call, (_, duration, count)), (key, values)) in calls.into_iter().zip(residuals) {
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
