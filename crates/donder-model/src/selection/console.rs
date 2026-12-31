//! Arming a console: its show, whose played clips each have a pool of dormant
//! voices with a live automation per voice for each parameter its copies take
//! from their presses, whose clips and operators read the live automations
//! its `Set` actions write, and whose events route to the actions that start
//! and stop them.
use super::stage::Clips;
use crate::{
    AcceptedClip, AcceptedShow, Action, AutomationTarget, ClipId, ClipUse, CompositionGraphNodeId,
    Console, ControlRef, LengthSource, LiveBinding, PlayLength, sample_duration,
};
use donder_language::routing::{
    ConsoleRouting, RoutedAction, RoutedClip, RoutedLength, RoutedOn, RoutedValue,
};
use donder_language::surface::show::Driver;
use donder_language::{
    AutomationMapping, AutomationSource, time::SampleDuration, time::SampleTime,
};
/// What routing a console's inputs needs before its show is built: the
/// controls it reads and the parameters its `Set`s write.
pub(crate) struct RoutingPlan<'a> {
    console: &'a Console,
    pub(crate) controls: Vec<ControlRef>,
    set: Vec<&'a AutomationTarget>,
    session: SampleDuration,
}

impl<'a> RoutingPlan<'a> {
    pub(crate) fn new(show: AcceptedShow<'a>) -> Self {
        let Some(console) = show.console() else {
            unreachable!("a console's show is the console");
        };
        let mut controls: Vec<ControlRef> = Vec::new();
        for control in console.inputs() {
            if !controls.contains(control) {
                controls.push(control.clone());
            }
        }
        Self {
            console,
            controls,
            set: console.set_targets(),
            session: show.timing().duration(),
        }
    }

    fn control(&self, control: &ControlRef) -> u16 {
        self.controls
            .iter()
            .position(|read| read == control)
            .unwrap_or_else(|| unreachable!("the controls list every control the console reads"))
            as u16
    }

    /// The length every copy of a clip plays, or a held copy plays before it
    /// repeats, when everything that starts it gives the same fixed one.
    pub(crate) fn fixed_length(&self, clip: ClipId) -> Option<SampleDuration> {
        let always = self
            .console
            .always
            .iter()
            .filter(|always| always.clip == clip)
            .map(|always| Some(sample_duration(&always.length)));
        let mut lengths = self
            .console
            .actions()
            .filter_map(|action| match action {
                Action::Play(play) if play.clip == clip => Some(play.length.fixed()),
                Action::Start { clip: id, length } | Action::Toggle { clip: id, length }
                    if *id == clip =>
                {
                    Some(Some(sample_duration(length)))
                }
                _ => None,
            })
            .chain(always);
        let first = lengths.next()??;
        lengths.all(|length| length == Some(first)).then_some(first)
    }
}

/// A live automation: its index and the first of its live store words.
type Automation = u16;

/// A console's live automations, issued while its show is built: one per set
/// parameter, and each played clip's voices with an automation per voice for
/// each of its played values.
pub(crate) struct Live<'p> {
    plan: &'p RoutingPlan<'p>,
    set: Vec<Automation>,
    store: Vec<f32>,
    next_voice: u16,
    played: Vec<(ClipId, Vec<u16>, Vec<Vec<u16>>)>,
}

impl<'p> Live<'p> {
    /// The set parameters' live automations, each resting where its control
    /// rests.
    pub(crate) fn new(plan: &'p RoutingPlan<'p>) -> Self {
        let mut store = Vec::new();
        let set = plan
            .set
            .iter()
            .map(|target| {
                let i = store.len() as u16;
                store.push(plan.console.rest(target));
                i
            })
            .collect();
        Self {
            plan,
            set,
            store,
            next_voice: 0,
            played: Vec::new(),
        }
    }

    pub(super) fn drivers(&self, clip: AcceptedClip<'_>, played: &[Automation]) -> Vec<Driver> {
        clip.live()
            .iter()
            .enumerate()
            .map(|(index, binding)| {
                let automation = match *binding {
                    LiveBinding::Set(set) => self.set[set],
                    LiveBinding::Played(value) => played[value],
                    LiveBinding::LiveMarks(_) => return Driver::Marks,
                };
                let snapshot = clip.invocation().automation().iter().any(|bound| {
                    matches!(bound.source,AutomationSource::Live(live) if usize::from(live)==index)
                        && matches!(bound.mapping, AutomationMapping::Float { .. })
                });
                Driver::Scalar {
                    automation,
                    snapshot,
                }
            })
            .collect()
    }
    pub(super) fn operator_drivers(
        &self,
        show: AcceptedShow<'_>,
        node: &CompositionGraphNodeId,
    ) -> Vec<Driver> {
        show.operator_automations(node)
            .iter()
            .map(|&set| Driver::Scalar {
                automation: self.set[set],
                snapshot: false,
            })
            .collect()
    }
    /// The dormant voices of a played clip: as many as its `Play` actions'
    /// most copies, or one held, each with its own played values.
    pub(crate) fn voices<'a>(
        &mut self,
        clips: &mut Clips<'_, 'a>,
        clip: AcceptedClip<'a>,
        fixed: Option<SampleDuration>,
        count: Option<i32>,
        target: usize,
        dropped: bool,
    ) {
        let authored = clip.clip();
        let copies = match self.plan.console.clip_use(authored.id) {
            ClipUse::Played(count) => count,
            ClipUse::Held => 1,
        };
        let mut voices = Vec::new();
        let mut values = Vec::new();
        for _ in 0..copies {
            let played = authored
                .played()
                .iter()
                .map(|_| {
                    let id = self.store.len() as u16;
                    self.store.push(0.0);
                    id
                })
                .collect::<Vec<_>>();
            voices.push(self.next_voice);
            self.next_voice += 1;
            clips.add(
                donder_language::surface::show::Clip {
                    invocation: clip.invocation(),
                    live: self.drivers(clip, &played),
                    id: None,
                    start: SampleTime::from_ticks(0),
                    duration: self.plan.session,
                    fixed,
                    count,
                    target,
                },
                (!dropped).then(|| clip.effect().layer.clone()),
            );
            values.push(played);
        }
        self.played.push((authored.id, voices, values));
    }

    /// Route the console's inputs to the voices, mark collections and live
    /// automations issued.
    pub(crate) fn program(self) -> donder_language::surface::show::Live {
        let plan = self.plan;
        let console = plan.console;
        let set_automations = self.set;
        let ids = self.played.iter().map(|(id, ..)| *id).collect::<Vec<_>>();
        let routed = self
            .played
            .into_iter()
            .map(|(id, voices, values)| {
                let Some(clip) = console.clip(id) else {
                    unreachable!("a played clip is the console's");
                };
                RoutedClip {
                    voices,
                    values: clip
                        .played()
                        .iter()
                        .enumerate()
                        .map(|(index, value)| RoutedValue {
                            source: value.from,
                            window: (value.window.low, value.window.high),
                            automations: values.iter().map(|values| values[index]).collect(),
                        })
                        .collect(),
                }
            })
            .collect();
        let clip = |id| {
            ids.iter()
                .position(|played| *played == id)
                .map(|index| index as u16)
        };
        let collection = |key: &crate::MarkCollectionId| {
            console
                .composition
                .marks
                .iter()
                .position(|marks| marks.id == *key)
                .unwrap_or_else(|| unreachable!("validation resolves mark collections"))
                as u16
        };
        let control = |control: &ControlRef| plan.control(control);
        let set = &plan.set;
        let automations = set_automations;
        let ons = console
            .events
            .iter()
            .map(|on| RoutedOn {
                control: control(&on.control),
                happening: on.happening,
                actions: on
                    .actions
                    .iter()
                    .filter_map(|action| {
                        Some(match action {
                            Action::Play(play) => RoutedAction::Play {
                                clip: clip(play.clip)?,
                                copies: u16::from(play.copies),
                                length: match &play.length {
                                    PlayLength::Fixed(duration) => {
                                        RoutedLength::Fixed(sample_duration(duration))
                                    }
                                    PlayLength::Scaled {
                                        by,
                                        shortest,
                                        longest,
                                    } => RoutedLength::Scaled {
                                        by: match by {
                                            LengthSource::Velocity => {
                                                donder_language::routing::LengthSource::Velocity
                                            }
                                            LengthSource::Axis(axis) => {
                                                donder_language::routing::LengthSource::Axis(
                                                    control(axis),
                                                )
                                            }
                                        },
                                        shortest: sample_duration(shortest),
                                        longest: sample_duration(longest),
                                    },
                                },
                            },
                            Action::Start { clip: id, length } => RoutedAction::Start {
                                clip: clip(*id)?,
                                length: sample_duration(length),
                            },
                            Action::Stop { clip: id } => RoutedAction::Stop { clip: clip(*id)? },
                            Action::Toggle { clip: id, length } => RoutedAction::Toggle {
                                clip: clip(*id)?,
                                length: sample_duration(length),
                            },
                            Action::Mark(key) => RoutedAction::Mark {
                                collection: collection(key),
                            },
                            Action::Set { target, window } => RoutedAction::Set {
                                automation: automations[set
                                    .iter()
                                    .position(|set| *set == target)
                                    .unwrap_or_else(|| {
                                        unreachable!("set targets list every action's target")
                                    })],
                                window: (window.low, window.high),
                            },
                        })
                    })
                    .collect(),
            })
            .collect();
        donder_language::surface::show::Live {
            rest: self.store,
            routing: ConsoleRouting {
                controls: plan.controls.len() as u16,
                collections: console.composition.marks.len() as u16,
                always: console
                    .always
                    .iter()
                    .filter_map(|always| {
                        Some((clip(always.clip)?, sample_duration(&always.length)))
                    })
                    .collect(),
                clips: routed,
                ons,
            },
        }
    }
}
