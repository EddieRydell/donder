//! Check the exact image and workspace of the native selection against
//! the same builder and target that will encode the bytecode.
use crate::show::ShowNode;
#[cfg(test)]
use crate::{TargetError, VmTarget};
use donder_runtime::builder::ShowMemory;

impl crate::vm::pipeline::Show<'_, '_> {
    pub(crate) fn memory(&self) -> ShowMemory {
        let root = self.root;
        let domain = &self.domain;
        let compiler = self.compiler;
        let ShowNode::Show {
            output,
            declarations,
        } = self.compiler.raw_node(root)
        else {
            unreachable!("expected Show root")
        };
        let mut image = domain.cost();
        if let Some(console) = &self.placement.console {
            image.console(console);
        }
        let mut calls = Vec::new();
        for &id in declarations.iter() {
            match self.compiler.raw_node(id) {
                ShowNode::Clip {
                    event,
                    voice,
                    app: source,
                    held,
                    ..
                } => {
                    let target = self.placement.targets[compiler.target(*source) as usize];
                    image.clip(target, event.is_some(), *voice, held.len());
                    calls.push(compiler.binding_cost(
                        compiler.chosen(*source),
                        self.placement,
                        Some(target),
                        &mut image,
                    ));
                }
                ShowNode::Layer { sites, .. } => image.layer(sites.len()),
                _ => unreachable!("show declaration"),
            }
        }
        let fixed = compiler.signal_cost(*output, self.placement, &mut image);
        image.total(
            fixed.widths.iter().copied(),
            calls.into_iter().chain(fixed.bindings.iter().copied()),
        )
    }

    #[cfg(test)]
    pub(crate) fn admit(&self, target_model: &VmTarget) -> Result<ShowMemory, TargetError> {
        let memory = self.memory();
        if target_model
            .image_limit
            .is_some_and(|limit| memory.image > limit)
            || target_model
                .workspace_limit
                .is_some_and(|limit| memory.workspace > limit)
        {
            return Err(TargetError::capacity(target_model));
        }
        Ok(memory)
    }
}
