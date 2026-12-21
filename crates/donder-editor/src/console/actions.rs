use super::*;

impl From<&Happening> for ConsoleEventKind {
    fn from(h: &Happening) -> Self {
        match h {
            Happening::Press => Self::Press,
            Happening::Release => Self::Release,
            Happening::Move => Self::Move,
        }
    }
}
impl From<ConsoleEventKind> for Happening {
    fn from(h: ConsoleEventKind) -> Self {
        match h {
            ConsoleEventKind::Press => Self::Press,
            ConsoleEventKind::Release => Self::Release,
            ConsoleEventKind::Move => Self::Move,
        }
    }
}

impl Show<'_> {
    pub(super) fn project_action(&self, a: &Action) -> Result<ConsoleAction> {
        use ConsoleAction as A;
        Ok(match a {
            Action::Play {
                clip,
                copies,
                length,
            } => A::Play {
                clip_id: self.live_clip_id(clip)?,
                copies: *copies as u32,
                length: match length {
                    PlayLength::Fixed { duration } => ConsolePlayLength::Fixed {
                        duration_seconds: seconds(*duration),
                    },
                    PlayLength::Scaled {
                        by,
                        shortest,
                        longest,
                    } => ConsolePlayLength::Scaled {
                        by: match by {
                            LengthSource::Velocity => ConsoleLengthSource::Velocity,
                            LengthSource::Axis { control } => ConsoleLengthSource::Axis {
                                control: self.console_input(control)?.control,
                            },
                        },
                        shortest_seconds: seconds(*shortest),
                        longest_seconds: seconds(*longest),
                    },
                },
            },
            Action::Start { clip, length } => A::Start {
                clip_id: self.live_clip_id(clip)?,
                length_seconds: seconds(*length),
            },
            Action::Stop { clip } => A::Stop {
                clip_id: self.live_clip_id(clip)?,
            },
            Action::Toggle { clip, length } => A::Toggle {
                clip_id: self.live_clip_id(clip)?,
                length_seconds: seconds(*length),
            },
            Action::Mark { into } => A::Mark {
                into: self
                    .marks
                    .iter()
                    .position(|c| into.name() == Some(&c.name.0))
                    .map(|i| i + 1)
                    .ok_or_else(|| invalid("Unknown mark collection"))?,
            },
            Action::Set {
                param,
                window: range,
            } => A::Set {
                target: self.target(param)?,
                window: (*range).into(),
            },
        })
    }
    pub(super) fn action(&self, a: &ConsoleAction) -> Result<Action> {
        use ConsoleAction as A;
        let clip = |id| Ok::<_, donder_project_io::SaveError>(self.local(&self.clip(id)?.name.0));
        Ok(match a {
            A::Play {
                clip_id,
                copies,
                length,
            } => Action::Play {
                clip: clip(*clip_id)?,
                copies: i64::from(*copies),
                length: match length {
                    ConsolePlayLength::Fixed { duration_seconds } => PlayLength::Fixed {
                        duration: duration(*duration_seconds)?,
                    },
                    ConsolePlayLength::Scaled {
                        by,
                        shortest_seconds,
                        longest_seconds,
                    } => PlayLength::Scaled {
                        by: match by {
                            ConsoleLengthSource::Velocity => LengthSource::Velocity,
                            ConsoleLengthSource::Axis { control } => LengthSource::Axis {
                                control: self.control_link(control)?,
                            },
                        },
                        shortest: duration(*shortest_seconds)?,
                        longest: duration(*longest_seconds)?,
                    },
                },
            },
            A::Start {
                clip_id,
                length_seconds,
            } => Action::Start {
                clip: clip(*clip_id)?,
                length: duration(*length_seconds)?,
            },
            A::Stop { clip_id } => Action::Stop {
                clip: clip(*clip_id)?,
            },
            A::Toggle {
                clip_id,
                length_seconds,
            } => Action::Toggle {
                clip: clip(*clip_id)?,
                length: duration(*length_seconds)?,
            },
            A::Mark { into } => {
                let marks = self
                    .marks
                    .get(into.wrapping_sub(1))
                    .ok_or_else(|| invalid("Unknown mark collection"))?;
                Action::Mark {
                    into: self.local(&marks.name.0),
                }
            }
            A::Set { target, window } => Action::Set {
                param: self.bound(target)?.binding,
                window: (window.low, window.high),
            },
        })
    }
}
