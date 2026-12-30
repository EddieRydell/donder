//! Translate the checked signal order to shared applications. The placement
//! allocates VM words only after the logical control map is fixed.
use crate::{
    Compiler, LiveWords, ProgramConstants, TargetError,
    gpu::PreparedGpuShow,
    show::{Binding, Id, ShowNode, Site},
    vm::pipeline::Placement,
};
use donder_language::{
    surface::show::{CheckedShow, Driver, Signal},
    time::sample_duration_seconds_f32,
};
use donder_runtime::builder::{ConsoleProgram, LiveStore, ShowBuilder};
use donder_runtime::{GpuShowData, PreparedShow};

impl Compiler {
    pub fn compile(&mut self, show: CheckedShow<'_>) -> Result<PreparedShow, TargetError> {
        self.db.profile = crate::TargetProfile::CpuVm;
        self.build(show, None)
    }

    #[cfg(any(test, feature = "tooling"))]
    pub fn compile_with_listing(
        &mut self,
        show: CheckedShow<'_>,
    ) -> Result<(PreparedShow, String), TargetError> {
        self.db.profile = crate::TargetProfile::CpuVm;
        let mut listing = String::new();
        let prepared = self.build(show, Some(&mut listing))?;
        Ok((prepared, listing))
    }

    pub(crate) fn build(
        &mut self,
        show: CheckedShow<'_>,
        listing: Option<&mut String>,
    ) -> Result<PreparedShow, TargetError> {
        let (show, timing, output) = show.into_parts();
        let duration = sample_duration_seconds_f32(timing.duration());
        let mut prediction = donder_runtime::builder::ShowMemory::default();
        let result = PreparedShow::try_build(timing, |builder| {
            let (placement, root) = self.populate_show(show, output, duration, builder);
            let (signal, memory) = self.realize(placement, root, builder, listing)?;
            prediction = memory;
            Ok(signal)
        });
        self.finish();
        if let Ok(show) = &result {
            assert_eq!(prediction.image, show.image_bytes());
            assert_eq!(prediction.workspace, show.workspace_bytes());
        }
        result
    }

    pub(crate) fn build_gpu(
        &mut self,
        show: CheckedShow<'_>,
    ) -> Result<PreparedGpuShow, TargetError> {
        self.db.profile = crate::TargetProfile::GpuWgsl;
        let (show, timing, output) = show.into_parts();
        let duration = sample_duration_seconds_f32(timing.duration());
        let mut gpu_programs = Vec::new();
        let result = GpuShowData::try_build(timing, |builder| {
            let (placement, root) = self.populate_show(show, output, duration, builder);
            let (signal, programs) = self.realize_gpu(placement, root, builder)?;
            gpu_programs = programs;
            Ok(signal)
        });
        self.finish();
        result.map(|data| PreparedGpuShow {
            data,
            programs: gpu_programs.into_boxed_slice(),
        })
    }

    fn populate_show<'id>(
        &mut self,
        show: donder_language::surface::show::ShowBuilder<'_>,
        output: usize,
        duration: f32,
        builder: &mut ShowBuilder<'id>,
    ) -> (Placement<'id>, Id) {
        let mut placement = Placement::default();
        for (id, geometry) in show.fixtures {
            builder.fixture(id, geometry)
        }
        let targets = show
            .targets
            .iter()
            .map(|target| placement.targets.insert_full(builder.target(target)).0 as u32)
            .collect::<Vec<_>>();
        let mut store = LiveStore::default();
        let mut words = Vec::new();
        if let Some(live) = &show.live {
            for &rest in &live.rest {
                words.push(store.automation(rest).1)
            }
        }
        let mut drivers = |live: Vec<Driver>, placement: &mut Placement<'_>| {
            let mut snapshots = Vec::new();
            let bindings = live
                .into_iter()
                .map(|driver| match driver {
                    Driver::Marks => LiveWords {
                        value: 0,
                        snapshot: None,
                    },
                    Driver::Scalar {
                        automation,
                        snapshot,
                    } => LiveWords {
                        value: words[usize::from(automation)],
                        snapshot: snapshot.then(|| {
                            let word = store.snapshot();
                            snapshots.push(placement.snapshots.len());
                            placement.snapshots.push((automation, word));
                            word
                        }),
                    },
                })
                .collect::<Vec<_>>();
            (placement.inputs(&bindings), snapshots)
        };
        let mut clips = Vec::new();
        for clip in show.clips {
            let (live, snapshots) = drivers(clip.live, &mut placement);
            clips.push(self.clip(
                Binding {
                    invocation: clip.invocation,
                    live,
                    constants: ProgramConstants {
                        pixel_count: clip.count,
                        duration_seconds: clip.fixed.map(sample_duration_seconds_f32),
                    },
                },
                Site {
                    id: clip.id,
                    voice: clip.id.is_none(),
                    duration: clip.duration,
                    start: clip.start,
                    target: targets[clip.target],
                    snapshots,
                },
            ));
        }
        let mut signals = Vec::new();
        let mut layers = Vec::new();
        for signal in show.signals {
            let id = match signal {
                Signal::Black => self.add_node(ShowNode::Black),
                Signal::Mix(inputs) => {
                    let xs: Box<[_]> = inputs.into_iter().map(|i| signals[i]).collect();
                    self.add_node(ShowNode::Mix(xs))
                }
                Signal::Layer(index, enabled, sites) => {
                    let id = self.layer(index, enabled, sites.into_iter().map(|i| clips[i]));
                    layers.push(id);
                    id
                }
                Signal::Operator(invocation, sources, inputs) => self.apply(
                    Binding {
                        invocation,
                        live: drivers(sources, &mut placement).0,
                        constants: ProgramConstants {
                            pixel_count: None,
                            duration_seconds: Some(duration),
                        },
                    },
                    None,
                    inputs.into_iter().map(|i| signals[i]).collect(),
                ),
            };
            signals.push(id);
        }
        let root = self.root(signals[output], layers.into_iter().chain(clips));
        placement.console = show.live.map(|live| {
            Box::new(ConsoleProgram {
                live: store,
                routing: live.routing,
            })
        });
        for out in show.outputs {
            let port = builder.port(out.controller, out.port);
            let mut cursor = 0;
            for route in out.routes {
                let target = builder.target(&route.target);
                builder.padding(port, route.start - cursor);
                let count = builder.route(
                    port,
                    target,
                    route.encoding,
                    route.lookup,
                    route.dither,
                    route.reverse,
                );
                cursor = route.start + count * route.encoding.channel_count();
            }
            builder.padding(port, out.width - cursor);
        }
        (placement, root)
    }
}
