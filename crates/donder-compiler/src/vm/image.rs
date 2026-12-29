//! Place the selected closed expressions. Only selected Execute nodes
//! reach the binary encoder. IDs for clips and voices are issued in order.
use crate::show::{Id, ShowNode};
use donder_language::values::Color;
use donder_runtime::builder::{ShowBuilder, SignalHandle};
use std::collections::HashMap;

impl crate::Compiler {
    pub(crate) fn bind<'id>(
        &self,
        id: Id,
        placement: &crate::vm::pipeline::Placement<'id>,
        builder: &mut ShowBuilder<'id>,
    ) -> (donder_runtime::builder::BindingHandle<'id>, Option<Color>) {
        let ShowNode::Invoke { func: f, .. } = *self.raw_node(id) else {
            unreachable!("expected Invoke")
        };
        let (black, params) = self.slot_constants(id);
        let function = &self.show.functions[&f];
        let demand = function.cost().program(function.slots.inputs as usize);
        (
            builder.bind_ir(
                usize::from(f),
                demand,
                function
                    .slots
                    .params
                    .iter()
                    .zip(params.iter().map(|c| &c.value))
                    .map(|p| placement.argument(p)),
                || function.program().clone(),
            ),
            black,
        )
    }
}

impl crate::Compiler {
    pub(crate) fn place<'id>(
        &self,
        root: Id,
        builder: &mut ShowBuilder<'id>,
        placement: crate::vm::pipeline::Placement<'id>,
    ) -> Option<SignalHandle<'id>> {
        let ShowNode::Show {
            output: root_output,
            declarations,
        } = self.raw_node(root)
        else {
            unreachable!("expected Show root")
        };
        let output = self.chosen(*root_output);
        let mut handles = HashMap::new();
        for &id in declarations.iter() {
            let ShowNode::Clip {
                event,
                voice,
                app,
                held,
                ..
            } = self.raw_node(id)
            else {
                continue;
            };
            let (start, duration) = self.timing(id);
            let (program, _) = self.bind(self.chosen(*app), &placement, builder);
            let handle = builder.bound_clip(
                *event,
                program,
                start,
                duration,
                placement.targets[self.target(*app) as usize],
            );
            for &s in held.iter() {
                let ShowNode::Snapshot(index) = *self.raw_node(s) else {
                    unreachable!("snapshot")
                };
                let (automation, word) = placement.snapshots[index];
                builder.snapshot(handle, automation, word);
            }
            if *voice {
                builder.voice(handle);
            }
            handles.insert(id, handle);
        }
        let mut signals = HashMap::new();
        for (id, _) in self.uses(output) {
            let e = self.raw_node(id);
            let signal = match e {
                ShowNode::Invoke {
                    signals: inputs, ..
                } => {
                    let (program, black) = self.bind(id, &placement, builder);
                    let black_ports = self.slot_black_ports(id);
                    builder.bound_operator(program, black, black_ports, |i| {
                        signals[&self.chosen(inputs[i])]
                    })
                }
                ShowNode::Mix(inputs) => {
                    builder.mix(inputs.iter().map(|x| signals[&self.chosen(*x)]))
                }
                ShowNode::Layer { enabled, sites, .. } => {
                    builder.layer(*enabled, sites.iter().map(|x| handles[x]))
                }
                ShowNode::Black => continue,
                _ => unreachable!("non-signal at output"),
            };
            signals.insert(id, signal);
        }
        // Dormant layers still own clips and console state.
        for &id in declarations.iter() {
            if let ShowNode::Layer { enabled, sites, .. } = self.raw_node(id)
                && !signals.contains_key(&id)
            {
                builder.layer(*enabled, sites.iter().map(|x| handles[x]));
            }
        }
        if let Some(program) = placement.console {
            builder.install_console(*program);
        }
        signals.get(&output).copied()
    }

    fn bind_gpu<'id>(
        &mut self,
        id: Id,
        placement: &crate::vm::pipeline::Placement<'id>,
        builder: &mut ShowBuilder<'id>,
        programs: &mut indexmap::IndexMap<usize, crate::gpu::GpuProgram>,
    ) -> (donder_runtime::builder::BindingHandle<'id>, Option<Color>) {
        let ShowNode::Invoke { func: f, .. } = *self.raw_node(id) else {
            unreachable!("expected Invoke")
        };
        let fp = self.show.functions[&f].slots.fingerprint;
        let built = if let Some(cached) = self.db.wgsl_cache.get(&fp) {
            cached.clone()
        } else {
            let emitted = crate::gpu::emit_gpu_program(&self.show.functions[&f].slots);
            self.db.wgsl_cache.insert(fp, emitted.clone());
            emitted
        };
        let (black, params) = self.slot_constants(id);
        let function = &self.show.functions[&f];
        let prog_key = usize::from(f);
        programs
            .entry(prog_key)
            .or_insert_with(|| built.program.clone());
        let handle = builder.bind_gpu(
            prog_key,
            donder_runtime::builder::GpuProgramMeta {
                inputs: built.inputs,
                scans: built.scans,
                reads_target: built.reads_target,
                uses_spatial: built.uses_spatial,
                uses_structure: built.uses_structure,
                resources: &built.resources,
                enums: &built.enums,
            },
            function
                .slots
                .params
                .iter()
                .zip(params.iter().map(|c| &c.value))
                .map(|p| placement.argument(p)),
        );
        (handle, black)
    }

    pub(crate) fn place_gpu<'id>(
        &mut self,
        root: Id,
        builder: &mut ShowBuilder<'id>,
        placement: crate::vm::pipeline::Placement<'id>,
    ) -> (Option<SignalHandle<'id>>, Vec<crate::gpu::GpuProgram>) {
        let ShowNode::Show {
            output: root_output,
            declarations,
        } = self.raw_node(root).clone()
        else {
            unreachable!("expected Show root")
        };
        let output = self.chosen(root_output);
        let mut programs = indexmap::IndexMap::new();
        let mut handles = HashMap::new();
        for &id in declarations.iter() {
            let ShowNode::Clip {
                event,
                voice,
                app,
                held,
                ..
            } = self.raw_node(id).clone()
            else {
                continue;
            };
            let (start, duration) = self.timing(id);
            let chosen_app = self.chosen(app);
            let target_idx = self.target(app) as usize;
            let (program, _) = self.bind_gpu(chosen_app, &placement, builder, &mut programs);
            let handle = builder.bound_clip(
                event,
                program,
                start,
                duration,
                placement.targets[target_idx],
            );
            for &s in held.iter() {
                let ShowNode::Snapshot(index) = *self.raw_node(s) else {
                    unreachable!("snapshot")
                };
                let (automation, word) = placement.snapshots[index];
                builder.snapshot(handle, automation, word);
            }
            if voice {
                builder.voice(handle);
            }
            handles.insert(id, handle);
        }
        let mut signals = HashMap::new();
        let used: Vec<Id> = self.uses(output).into_iter().map(|(id, _)| id).collect();
        for id in used {
            let e = self.raw_node(id).clone();
            let signal = match e {
                ShowNode::Invoke {
                    signals: inputs, ..
                } => {
                    let (program, black) = self.bind_gpu(id, &placement, builder, &mut programs);
                    let black_ports = self.slot_black_ports(id);
                    builder.bound_operator(program, black, black_ports, |i| {
                        signals[&self.chosen(inputs[i])]
                    })
                }
                ShowNode::Mix(inputs) => {
                    builder.mix(inputs.iter().map(|x| signals[&self.chosen(*x)]))
                }
                ShowNode::Layer { enabled, sites, .. } => {
                    builder.layer(enabled, sites.iter().map(|x| handles[x]))
                }
                ShowNode::Black => continue,
                _ => unreachable!("non-signal at output"),
            };
            signals.insert(id, signal);
        }
        for &id in declarations.iter() {
            if let ShowNode::Layer { enabled, sites, .. } = self.raw_node(id)
                && !signals.contains_key(&id)
            {
                builder.layer(*enabled, sites.iter().map(|x| handles[x]));
            }
        }
        if let Some(program) = placement.console {
            builder.install_console(*program);
        }
        (
            signals.get(&output).copied(),
            programs.into_values().collect(),
        )
    }
}
