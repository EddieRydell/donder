//! The complete ordering of whole-show compilation. After saturation the
//! e-graph is borrowed read-only until emission has consumed the winner.
use crate::{
    CompileError, Compiler,
    show::{Module, View},
};
use donder_runtime::{ShowBuilder, ShowMemory, SignalHandle};
use egg::Id;

/// Builder handles and live storage are indexed by logical IDs in the show.
#[derive(Default)]
pub(crate) struct Placement<'id> {
    pub(crate) targets: indexmap::IndexSet<donder_runtime::TargetHandle<'id>>,
    pub(crate) console: Option<Box<donder_runtime::ConsoleProgram>>,
    pub(crate) snapshots: Vec<(u16, u32)>,
    inputs: indexmap::IndexMap<u32, donder_language::Value>,
}
impl Placement<'_> {
    pub(crate) fn inputs(&mut self, words: &[crate::LiveWords]) -> Vec<crate::show::LiveInput> {
        words
            .iter()
            .map(|w| {
                w.fields(|word| {
                    self.inputs
                        .insert_full(word, donder_language::Value::Int(word as i32))
                        .0 as u32
                })
            })
            .collect()
    }
    /// Only the VM image and its exact cost need the physical binding.
    pub(crate) fn argument<'a>(
        &'a self,
        (param, value): (&'a donder_language::ir::Param, &'a donder_language::Value),
    ) -> (&'a donder_language::Type, &'a donder_language::Value) {
        let v = if param.domain == donder_language::ir::Domain::INPUT {
            let donder_language::Value::Int(id) = value else {
                unreachable!("live input ID")
            };
            &self.inputs[*id as usize]
        } else {
            value
        };
        (&param.ty, v)
    }
}
/// The show root and its immutable playback domain are one cost subject.
pub(crate) struct Show<'a, 'id> {
    pub(crate) module: &'a Module,
    pub(crate) placement: &'a Placement<'id>,
    pub(crate) root: Id,
    pub(crate) domain: donder_runtime::ShowDomain<'a, 'id>,
}

type Emission<'id> = (Option<SignalHandle<'id>>, ShowMemory);

impl Compiler {
    pub(crate) fn realize<'id>(
        &mut self,
        mut module: Module,
        placement: Placement<'id>,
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
            placement: &placement,
        }
        .costs(&self.target)?;
        let plan = self.select(&costs, placement.console.is_none(), listing.as_deref_mut());
        if let Some(text) = listing {
            if let Some(console) = &placement.console {
                use std::fmt::Write;
                let _ = writeln!(text, "{console:#?}");
            }
            View {
                module: &module,
                selected: &plan.picks,
            }
            .listing(root, text);
        }
        let signal = module.place(root, &plan.picks, builder, placement);
        Ok((
            signal,
            ShowMemory {
                image: plan.cost.image,
                workspace: plan.cost.workspace,
            },
        ))
    }
}
