//! A checked invocation supplies the actual terms of an open definition.
//! Keep every operand in the graph, including the clock of a curve.
use crate::ir::{Binding, Module, Site};
use donder_language::ir::Head;
use donder_runtime::TargetHandle;
use donder_runtime_types::{AutomationMapping as Map, AutomationSource as Source, Value};
use egg::Id;

impl<'id> Module<'id> {
    pub(crate) fn apply(
        &mut self,
        b: Binding<'_>,
        target: Option<TargetHandle<'id>>,
        inputs: Vec<Id>,
    ) -> Id {
        self.apply_with_params(b, target, inputs, &[])
    }
    pub(crate) fn apply_with_params(
        &mut self,
        b: Binding<'_>,
        target: Option<TargetHandle<'id>>,
        inputs: Vec<Id>,
        dynamic: &[usize],
    ) -> Id {
        let call = b.invocation;
        let body = call.body();
        let f = self.function(body.graph, body.root);
        self.definitions
            .entry(f)
            .or_insert_with(|| call.definition());
        let target = target.map(|t| self.targets.insert_full(t).0 as u32);
        let domain = self.add(
            Head::Domain(
                target,
                b.constants.pixel_count,
                b.constants.duration_seconds.map(f32::to_bits),
            ),
            [],
        );
        let mut args = vec![domain];
        for (i, v) in call.params().values().iter().enumerate() {
            let v = self.literal(v.clone());
            args.push(if dynamic.contains(&i) {
                self.add(Head::Dynamic, [v])
            } else {
                v
            });
        }
        for drive in call.automation() {
            let source = match &drive.source {
                Source::Own(curve) => {
                    let c = self.literal(Value::Curve(curve.clone()));
                    self.add(Head::OwnCurve, [c])
                }
                Source::Curve {
                    start,
                    duration,
                    curve,
                } => {
                    let c = self.literal(Value::Curve(curve.clone()));
                    self.add(Head::Window(start.as_ticks(), duration.as_ticks()), [c])
                }
                Source::Live(i) if drive.mapping == Map::LiveMarks => {
                    self.add(Head::LiveMarks(*i), [])
                }
                Source::Live(i) => {
                    let w = b.live[usize::from(*i)];
                    self.add(Head::Live(w.value, w.snapshot), [])
                }
            };
            let index = 1 + usize::from(drive.param_index);
            let mut children = vec![args[index], source];
            let head = match &drive.mapping {
                Map::Int { min, max } => {
                    children.extend([
                        self.literal(Value::Int(*min)),
                        self.literal(Value::Int(*max)),
                    ]);
                    Head::DriveInt
                }
                Map::Float { min, max } | Map::Curve { min, max } => {
                    children.extend([
                        self.literal(Value::Float(*min)),
                        self.literal(Value::Float(*max)),
                    ]);
                    if matches!(drive.mapping, Map::Float { .. }) {
                        Head::DriveFloat
                    } else {
                        Head::DriveCurve
                    }
                }
                Map::Enum { values } => {
                    children.extend(values.iter().map(|v| self.literal(Value::Enum(v.clone()))));
                    Head::DriveEnum
                }
                Map::Bool => Head::DriveBool,
                Map::LiveMarks => Head::DriveMarks,
            };
            args[index] = self.add(head, children);
        }
        let args = self.add(Head::Arguments, args);
        self.add(
            Head::Apply,
            [f, args].into_iter().chain(inputs).collect::<Vec<_>>(),
        )
    }
    pub(crate) fn clip(&mut self, b: Binding<'_>, site: Site<'id>) -> Id {
        let app = self.apply(b, Some(site.target), vec![]);
        let time = self.add(
            Head::At(site.start.as_ticks(), site.duration.as_ticks()),
            [],
        );
        let children = [app, time]
            .into_iter()
            .chain(
                site.snapshots
                    .into_iter()
                    .map(|(a, w)| self.add(Head::Snapshot(a, w), [])),
            )
            .collect::<Vec<_>>();
        self.add(
            Head::Clip(self.graph.nodes().len(), site.id, site.voice),
            children,
        )
    }
}
