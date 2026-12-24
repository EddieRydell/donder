//! Extract a single additive-cost show derivation. Resource judgments
//! remain exact and independent of the approximate score.
use crate::optimize::extract::{Demands, Selection};
use crate::show::{Head, Id};
use crate::{TargetError, VmTarget};
use donder_runtime::builder::ShowMemory;
use std::collections::HashMap;

pub(crate) struct Plan {
    pub(crate) score: u128,
    pub(crate) memory: ShowMemory,
    pub(crate) picks: HashMap<Id, Id>,
}

impl crate::vm::pipeline::Show<'_, '_> {
    pub(crate) fn plan(&self, target_model: &VmTarget) -> Result<Plan, TargetError> {
        let root = self.root;
        let domain = &self.domain;
        let module = self.module;
        let roots = &module.node(root).children;
        let mut image = domain.cost();
        if let Some(console) = &self.placement.console {
            image.console(console);
        }
        // Every projection retains its own demand. A tuple has a
        // single implementation choice shared by all of its projections.
        let mut demands = Demands::default();
        for &id in &roots[1..] {
            let decl = module.node(id);
            let event = match decl.head {
                Head::Clip(_, event, voice) => {
                    image.clip(
                        self.placement.targets[module.target(decl.children[0]) as usize],
                        event.is_some(),
                        voice,
                        decl.children.len() - 2,
                    );
                    event
                }
                Head::Layer(..) => {
                    image.layer(decl.children.len());
                    continue;
                }
                _ => unreachable!("show declaration"),
            };
            let call = decl.children[0];
            let (class, i) = module
                .projection(call)
                .unwrap_or_else(|| unreachable!("open clip"));
            demands
                .entry(class)
                .or_default()
                .entry(i)
                .or_insert((call, event));
        }
        let Selection { score, picks } = module.select_show(roots[0], &demands, target_model)?;
        // Exact VM memory only depends on the selected derivation.
        let mut bindings = HashMap::new();
        let mut calls = Vec::new();
        for (class, rows) in demands {
            let tuple = picks[&class];
            for (i, (call, _)) in rows {
                let target = self.placement.targets[module.target(call) as usize];
                let app = module.node(tuple).children[i];
                calls.push(*bindings.entry(app).or_insert_with(|| {
                    module.binding_cost(app, self.placement, Some(target), &mut image)
                }));
            }
        }
        let view = crate::show::View {
            module,
            selected: &picks,
        };
        let fixed = view.signal_cost(roots[0], self.placement, &mut image);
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
        Ok(Plan {
            score,
            memory,
            picks,
        })
    }
}
