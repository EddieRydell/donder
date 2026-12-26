//! Check the exact image and workspace of the native selection against
//! the same builder and target that will encode the bytecode.
use crate::show::Head;
use crate::{TargetError, VmTarget};
use donder_runtime::builder::ShowMemory;

impl crate::vm::pipeline::Show<'_, '_> {
    pub(crate) fn admit(&self, target_model: &VmTarget) -> Result<ShowMemory, TargetError> {
        let root = self.root;
        let domain = &self.domain;
        let compiler = self.compiler;
        let roots = &compiler.node(root).children;
        let mut image = domain.cost();
        if let Some(console) = &self.placement.console {
            image.console(console);
        }
        let mut calls = Vec::new();
        for &id in &roots[1..] {
            let decl = compiler.node(id);
            match decl.head {
                Head::Clip(_, event, voice) => {
                    let source = decl.children[0];
                    let target = self.placement.targets[compiler.target(source) as usize];
                    image.clip(target, event.is_some(), voice, decl.children.len() - 2);
                    calls.push(compiler.binding_cost(
                        compiler.chosen(source),
                        self.placement,
                        Some(target),
                        &mut image,
                    ));
                }
                Head::Layer(..) => image.layer(decl.children.len()),
                _ => unreachable!("show declaration"),
            }
        }
        let fixed = compiler.signal_cost(roots[0], self.placement, &mut image);
        let memory = image.total(
            fixed.widths.iter().copied(),
            calls.into_iter().chain(fixed.bindings.iter().copied()),
        );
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
