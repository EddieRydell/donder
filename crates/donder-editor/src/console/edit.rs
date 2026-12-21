//! Convert gestures into one ordered batch on the current snapshot. Keep
//! unrelated actions in order, including multiple rows for the same input.
use super::*;

fn starter(a: &Action) -> Option<&Link> {
    match a {
        Action::Play { clip, .. } | Action::Start { clip, .. } | Action::Toggle { clip, .. } => {
            Some(clip)
        }
        _ => None,
    }
}

impl Show<'_> {
    fn add_live_effect(
        &self,
        effect: &Reference,
        target: &SequenceTarget,
        initial_color: &str,
        edits: &mut Vec<Edit>,
    ) -> Result<Link> {
        let (script, params) = self.initial(effect, false, initial_color)?;
        let name = fresh(&effect.object_key, |s| {
            self.clips.iter().any(|c| c.name.0 == s)
                || edits
                    .iter()
                    .any(|e| matches!(e,Edit::Insert{item:Item::Clip(c),..} if c.name.0==s))
                || !donder_project_io::analysis::valid_name(s)
        });
        let clip = self.local(&name);
        edits.push(self.insert(Item::Clip(Clip {
            name: Name(name),
            description: None,
            target: self.fixture(target.fixture)?,
            placement: Placement::Played { values: vec![] },
            content: ClipContent::Effect {
                effect: script,
                params,
                layer: self.local(&self.layer(1)?.name.0),
                scope: Scope::WholeTarget,
            },
        })));
        Ok(clip)
    }

    fn append_action(
        &self,
        control: &Link,
        event: ConsoleEventKind,
        action: Action,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let happening = event.into();
        let data = self.console_data()?;
        let item = if let Some(i) = data
            .events
            .iter()
            .rposition(|e| &e.control == control && e.happening == happening)
        {
            Item::Action(i, action)
        } else {
            Item::Event(On {
                happening,
                control: control.clone(),
                actions: vec![action],
            })
        };
        edits.push(self.insert(item));
        Ok(())
    }

    pub(crate) fn console_edit(&self, edit: &ConsoleGuiEdit, edits: &mut Vec<Edit>) -> Result<()> {
        use ConsoleGuiEdit as E;
        self.console_data()?;
        match edit {
            E::Composition { edit } => self.composition(edit, edits)?,
            E::AddAlwaysEffect {
                initial_color,
                effect,
                target,
            } => {
                let clip = self.add_live_effect(effect, target, initial_color, edits)?;
                edits.push(self.insert(Item::Always(Always {
                    clip,
                    length: duration(HELD_SECONDS)?,
                })));
            }
            E::AddEffectAction {
                control,
                event,
                mode,
                initial_color,
                effect,
                target,
            } => {
                let input = self.control_link(control)?;
                let clip = self.add_live_effect(effect, target, initial_color, edits)?;
                let length = duration(HELD_SECONDS)?;
                let action = match mode {
                    ConsolePlayMode::ForTime => Action::Play {
                        clip: clip.clone(),
                        copies: 1,
                        length: PlayLength::Fixed {
                            duration: duration(1.)?,
                        },
                    },
                    ConsolePlayMode::Held => {
                        if *event != ConsoleEventKind::Press {
                            return Err(invalid("A held effect needs a press"));
                        }
                        Action::Start {
                            clip: clip.clone(),
                            length,
                        }
                    }
                    ConsolePlayMode::Toggle => Action::Toggle {
                        clip: clip.clone(),
                        length,
                    },
                };
                self.append_action(&input, *event, action, edits)?;
                if *mode == ConsolePlayMode::Held {
                    self.append_action(
                        &input,
                        ConsoleEventKind::Release,
                        Action::Stop { clip },
                        edits,
                    )?;
                }
            }
            E::AddAction {
                control,
                event,
                action,
            } => self.append_action(
                &self.control_link(control)?,
                *event,
                self.action(action)?,
                edits,
            )?,
            E::ControlParam {
                target,
                source,
                window,
            } => self.control_param(target, source.as_ref(), (window.low, window.high), edits)?,
        }
        Ok(())
    }

    fn control_param(
        &self,
        target: &SequenceAutomationTarget,
        source: Option<&ConsoleParamSource>,
        window: (f32, f32),
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let binding = self.bound(target)?.binding;
        let data = self.console_data()?;
        let played = match source {
            Some(ConsoleParamSource::Played { from }) => Some(match from {
                ConsolePlayedQuantity::Velocity => PlayedQuantity::Velocity,
                ConsolePlayedQuantity::PitchClass => PlayedQuantity::PitchClass,
            }),
            _ => None,
        };
        if let SequenceAutomationTarget::ClipParam { clip_id, param } = target {
            let c = self.clip(*clip_id)?;
            let Placement::Played { values } = &c.placement else {
                return Err(invalid("Only a played clip can take a live value"));
            };
            let mut next = values.clone();
            let index = next.iter().position(|v| v.param.0 == *param);
            if let Some(from) = played {
                let value = PlayedValue {
                    param: Name(param.clone()),
                    from,
                    window,
                };
                if let Some(i) = index {
                    next[i] = value
                } else {
                    next.push(value)
                }
            } else if let Some(i) = index {
                next.remove(i);
            }
            if &next != values {
                let mut c = c.clone();
                c.placement = Placement::Played { values: next };
                edits.push(Edit::Put(
                    Site::member(self.id, Member::Clip(c.name.0.clone())),
                    Item::Clip(c),
                ));
            }
        } else if played.is_some() {
            return Err(invalid("Operator parameters cannot use played values"));
        }
        let input = match source {
            Some(ConsoleParamSource::Control { control }) => Some(self.control_link(control)?),
            _ => None,
        };
        // A control can drive several parameters. Replace just this binding,
        // retaining existing button events if the link only changes its window.
        let mut found = false;
        let mut changed = Vec::new();
        for (i, event) in data.events.iter().enumerate() {
            let mut next = event.clone();
            next.actions.retain_mut(|action| {
                if let Action::Set { param, window: w } = action
                    && param == &binding
                {
                    if Some(&event.control) == input.as_ref() {
                        found = true;
                        *w = window;
                    } else {
                        return false;
                    }
                }
                true
            });
            if next != *event {
                changed.push((i, next))
            }
        }
        if !found && let Some(input) = input {
            self.append_action(
                &input,
                ConsoleEventKind::Move,
                Action::Set {
                    param: binding,
                    window,
                },
                edits,
            )?;
        }
        self.replace_events(changed, edits);
        Ok(())
    }

    fn replace_events(&self, changed: Vec<(usize, On)>, edits: &mut Vec<Edit>) {
        // Positional removals must not invalidate a later event's ordinal.
        for (i, event) in changed.into_iter().rev() {
            let site = Site::member(self.id, Member::Event(i));
            edits.push(if event.actions.is_empty() {
                Edit::Remove(site)
            } else {
                Edit::Put(site, Item::Event(event))
            });
        }
    }

    fn set_actions(
        &self,
        id: usize,
        actions: &[ConsoleAction],
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let data = self.console_data()?;
        let index = id.wrapping_sub(1);
        let old = data
            .events
            .get(index)
            .ok_or_else(|| invalid("Unknown console event"))?;
        let actions = actions
            .iter()
            .map(|a| self.action(a))
            .collect::<Result<Vec<_>>>()?;
        let mut retired = vec![];
        for clip in old.actions.iter().filter_map(starter) {
            if data.always.iter().any(|a| &a.clip == clip) || retired.contains(&clip) {
                continue;
            }
            let active = data.events.iter().enumerate().any(|(i, row)| {
                let list = if i == index { &actions } else { &row.actions };
                list.iter().filter_map(starter).any(|k| k == clip)
            });
            if !active {
                retired.push(clip)
            }
        }
        let mut changed = vec![];
        for (i, row) in data.events.iter().enumerate() {
            let mut next = row.clone();
            if i == index {
                next.actions.clone_from(&actions)
            }
            next.actions
                .retain(|a| !matches!(a,Action::Stop{clip} if retired.contains(&clip)));
            if &next != row {
                changed.push((i, next))
            }
        }
        self.replace_events(changed, edits);
        for link in retired {
            let clip = self.clip(self.live_clip_id(link)?)?;
            if matches!(clip.content, ClipContent::Effect { .. }) {
                edits.push(Edit::Remove(Site::member(
                    self.id,
                    Member::Clip(clip.name.0.clone()),
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn console_put(
        &self,
        s: &GuiSite,
        value: &GuiValue,
        edits: &mut Vec<Edit>,
    ) -> Result<()> {
        let console = self.console_data()?;
        match (&s.member, &s.field, value) {
            (Some(GuiMember::Event { id }), GuiField::Whole, GuiValue::Actions { actions }) => {
                self.set_actions(*id, actions, edits)?
            }
            (
                Some(GuiMember::Clip { id }),
                GuiField::Always,
                GuiValue::OptionalSeconds { seconds },
            ) => {
                let clip = self.local(&self.clip(*id)?.name.0);
                let old = console
                    .always
                    .iter()
                    .position(|a| a.clip == clip)
                    .map(|i| Site::member(self.id, Member::Always(i)));
                if let Some(t) = seconds {
                    let item = Item::Always(Always {
                        clip,
                        length: duration(*t)?,
                    });
                    edits.push(if let Some(site) = old {
                        Edit::Put(site, item)
                    } else {
                        self.insert(item)
                    });
                } else if let Some(site) = old {
                    edits.push(Edit::Remove(site))
                }
            }
            (None, GuiField::FrameRate, GuiValue::Count { count }) => {
                let mut data = console.clone();
                data.frame_rate = i64::from(*count);
                edits.push(Edit::Put(
                    Site::object(self.id),
                    Item::Object(Declaration::Console(data)),
                ));
            }
            _ => return Err(invalid("Incompatible console field and value")),
        }
        Ok(())
    }
}
