//! Whole-show compilation. After saturation, extraction and emission
//! read the same frozen classes.
use crate::show::Id;
use crate::{Compiler, TargetError};
use donder_runtime::builder::{ShowBuilder, ShowMemory, SignalHandle};

/// Builder handles and live storage are indexed by logical IDs in the show.
#[derive(Default)]
pub(crate) struct Placement<'id> {
    pub(crate) targets: indexmap::IndexSet<donder_runtime::builder::TargetHandle<'id>>,
    pub(crate) console: Option<Box<donder_runtime::builder::ConsoleProgram>>,
    pub(crate) snapshots: Vec<(u16, u32)>,
    inputs: indexmap::IndexMap<u32, donder_language::values::Value>,
}
impl Placement<'_> {
    pub(crate) fn inputs(&mut self, words: &[crate::LiveWords]) -> Vec<crate::show::LiveInput> {
        words
            .iter()
            .map(|w| {
                w.fields(|word| {
                    self.inputs
                        .insert_full(word, donder_language::values::Value::Int(word as i32))
                        .0 as u32
                })
            })
            .collect()
    }
    /// Only the VM image and its exact cost need the physical binding.
    pub(crate) fn argument<'a>(
        &'a self,
        (param, value): (
            &'a donder_language::ir::Param,
            &'a donder_language::values::Value,
        ),
    ) -> (
        &'a donder_language::values::Type,
        &'a donder_language::values::Value,
    ) {
        let v = if param.domain == donder_language::ir::Domain::INPUT {
            let donder_language::values::Value::Int(id) = value else {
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
    pub(crate) compiler: &'a Compiler,
    pub(crate) placement: &'a Placement<'id>,
    pub(crate) root: Id,
    pub(crate) domain: donder_runtime::builder::ShowDomain<'a, 'id>,
}

type Emission<'id> = (Option<SignalHandle<'id>>, ShowMemory);

impl Compiler {
    pub(crate) fn realize<'id>(
        &mut self,
        placement: Placement<'id>,
        root: Id,
        builder: &mut ShowBuilder<'id>,
        mut listing: Option<&mut String>,
    ) -> Result<Emission<'id>, TargetError> {
        let domain = builder.domain();
        self.saturate(listing.as_deref_mut());
        self.db.release_scratch();
        let score = self.extract(root)?;
        let memory = Show {
            compiler: self,
            root,
            domain,
            placement: &placement,
        }
        .admit(&self.target)?;
        if let Some(text) = listing {
            use std::fmt::Write;
            let _ = writeln!(text, "selected additive score {score}");
            if let Some(console) = &placement.console {
                let _ = writeln!(text, "{console:#?}");
            }
            self.listing(root, text);
        }
        let signal = self.place(root, builder, placement);
        Ok((signal, memory))
    }
}
