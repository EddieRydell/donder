//! Vixen expresses overlap in milliseconds and spin motion in one of
//! three units. Convert once before distributing any per-group windows.
use super::*;

fn crossing(points: &[(f32, f32)], level: f32) -> Option<f32> {
    for pair in points.windows(2) {
        let (x, y) = pair[0];
        let (end, z) = pair[1];
        if y == level {
            return Some(x);
        }
        if (level - y) * (level - z) <= 0. && y != z {
            return Some(x + (end - x) * (level - y) / (z - y));
        }
    }
    None
}

impl Settings<'_, '_> {
    pub(super) fn chase(&mut self, mut c: Instance) -> Result<Vec<Instance>, Error> {
        let depth = self.float("DepthOfEffect", 0.).max(0.) as usize;
        let mut groups = vec![self.source.target.to_owned()];
        for _ in 0..depth {
            let mut next = Vec::new();
            for target in &groups {
                let Some(children) = self.source.mapping.children.get(target) else {
                    self.note("requested chase group depth unavailable, using pixels");
                    next.clear();
                    break;
                };
                next.extend(children.iter().cloned());
            }
            if next.is_empty() {
                groups.clear();
                break;
            }
            groups = next;
        }
        if depth == 0 {
            groups.clear()
        }
        let n = if groups.is_empty() {
            self.source.members.iter().map(Vec::len).sum::<usize>()
        } else {
            groups.len()
        }
        .max(1) as f32;
        let ms = c.duration.0 as f32 / 1e6;
        let overlap = (self.float("PulseOverlap", 0.) / ms).clamp(0., 1.);
        let spin = self.effect == "Spin";
        let mut turns = 1.;
        let width = if spin {
            let speed = self.value("SpeedFormat").unwrap_or("RevolutionCount");
            let format = self
                .value("PulseLengthFormat")
                .unwrap_or("EvenlyDistributedAcrossSegments");
            let (fixed, fraction) = match format {
                "FixedTime" => (
                    if overlap > 0. {
                        overlap + 1. / n
                    } else {
                        self.float("PulseTime", 100.) / ms
                    },
                    0.,
                ),
                "PercentageOfRevolution" => (0., self.float("PulsePercentage", 10.) / 100.),
                _ => (0., 1. / n),
            };
            let revolution = match speed {
                "FixedTime" => self.float("RevolutionTime", 1000.) / ms,
                "RevolutionFrequency" | "Frequency" => {
                    1000. / (self.float("RevolutionFrequency", 1.) * ms)
                }
                _ => {
                    (1. - fixed)
                        / (self.float("RevolutionCount", 3.) + fraction - 1. / n).max(0.001)
                }
            }
            .clamp(0.001, 1000.);
            let width = (fixed / revolution + fraction).clamp(0.01 / n, 100000. / n);
            turns = (1. / revolution - width + 1. / n).clamp(0., 1000.);
            self.set(&mut c, "revolutions", Value::Float(turns));
            self.set(
                &mut c,
                "pulse_overlap",
                Value::Float((width * n).clamp(0.01, 100000.)),
            );
            width
        } else {
            self.set(&mut c, "dwell", Value::Bool(true));
            self.set(
                &mut c,
                "pulse_overlap",
                Value::Float((1. + overlap * (n - 1.)).min(100000.)),
            );
            overlap
        };
        let mut result = Vec::new();
        // Older files used nonzero DefaultLevel to indicate an enabled
        // background. Starting at v4 this has a separate switch.
        if self.source.version < 4 || self.flag("EnableDefaultLevel") {
            let level = self.float("DefaultLevel", 0.).clamp(0., 1.);
            if level > 0. {
                let (effect, _) = definitions(self.source.session, "SetLevel", false)?;
                let light = self
                    .field("StaticColor")
                    .and_then(|n| color(n).ok())
                    .unwrap_or([255; 3]);
                let mut background = c.window(c.start, c.duration);
                background.effect = effect;
                background.params = vec![
                    (Name("light_color".into()), Value::Color(light)),
                    (Name("intensity".into()), Value::Float(level)),
                ];
                result.push(background);
            }
        }
        if groups.is_empty() {
            result.push(c);
            return Ok(result);
        }
        if self.value("TargetNodeSelection") == Some("Individual") {
            for group in groups {
                let mut child = c.window(c.start, c.duration);
                child.target = Some(group);
                result.push(child);
            }
            return Ok(result);
        }
        let (effect, _) = definitions(self.source.session, "Pulse", false)?;
        let param = |name: &str| c.params.iter().find(|(k, _)| k.0 == name).map(|p| &p.1);
        let Some(Value::Curve(InlineCurve::Curve { points })) = param("chase_position") else {
            return Err(bad("Missing chase movement"));
        };
        let reverse = matches!(param("reverse"), Some(Value::Bool(true)));
        let descending = points
            .first()
            .zip(points.last())
            .is_some_and(|(a, b)| a.1 > b.1);
        let params: Params = c
            .params
            .iter()
            .filter(|(k, _)| matches!(k.0.as_str(), "gradient" | "pulse_shape"))
            .cloned()
            .collect();
        if param("gradient_mode").is_some() {
            self.note("per-group gradients run over each pulse")
        }
        for (index, target) in groups.iter().enumerate() {
            let i = if reverse {
                n - 1. - index as f32
            } else {
                index as f32
            };
            for turn in 0..turns.ceil() as usize {
                let (start, end) = if spin {
                    let start = turn as f32 + i / n;
                    if start >= turns {
                        continue;
                    }
                    let length = (turns - 1. / n + width).max(width);
                    (start / length, (start + width) / length)
                } else {
                    let (a, b) = if descending {
                        ((i + 1.) / n, i / n)
                    } else {
                        (i / n, (i + 1.) / n)
                    };
                    let Some(enter) = crossing(points, a) else {
                        continue;
                    };
                    let leave = crossing(points, b).unwrap_or(1.);
                    (enter * (1. - width), leave * (1. - width) + width)
                };
                let from = (c.duration.0 as f64 * f64::from(start)).round() as u64;
                let to = ((c.duration.0 as f64 * f64::from(end)).round() as u64).min(c.duration.0);
                let duration = Duration(to.saturating_sub(from));
                if duration.micros() == 0 {
                    continue;
                }
                result.push(Instance {
                    effect,
                    target: Some(target.clone()),
                    start: Duration(c.start.0 + from),
                    duration,
                    params: params.clone(),
                })
            }
        }
        Ok(result)
    }
}
