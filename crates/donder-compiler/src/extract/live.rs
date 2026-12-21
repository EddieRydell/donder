use super::Plan;
use donder_ir::{
    Action, ClipId, Clock, Control, Edge, Length, Literal, Observation, Op, ResourceId, Show,
};
use donder_machine::{Command, Edge as InputEdge, Error, Instruction, LayoutBuilder, Setup};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Slots {
    origins: std::collections::BTreeSet<(Control, Option<(ClipId, Clock)>)>,
    pub(super) tracks: BTreeMap<(Control, donder_machine::Origin), u32>,
    pub(super) controls: BTreeMap<Control, u32>,
    pub(super) handles: BTreeMap<ResourceId, i32>,
    pub(super) marks: BTreeMap<ResourceId, u32>,
    pub(super) pools: BTreeMap<ClipId, (u32, u8)>,
}

impl Slots {
    fn demands(
        &mut self,
        p: &Plan,
        defs: &donder_ir::Definitions,
        seen: &mut std::collections::BTreeSet<*const Plan>,
    ) {
        if !seen.insert(std::ptr::from_ref(p)) {
            return;
        }
        for &id in p.witness.resources.iter() {
            match defs.asset(id).unwrap() {
                donder_ir::Resource::LiveMarks => {
                    self.marks.insert(id, 0);
                }
                donder_ir::Resource::DrivenCurve(donder_ir::DrivenCurve::Axis(c))
                | donder_ir::Resource::Automation(donder_ir::Driver::Axis(c)) => {
                    self.controls.insert(*c, 0);
                    if p.witness.erasure.op == Op::Observe(Observation::Integral) {
                        self.origins
                            .insert((*c, p.key.clip.and_then(|clip| clip.origin)));
                    }
                }
                _ => {}
            }
            self.handles.insert(id, 0);
        }
        match p.witness.erasure.op {
            Op::Observe(Observation::Axis(id)) => {
                self.controls.insert(id, 0);
            }
            Op::Literal(Literal::Resource(id)) => {
                self.handles.insert(id, 0);
            }
            Op::Clip(id, _, _, Clock::Played) => {
                self.pools.insert(id, (0, p.witness.copies));
            }
            _ => {}
        }
        for input in &p.inputs {
            self.demands(input, defs, seen);
        }
    }

    pub(super) fn allocate(
        &mut self,
        plan: &Plan,
        defs: &donder_ir::Definitions,
        show: &Show,
        b: &mut LayoutBuilder,
        step: &mut impl FnMut(&Plan, Option<Instruction>, &LayoutBuilder, Option<ClipId>),
    ) -> Result<(), Error> {
        self.demands(plan, defs, &mut std::collections::BTreeSet::new());
        for (ordinal, id) in self.handles.values_mut().enumerate() {
            *id = i32::try_from(ordinal).map_err(|_| Error::Extent)?;
        }
        for &(id, _) in &show.always {
            self.pools.entry(id).or_insert((0, 1));
        }
        for t in &show.transitions {
            self.controls.insert(t.control, 0);
            for &a in &t.actions {
                match a {
                    Action::Play(id, n, len) => {
                        let pool = self.pools.entry(id).or_default();
                        pool.1 = pool.1.max(n);
                        if let Length::Scaled { axis: Some(c), .. } = len {
                            self.controls.insert(c, 0);
                        }
                    }
                    Action::Start(id, _) | Action::Stop(id) | Action::Toggle(id, _) => {
                        self.pools.entry(id).or_insert((0, 1));
                    }
                    Action::Set(id, ..) => {
                        self.controls.insert(id, 0);
                    }
                    Action::Mark(id) => {
                        self.marks.insert(id, 0);
                    }
                }
            }
        }
        let mut emit = |b: &mut LayoutBuilder, s| {
            let i = Instruction::Setup(s);
            b.push(i)?;
            step(plan, Some(i), b, None);
            Ok::<_, Error>(())
        };
        for (&Control(id), slot) in &mut self.controls {
            *slot = b.state_words();
            emit(b, Setup::Control { slot: *slot, id })?;
        }
        for slot in self.marks.values_mut() {
            *slot = b.state_words();
            emit(b, Setup::Marks { slot: *slot })?;
        }
        for (slot, copies) in self.pools.values_mut() {
            *slot = b.state_words();
            emit(
                b,
                Setup::Pool {
                    slot: *slot,
                    copies: *copies,
                },
            )?;
        }
        for &(c, site) in &self.origins {
            use donder_machine::Origin;
            let slot = b.state_words();
            let origin = match site {
                Some((id, Clock::Played)) => {
                    let (base, copies) = self.pools[&id];
                    for j in 0..u32::from(copies) {
                        self.tracks.insert(
                            (c, Origin::Played(base + j * donder_machine::VOICE_WORDS)),
                            slot.checked_add(j).ok_or(Error::Extent)?,
                        );
                    }
                    Origin::Played(base)
                }
                _ => {
                    let origin = if let Some((_, Clock::Timed { start, duration })) = site {
                        Origin::Timed(start, duration)
                    } else {
                        Origin::Timed(donder_values::Tick(0), show.duration)
                    };
                    if self.tracks.contains_key(&(c, origin)) {
                        continue;
                    }
                    self.tracks.insert((c, origin), slot);
                    origin
                }
            };
            emit(
                b,
                Setup::Track {
                    slot,
                    axis: self.controls[&c],
                    origin,
                },
            )?;
        }
        for &(id, length) in &show.always {
            emit(
                b,
                Setup::Always {
                    slot: self.pools[&id].0,
                    length,
                },
            )?;
        }
        for t in &show.transitions {
            let source = self.controls[&t.control];
            let edge = match t.edge {
                Edge::Press => InputEdge::Press,
                Edge::Release => InputEdge::Release,
                Edge::Move => InputEdge::Move,
            };
            for &a in &t.actions {
                let (target, command) = match a {
                    Action::Play(id, copies, length) => {
                        let (axis, short, long) = match length {
                            Length::Fixed(d) => (None, d, d),
                            Length::Scaled {
                                axis,
                                shortest,
                                longest,
                            } => (axis.map(|c| self.controls[&c]), shortest, longest),
                        };
                        (
                            self.pools[&id].0,
                            Command::Play {
                                copies,
                                short,
                                long,
                                axis,
                            },
                        )
                    }
                    Action::Start(id, d) => (self.pools[&id].0, Command::Start(d)),
                    Action::Toggle(id, d) => (self.pools[&id].0, Command::Toggle(d)),
                    Action::Stop(id) => (self.pools[&id].0, Command::Stop),
                    Action::Set(id, lo, hi) => (self.controls[&id], Command::Set(lo, hi)),
                    Action::Mark(id) => (self.marks[&id], Command::Append),
                };
                emit(
                    b,
                    Setup::On {
                        source,
                        edge,
                        target,
                        command,
                    },
                )?;
            }
        }
        Ok(())
    }
}
