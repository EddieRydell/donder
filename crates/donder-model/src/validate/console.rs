use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Mode {
    Copies,
    Held,
}

impl<'a> Show<'a> {
    fn control(&self, link: &Link) -> Check<&InputControl> {
        let name = member(link.id, link)?;
        let Declaration::InputDevice(device) = self.project.get(link.id).map_err(|e| e.message)?
        else {
            return Err("Expected an input device".into());
        };
        device
            .controls
            .iter()
            .find(|c| match c {
                InputControl::Axis { name: n, .. } | InputControl::Button { name: n, .. } => {
                    n.0 == name
                }
            })
            .ok_or_else(|| format!("Unknown control '{name}'"))
    }
    fn played(&self, link: &Link) -> Check<&'a [PlayedValue]> {
        match &self.clip(link)?.placement {
            Placement::Played { values } => Ok(values),
            _ => Err("Expected a played clip".into()),
        }
    }
    fn play_length(&self, l: &PlayLength) -> Check {
        match l {
            PlayLength::Fixed { duration } => length(*duration),
            PlayLength::Scaled {
                by,
                shortest,
                longest,
            } => {
                length(*shortest)?;
                length(*longest)?;
                require(shortest <= longest, "Scaled play length is reversed")?;
                if let LengthSource::Axis { control } = by {
                    require(
                        matches!(self.control(control)?, InputControl::Axis { .. }),
                        "Expected an axis for play length",
                    )?;
                }
                Ok(())
            }
        }
    }
    pub(super) fn events(&self, c: &'a Console, drivers: &mut Drivers<'a>) -> Check {
        let mut modes = BTreeMap::new();
        for always in &c.always {
            length(always.length)?;
            require(
                self.played(&always.clip)?.is_empty(),
                "An always clip cannot have played values",
            )?;
            require(
                modes.insert(&always.clip, Mode::Held).is_none(),
                "Duplicate always clip",
            )?;
        }
        for event in &c.events {
            let control = self.control(&event.control)?;
            let movement = matches!(event.happening, Happening::Move);
            require(
                movement == matches!(control, InputControl::Axis { .. }),
                "Wrong control kind for event",
            )?;
            for action in &event.actions {
                require(
                    !movement || matches!(action, Action::Set { .. }),
                    "Move may only set parameters",
                )?;
                let (clip, mode) = match action {
                    Action::Play {
                        clip,
                        copies,
                        length,
                    } => {
                        require((1..=16).contains(copies), "Play needs 1 to 16 copies")?;
                        self.play_length(length)?;
                        (clip, Mode::Copies)
                    }
                    Action::Start { clip, length: t } | Action::Toggle { clip, length: t } => {
                        length(*t)?;
                        (clip, Mode::Held)
                    }
                    Action::Stop { clip } => {
                        self.played(clip)?;
                        continue;
                    }
                    Action::Mark { into } => {
                        self.mark(into)?;
                        continue;
                    }
                    Action::Set { param, window } => {
                        parameters::window(*window)?;
                        let site = self.binding(param, true)?;
                        require(
                            !drivers.played.contains(&site) && !drivers.times.contains_key(&site),
                            "Set conflicts with an existing parameter driver",
                        )?;
                        require(
                            drivers
                                .controls
                                .insert(site, &event.control)
                                .is_none_or(|old| old == &event.control),
                            "Only one control may set a parameter",
                        )?;
                        continue;
                    }
                };
                require(
                    modes.insert(clip, mode).is_none_or(|old| old == mode),
                    "Clip mixes Play with Start, Toggle or always",
                )?;
                for value in self.played(clip)? {
                    require(
                        matches!(event.happening, Happening::Press),
                        "Played values require a press",
                    )?;
                    if matches!(value.from, PlayedQuantity::PitchClass) {
                        require(
                            matches!(
                                control,
                                InputControl::Button {
                                    input: ButtonInput::Notes { .. },
                                    ..
                                }
                            ),
                            "Pitch class requires a notes control",
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}
