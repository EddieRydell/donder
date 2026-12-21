use crate::Error;
use donder_ir::{Action, ClipId, Control, Edge, Event, Length, ResourceId, Show};
use donder_values::Tick;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Copy)]
pub(super) struct Voice {
    pub start: Tick,
    pub length: Tick,
    pub repeating: bool,
    pub velocity: f32,
    pub note: Option<u8>,
}

impl Voice {
    pub(super) fn local(self, t: Tick) -> Option<Tick> {
        let age = t.0.checked_sub(self.start.0)?;
        if self.repeating {
            Some(Tick(age % self.length.0))
        } else {
            (age < self.length.0).then_some(Tick(age))
        }
    }
}

#[derive(Default)]
pub(super) struct Live {
    pub voices: BTreeMap<ClipId, VecDeque<Voice>>,
    pub axes: BTreeMap<Control, f32>,
    writes: BTreeMap<Control, Vec<(Tick, f32)>>,
    pub marks: BTreeMap<ResourceId, VecDeque<Tick>>,
}

impl Live {
    fn write(&mut self, c: Control, t: Tick, v: f32) {
        self.writes.entry(c).or_default().push((t, v));
        self.axes.insert(c, v);
    }
    pub(super) fn integral(&self, c: Control, from: Tick, to: Tick) -> f32 {
        let mut total = 0.;
        let mut last = from;
        let mut y = 0.;
        for &(t, value) in self.writes.get(&c).into_iter().flatten() {
            if t > last {
                total += Tick(t.0 - last.0).seconds() * y;
                last = t;
            }
            y = value;
        }
        total + Tick(to.0 - last.0).seconds() * y
    }
    pub(super) fn replay(show: &Show, history: &[Event], time: Tick) -> Result<Self, Error> {
        let mut live = Self::default();
        for &(id, length) in &show.always {
            live.voices.entry(id).or_default().push_back(Voice {
                start: Tick(0),
                length,
                repeating: true,
                velocity: 0.,
                note: None,
            });
        }
        for transition in &show.transitions {
            for &action in &transition.actions {
                if let Action::Set(id, lo, _) = action {
                    live.write(id, Tick(0), lo.get().unwrap());
                }
            }
        }
        let mut held = BTreeSet::new();
        let mut previous = Tick(0);
        for &Event {
            tick,
            control,
            note,
            edge,
            value,
        } in history
        {
            if tick < previous || note.is_some_and(|n| n > 127) {
                return Err(Error::InvalidEvent);
            }
            previous = tick;
            if tick > time {
                continue;
            }
            let value = value
                .get()
                .filter(|v| (0.0..=1.0).contains(v))
                .ok_or(Error::InvalidEvent)?;
            let key = (control, note);
            match edge {
                Edge::Press if !held.insert(key) => continue,
                Edge::Release if !held.remove(&key) => continue,
                Edge::Move => {
                    live.write(control, tick, value);
                }
                _ => {}
            }
            let value = if edge == Edge::Release { 0.0 } else { value };
            let voice = |length, repeating| Voice {
                start: tick,
                length,
                repeating,
                velocity: value,
                note,
            };
            for t in show
                .transitions
                .iter()
                .filter(|t| t.control == control && t.edge == edge)
            {
                for &action in &t.actions {
                    match action {
                        Action::Play(id, copies, length) => {
                            let length = match length {
                                Length::Fixed(d) => d,
                                Length::Scaled {
                                    axis,
                                    shortest,
                                    longest,
                                } => {
                                    let u = axis.map_or(value, |id| {
                                        live.axes.get(&id).copied().unwrap_or(0.)
                                    });
                                    let span = longest.0 - shortest.0;
                                    Tick(
                                        shortest.0 + (((span as f32 * u).round() as u32).min(span)),
                                    )
                                }
                            };
                            let pool = live.voices.entry(id).or_default();
                            pool.retain(|v| v.local(tick).is_some());
                            if pool.len() >= copies as usize {
                                pool.pop_front();
                            }
                            pool.push_back(voice(length, false));
                        }
                        Action::Start(id, d) | Action::Toggle(id, d) => {
                            let pool = live.voices.entry(id).or_default();
                            if pool.is_empty() {
                                pool.push_back(voice(d, true));
                            } else if matches!(action, Action::Toggle(..)) {
                                pool.clear();
                            }
                        }
                        Action::Stop(id) => {
                            live.voices.remove(&id);
                        }
                        Action::Mark(id) => {
                            let marks = live.marks.entry(id).or_default();
                            if marks.len() == 1024 {
                                marks.pop_front();
                            }
                            marks.push_back(tick);
                        }
                        Action::Set(id, lo, hi) => {
                            let a = lo.get().unwrap();
                            live.write(id, tick, a + (hi.get().unwrap() - a) * value);
                        }
                    }
                }
            }
        }
        Ok(live)
    }
}
