//! The complete ordering of whole-show compilation. After saturation the
//! e-graph is borrowed read-only until emission has consumed the winner.
use crate::{
    CompileError, Compiler,
    ir::{Module, Show, View},
};
use donder_runtime::{ShowBuilder, ShowMemory, SignalHandle};
use egg::Id;

type Emission<'id> = (Option<SignalHandle<'id>>, ShowMemory);

impl Compiler {
    pub(crate) fn realize<'id>(
        &mut self,
        mut module: Module<'id>,
        root: Id,
        builder: &mut ShowBuilder<'id>,
        mut listing: Option<&mut String>,
    ) -> Result<Emission<'id>, CompileError> {
        let domain = builder.domain();
        module.saturate(root, self, listing.as_deref_mut())?;
        let costs = Show {
            module: &module,
            root,
            domain,
        }
        .costs()?;
        let plan = self.select(&costs, module.console.is_none(), listing.as_deref_mut());
        if let Some(text) = listing {
            View {
                module: &module,
                selected: &plan.picks,
            }
            .listing(root, text);
        }
        let signal = module.place(root, &plan.picks, builder);
        Ok((
            signal,
            ShowMemory {
                image: plan.cost.image,
                workspace: plan.cost.workspace,
            },
        ))
    }
}
