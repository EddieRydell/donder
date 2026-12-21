use super::*;
impl<'a> Assembly<'a, '_> {
    pub(super) fn live(&mut self, c: &'a d::Console, show: &mut ir::Show) -> Build<()> {
        for (&id, object) in &self.project.objects {
            if let D::InputDevice(device) = object.as_ref() {
                for control in &device.controls {
                    let (d::InputControl::Button { name, .. } | d::InputControl::Axis { name, .. }) =
                        control;
                    let n = self.controls.len();
                    self.controls.insert(
                        d::Link {
                            id,
                            member: Some(M::Name(name.0.clone())),
                        },
                        Control(n as u32),
                    );
                }
            }
        }
        let clip_id = |l: &d::Link| self.clips.get(name(l)?).copied().ok_or_else(invalid);
        for a in &c.always {
            show.always.push((clip_id(&a.clip)?, tick(a.length)?));
        }
        for on in &c.events {
            let mut actions = vec![];
            for action in &on.actions {
                use d::Action as A;
                actions.push(match action {
                    A::Start { clip, length } => ir::Action::Start(clip_id(clip)?, tick(*length)?),
                    A::Toggle { clip, length } => {
                        ir::Action::Toggle(clip_id(clip)?, tick(*length)?)
                    }
                    A::Stop { clip } => ir::Action::Stop(clip_id(clip)?),
                    A::Play {
                        clip,
                        copies,
                        length,
                    } => ir::Action::Play(
                        clip_id(clip)?,
                        *copies as u8,
                        match length {
                            d::PlayLength::Fixed { duration } => {
                                ir::Length::Fixed(tick(*duration)?)
                            }
                            d::PlayLength::Scaled {
                                by,
                                shortest,
                                longest,
                            } => ir::Length::Scaled {
                                axis: match by {
                                    d::LengthSource::Velocity => None,
                                    d::LengthSource::Axis { control } => {
                                        Some(self.controls[control])
                                    }
                                },
                                shortest: tick(*shortest)?,
                                longest: tick(*longest)?,
                            },
                        },
                    ),
                    A::Mark { into } => {
                        ir::Action::Mark(*self.marks.get(name(into)?).ok_or_else(invalid)?)
                    }
                    A::Set { param, window } => {
                        let k = key(param)?;
                        let def = match k.0 {
                            Site::Clip(n) => c.clips.iter().find_map(|clip| match &clip.content {
                                d::ClipContent::Effect { effect, .. } if clip.name.0 == n => {
                                    self.project.scripts.get(&effect.id)
                                }
                                _ => None,
                            }),
                            Site::Node(n) => c.graph.nodes.iter().find_map(|node| match node {
                                d::Node::OperatorNode { name, operator, .. } if name.0 == n => {
                                    self.project.scripts.get(&operator.id)
                                }
                                _ => None,
                            }),
                        }
                        .ok_or_else(invalid)?;
                        let range = param::range(def.parameter(k.1).ok_or_else(invalid)?);
                        let next = Control((self.controls.len() + self.axes.len()) as u32);
                        let axis = *self.axes.entry(k).or_insert(next);
                        ir::Action::Set(
                            axis,
                            param::map(range, window.0),
                            param::map(range, window.1),
                        )
                    }
                })
            }
            show.transitions.push(ir::Transition {
                control: self.controls[&on.control],
                actions,
                edge: match on.happening {
                    d::Happening::Press => ir::Edge::Press,
                    d::Happening::Release => ir::Edge::Release,
                    d::Happening::Move => ir::Edge::Move,
                },
            });
        }
        Ok(())
    }
}
