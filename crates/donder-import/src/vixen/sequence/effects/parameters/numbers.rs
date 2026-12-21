use super::*;

fn range(p: &Parameter) -> Option<(f32, f32)> {
    match p.range? {
        (Scalar::Float(a), Scalar::Float(b)) => Some((a.get()?, b.get()?)),
        (Scalar::Int(a), Scalar::Int(b)) => Some((a as f32, b as f32)),
        _ => None,
    }
}

impl Settings<'_, '_> {
    pub(super) fn number(&mut self, p: &Parameter, top: bool) -> Option<Value> {
        let name = p.name.0.as_str();
        if matches!(self.effect, "Spin" | "Chase")
            && matches!(name, "revolutions" | "pulse_overlap")
        {
            return None;
        }
        let source = match (self.effect, name) {
            ("SetLevel", "intensity") => "Level",
            (_, "intensity") => "LevelCurve",
            (_, "turns") => "Speed",
            (_, "pulse_width") => "PulsePercent",
            (_, "passes") => "PassCount",
            (_, "revolutions") => "RevolutionCount",
            ("RadialWipe", "center_x") => "XOffset",
            ("RadialWipe", "center_y") => "YOffset",
            (_, "cycle_time_ms") => "CycleTime",
            (_, "interval_ms") => "Interval",
            (_, "average_pulse_time_ms") => "AveragePulseTime",
            (_, "change_variation") => "ChangePercentageDeviationCap",
            (_, "flicker_variation") => "FlickerFrequencyDeviationCap",
            (_, "starting_group") => "StartingNode",
            (_, "highlight_size") => "HighlightPercentage",
            (_, "rotation") if self.effect == "Bars" => "RotationAngle",
            (_, "inner_circle_radius") => "ICR",
            (_, "outer_circle_radius") => "OCR",
            (_, "color_range") => "Range",
            (_, "reach") => "Velocity",
            (_, "min_reach") => "MinVelocity",
            (_, "max_reach") => "MaxVelocity",
            (_, "attack" | "audio_attack") => "AttackTime",
            (_, "decay" | "audio_decay") => "DecayTime",
            (_, "low" | "audio_low") if self.flag("HighPass") => "HighPassFreq",
            (_, "high" | "audio_high") if self.flag("LowPass") => "LowPassFreq",
            ("Meteors", "count") => "PixelCount",
            ("Snowflakes", "count") => "FlakeCount",
            ("Shapes", "count") => "ShapeCount",
            ("Shapes", "speed") => "CenterSpeed",
            ("Shapes", "outline_width") => "StrokeWidth",
            ("Meteors" | "Snowflakes", "speed") if self.source.version > 2 => "CenterSpeed",
            ("Ball", "edge_width") => "BallEdgeWidth",
            (_, "tail_length") => "Length",
            (_, "x_speed") => "XCenterSpeed",
            (_, "y_speed") => "YCenterSpeed",
            (_, "boost") => "IncreaseBrightness",
            (_, "scale") => "ScalePercent",
            (_, "drift") => "MovementRate",
            (_, "zoom") => "ScalingCurve",
            _ => name,
        };
        let raw = match name {
            "pulse_width"
                if self.value("WipeMovement") == Some("PulseLength")
                    || self.value("WipeByCount") == Some("false") =>
            {
                self.float("PulseTime", 1000.) * 1e6 / self.duration.0 as f32
            }
            "string_count" => self.source.members.len() as f32,
            "size" if matches!(self.effect, "Text" | "Countdown") => {
                let font = self.field("Font")?;
                let (_, pixels) = font_properties(font);
                let height = if self.value("Orientation") == Some("Horizontal") {
                    self.source.members.len()
                } else {
                    self.source.members.first()?.len()
                };
                pixels / height.max(1) as f32
            }
            "string_length" => {
                let first = self.source.members.first()?.len();
                if self.source.members.iter().any(|m| m.len() != first) {
                    self.note("unequal string lengths, using first string for grid pitch")
                }
                first as f32
            }
            "direction_angle" => match self.value("Direction")? {
                "Vertical" | "Up" | "Down" => 90.,
                "Horizontal" | "Left" | "Right" => 0.,
                d => {
                    self.note(format!("unknown direction {d}"));
                    return None;
                }
            },
            "native_size" => self
                .source
                .files
                .size(self.source.data.value("FileName")?)? as f32,
            "particle_life" | "fade" | "fall" if self.effect == "Fireworks" => {
                let life = self.life();
                match name {
                    "particle_life" => life * self.source.interval_ms / 1000.,
                    "fade" => 2. * life / self.float("ParticleFade", 50.).max(1.),
                    _ => 4e-5 * life.powi(3) / 3.,
                }
            }
            "audio_threshold" => {
                10f32.powf((self.float("Sensitivity", 0.) / 10. - self.float("Gain", 0.)) / 20.)
            }
            _ => {
                let n = self
                    .field(&format!("{source}Curve"))
                    .or_else(|| self.field(source))?;
                if !n.children.is_empty() {
                    let points = match curve(n) {
                        Ok(v) => v,
                        Err(e) => {
                            self.note(format!("{e}, using default"));
                            return None;
                        }
                    };
                    let (a, b) = range(p)?;
                    if points.iter().any(|(_, v)| *v != points[0].1) {
                        if top && p.constraints.is_empty() && p.automatable(self.def) && a < b {
                            let mut clipped = false;
                            let values = points
                                .into_iter()
                                .map(|(x, y)| {
                                    let v = (self.scale(name, y * 100.) - a) / (b - a);
                                    clipped |= !(0.0..=1.).contains(&v);
                                    (x, v.clamp(0., 1.))
                                })
                                .collect();
                            if clipped {
                                self.note(format!("{name} curve clipped to library range"))
                            }
                            return Some(shape(values));
                        }
                        self.note(format!("using initial {name} value"))
                    }
                    self.scale(name, points.first()?.1 * 100.)
                } else if let Ok(n) = n.text.trim().parse::<f32>() {
                    self.scale(name, n)
                } else {
                    self.note(format!("invalid {}, using default", n.name));
                    return None;
                }
            }
        };
        if !raw.is_finite() {
            self.note(format!("invalid {name}, using default"));
            return None;
        }
        let bounded = range(p).map_or(raw, |(lo, hi)| raw.clamp(lo, hi));
        if raw != bounded {
            self.note(format!("{name} {raw} clipped to {bounded}"))
        }
        Some(if p.ty == Type::Scalar(Kind::Int) {
            Value::Integer(bounded.round() as i32)
        } else {
            Value::Float(bounded)
        })
    }
    fn life(&mut self) -> f32 {
        let particles = if self.flag("RandomParticles") {
            self.float("MaxParticles", 50.)
        } else {
            self.float("Particles", 40.)
        };
        let n = self.float("Explosions", 10.) * particles;
        (self.float("ParticleFade", 50.) / 2.).min(n / 20.).max(1.)
    }
    fn scale(&mut self, name: &str, x: f32) -> f32 {
        let f = self.source.interval_ms;
        match (self.effect, name) {
            ("SetLevel", "intensity") if typed(self.source.data) == "SetLevelData" => x,
            (
                _,
                "intensity"
                | "initial_build_up"
                | "pulse_time_variation"
                | "average_coverage"
                | "scale"
                | "zoom"
                | "wobble_variation",
            )
            | ("Pinwheel", "x_offset" | "y_offset" | "center_hub")
            | ("Shockwave" | "RadialWipe", "center_x" | "center_y")
            | ("Fire", "height" | "hue_shift") => x / 100.,
            ("Pinwheel", "turns" | "speed") => {
                let k = ((1. + 0.49 * x) * f / 50.).max(1.);
                if name == "turns" { k } else { 1000. * k / f }
            }
            ("Spirograph", "speed") => 1000. * x / f,
            ("Spiral", "speed") => (1.6 * x - 80.) / 50.,
            ("Garlands", "speed") => 250. * ((1. + 0.99 * x) * f / 50.).max(1.) / f,
            ("Fireworks", "reach" | "min_reach" | "max_reach") => x * self.life(),
            ("Meteors" | "Snowflakes", "x_speed" | "y_speed") => (x / 10. - 5.) * 1000. / f,
            ("Meteors" | "Snowflakes", "x_speed_variation" | "y_speed_variation") => x * 100. / f,
            ("Snowflakes", "build_up_speed") => ((1. + 0.79 * x) * 50. / f - 1.) / 0.79,
            ("Wipe" | "RadialWipe", "pulse_width") => {
                x / 100. / self.float("PassCount", 1.).max(1.)
            }
            (_, "attack" | "decay" | "audio_attack" | "audio_decay") => x / 3454.,
            ("Picture" | "Shapes" | "Countdown" | "Text", "x_offset" | "y_offset") => x / 50. - 1.,
            ("Picture", "boost") => 1. + 0.09 * x,
            ("Ball", "ball_count") => 1. + 0.99 * x,
            ("Ball", "edge_width") => 1. + 0.39 * x,
            ("Shapes", "size" | "center_size" | "size_variation") => x / 50.,
            ("Shapes" | "Text" | "Countdown", "angle") => x * 3.6,
            ("Bars", "rotation") => x * 3.6 - 180.,
            _ => x,
        }
    }
}
