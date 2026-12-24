//! Close open calls, then schedule substitutions on the original arguments.
//! The source show already contains all clip and signal bindings.
use crate::show::Id;
use crate::show::{Equation, Head};
use crate::{Compiler, TargetError, show::Module};
use egglog::util::IndexMap;

/// Total active ticks and multiplicity per closed application.
pub(super) type Calls = IndexMap<Id, (u128, usize)>;

impl Module {
    pub(crate) fn saturate(
        &mut self,
        root: Id,
        compiler: &mut Compiler,
        listing: Option<&mut String>,
    ) -> Result<(), TargetError> {
        assert_eq!(self.node(root).head, Head::Show);
        let output = self.node(root).children[0];
        let fusions = self.signals(output, &mut compiler.templates)?;
        let ticks = self.close_clips(root, compiler)?;
        self.specialize(&mut compiler.templates, &ticks, fusions, listing);
        // The matching domain for every phase is the original environment.
        // All equations are now available. Close the show to a fixed point
        // before exposing any classes to extraction.
        self.graph.rebuild(&std::mem::take(&mut self.equations));
        Ok(())
    }

    fn close_clips(&mut self, root: Id, compiler: &mut Compiler) -> Result<Calls, TargetError> {
        let roots = self.node(root).children.clone();
        let mut calls = IndexMap::default();
        for &id in &roots[1..] {
            let Head::Clip(_, event, _) = self.node(id).head else {
                continue;
            };
            let call = self.node(id).children[0];
            let (_, ticks, count) = calls.entry(call).or_insert((event, 0u128, 0usize));
            *count += 1;
            *ticks += u128::from(self.timing(id).1.as_ticks());
        }
        let mut ticks = Calls::default();
        let residuals = compiler.residuals(
            calls
                .iter()
                .map(|(&call, &(event, ..))| (self.application(call), event)),
        )?;
        for ((call, (_, duration, count)), (key, values)) in calls.into_iter().zip(residuals) {
            let plain = self.closure(
                compiler.templates.get(key),
                self.domain(call),
                &values,
                None,
                &[],
            );
            self.equations.push(Equation::Closed(call, plain));
            let item = ticks.entry(plain).or_insert_with(|| {
                self.seeds.push((plain, key));
                (0, 0)
            });
            item.0 += duration;
            item.1 += count;
        }

        Ok(ticks)
    }
}
