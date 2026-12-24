//! Egglog owns lexical terms through extraction. Only the selected
//! dependencies cross the boundary into the physical scheduler.
pub(crate) mod extract;
mod link;
pub(crate) use link::Response;
pub(crate) mod native;
mod prepare;
mod substitution;

use crate::{
    lower::{Body, Database},
    vm::Selection,
};
use donder_language::ir::Node;
pub(crate) use substitution::{Pattern, WIDTH};

impl Database {
    pub(crate) fn select(
        &mut self,
        jobs: &[(Body, Option<&[usize]>)],
    ) -> Vec<Vec<(Selection, Node)>> {
        let roots = jobs.iter().map(|(body, _)| body.root).collect::<Vec<_>>();
        let chosen = native::solve(&mut self.eg, &roots);
        native::alternatives(&mut self.eg, &chosen)
            .into_iter()
            .zip(jobs)
            .map(|(variants, &(body, slots))| {
                variants
                    .into_iter()
                    .map(|root| self.selected(Body { root, ..body }, slots))
                    .collect()
            })
            .collect()
    }

    #[cfg(any(test, feature = "tooling"))]
    pub(crate) fn implementations(
        &mut self,
        body: Body,
    ) -> Vec<donder_language::Shared<crate::vm::Choice>> {
        crate::vm::candidates::schedule(self.select(&[(body, None)]).into_iter().flatten())
    }
}
