//! Integrate the VM's black-frame flags over half-open active intervals.
//! A layer is active if it visits any live clip, irrespective of its color.
//! A non-skipped operator always clears the black flag. A known nonblack
//! result on black inputs also clears the flag, even on empty intervals.
use crate::show::Head;
use crate::{
    show::View,
    vm::cost::{Totals, Work},
};
use donder_language::{values::Color, vm::STRIP};
use donder_runtime::builder::ShowDomain;
use egg::Id;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Playback {
    pub work: Totals,
    pub ticks: HashMap<(Id, usize), u128>,
}

type Span = (u32, u32);
fn union(mut intervals: Vec<Span>) -> Vec<Span> {
    intervals.sort_unstable();
    let mut result = Vec::<Span>::new();
    for (start, end) in intervals {
        if let Some(last) = result.last_mut()
            && last.1 >= start
        {
            last.1 = last.1.max(end);
        } else if start < end {
            result.push((start, end))
        }
    }
    result
}

impl View<'_> {
    pub(super) fn playback(
        &self,
        output: Id,
        console: bool,
        domain: &ShowDomain<'_, '_>,
        prices: &mut HashMap<Id, Work>,
    ) -> Playback {
        let mut result = Playback::default();
        let duration = domain.duration_ticks().max(1);
        let ticks = u128::from(duration);
        let pixels = domain.pixels() as u64;
        let mut activity = HashMap::<Id, Vec<Span>>::new();
        for (id, _) in self.uses(self.chosen(output)) {
            let e = self.node(id);
            let mut work = Work {
                signal_visits: 1,
                ..Work::default()
            }
            .integrate(ticks);
            let mut active = union(
                e.signals()
                    .iter()
                    .flat_map(|&input| activity[&self.chosen(input)].iter().copied())
                    .collect(),
            );
            let live: u128 = active.iter().map(|(s, e)| u128::from(e - s)).sum();
            match e.head {
                Head::Layer(_, enabled) => {
                    work.layer_visits = ticks;
                    work.fills = ticks * u128::from(pixels);
                    let mut clips = Vec::new();
                    if enabled {
                        for &clip in &e.children {
                            let (start, length) = self.timing(clip);
                            // Console events can be retriggered at arbitrary times.
                            // Charge a potential activation over the live horizon.
                            let start = if console { 0 } else { start.as_ticks() };
                            let end = if console {
                                duration
                            } else {
                                start.saturating_add(length.as_ticks()).min(duration)
                            };
                            if start >= end {
                                continue;
                            }
                            let slot = self
                                .projection(self.node(clip).children[0])
                                .unwrap_or_else(|| unreachable!("open clip"));
                            let span = u128::from(end - start);
                            *result.ticks.entry(slot).or_default() += span;
                            work.clip_calls += span;
                            clips.push((start, end));
                        }
                    }
                    // Timeline::live visits every started clip up to its
                    // prefix maximum end, including intervening expired clips.
                    clips.sort_by_key(|p| p.0);
                    let mut latest = 0;
                    for &(s, e) in &clips {
                        latest = latest.max(e);
                        work.clip_checks += u128::from(latest - s);
                    }
                    active = union(clips);
                }
                Head::Mix => {
                    work.fills = ticks * u128::from(pixels);
                    work.mix_pixels = live * u128::from(pixels) * e.signals().len() as u128;
                }
                Head::Apply => {
                    let (black, _) = self.slots(id);
                    let calls = if black.is_some() { live } else { ticks };
                    if black != Some(Color::BLACK) {
                        active = vec![(0, duration)];
                    }
                    work.operator_calls = calls;
                    work.fills = (ticks - calls) * u128::from(pixels);
                    let f = e.children[0];
                    let cost = prices.entry(f).or_insert_with(|| {
                        let n = domain.pixels();
                        let strips = (0..n).step_by(STRIP).map(|i| crate::vm::cost::Strip {
                            lanes: STRIP.min(n - i),
                            new_target: i == 0,
                            geometry: STRIP.min(n - i),
                            ..Default::default()
                        });
                        self.graph.analysis.functions[&f].cost().estimate(strips)
                    });
                    work += cost.integrate(calls);
                }
                Head::Black => {
                    activity.insert(id, vec![]);
                    continue;
                }
                _ => unreachable!("non-signal at output"),
            }
            activity.insert(id, active);
            result.work += work;
        }
        result
    }
}
