//! Effects whose authored windows expand to several clips.
use super::*;

impl Instance {
    pub(super) fn window(&self, start: Duration, duration: Duration) -> Self {
        Self {
            effect: self.effect,
            target: self.target.clone(),
            params: self.params.clone(),
            start,
            duration,
        }
    }
}

impl Settings<'_, '_> {
    fn windows(&mut self, c: &Instance) -> Vec<(Duration, Duration, String)> {
        let Some(link) = self.marks() else {
            return Vec::new();
        };
        let Some(collection) = self
            .source
            .marks
            .iter()
            .find(|m| Some(m.name.0.as_str()) == link.name())
        else {
            return Vec::new();
        };
        let mut marks: Vec<_> = collection.times.iter().collect();
        marks.sort_by_key(|m| m.0);
        marks
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let start = m.0.max(c.start);
                let end = Duration(c.start.0 + c.duration.0);
                let stop = if m.1.0 == 0 {
                    marks.get(i + 1).map_or(end, |n| n.0)
                } else {
                    Duration(m.0.0.saturating_add(m.1.0))
                };
                let d = Duration(stop.min(end).0.checked_sub(start.0)?);
                (d.micros() > 0).then(|| (start, d, m.2.clone().unwrap_or_default()))
            })
            .collect()
    }
    pub(super) fn lines(&mut self, c: Instance) -> Vec<Instance> {
        let mut result = Vec::new();
        let windows = if self.value("TextSource").is_some_and(|s| s.contains("Mark")) {
            self.windows(&c)
        } else {
            let lines = self
                .field("Text")
                .map(|n| {
                    n.children
                        .iter()
                        .map(|l| l.text.clone())
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default();
            vec![(c.start, c.duration, lines)]
        };
        let speed = self.float("Speed", 1.).clamp(0., 100.);
        for (start, duration, message) in windows {
            let lines: Vec<_> = message.lines().take(64).collect();
            let block = lines
                .iter()
                .max_by_key(|l| l.chars().count())
                .copied()
                .unwrap_or_default();
            if message.lines().count() > 64 || block.chars().count() > TEXT_LIMIT {
                self.note("text truncated to library limits")
            }
            for (i, line) in lines.iter().enumerate() {
                let mut clip = c.window(start, duration);
                for (key, value) in [
                    ("message", text(line)),
                    ("block", text(block)),
                    ("lines", Value::Integer(lines.len() as i32)),
                    ("line", Value::Integer(i as i32)),
                    (
                        "speed",
                        Value::Float(speed * duration.0 as f32 / c.duration.0 as f32),
                    ),
                    (
                        "phase",
                        Value::Float(
                            (speed * (start.0 - c.start.0) as f32 / c.duration.0 as f32).fract(),
                        ),
                    ),
                ] {
                    self.set(&mut clip, key, value)
                }
                result.push(clip)
            }
        }
        if result.is_empty() {
            self.note("no text lines in effect window")
        }
        result
    }
    pub(super) fn phonemes(&mut self, c: Instance) -> Result<Vec<Instance>, Error> {
        let mut windows = if self
            .value("LipSyncMode")
            .is_some_and(|s| s.contains("Mark"))
        {
            let mut out = self.windows(&c);
            if !self.flag("AllowMarkGaps") {
                let mut last = c.start.0;
                let mut rests = Vec::new();
                for (start, duration, _) in &out {
                    if start.0 > last + 10_000_000 {
                        rests.push((Duration(last), Duration(start.0 - last), "REST".into()))
                    }
                    last = last.max(start.0 + duration.0);
                }
                let end = c.start.0 + c.duration.0;
                if end > last + 10_000_000 {
                    rests.push((Duration(last), Duration(end - last), "REST".into()))
                }
                out.extend(rests);
                out.sort_by_key(|m| m.0);
            }
            out
        } else {
            vec![(
                c.start,
                c.duration,
                self.value("StaticPhoneme").unwrap_or_default().to_string(),
            )]
        };
        for (_, _, label) in &mut windows {
            label.make_ascii_uppercase()
        }
        let mut clips = Vec::new();
        if self.effect == "Picture" {
            let mapping = self.value("PhonemeMapping").unwrap_or_default();
            let level = self.float("Level", 100.).clamp(0., 100.) / 100.;
            for (t, d, label) in windows {
                if !matches!(
                    label.as_str(),
                    "AI" | "E" | "ETC" | "FV" | "L" | "MBP" | "O" | "REST" | "U" | "WQ"
                ) {
                    self.note(format!("unknown phoneme '{label}'"));
                    continue;
                }
                let path = format!("Module Data Files/LipSync/{mapping}/{label}.bmp");
                if let Some(file) = self
                    .source
                    .files
                    .asset("images", &path, self.source.report)?
                {
                    let mut clip = c.window(t, d);
                    self.set(
                        &mut clip,
                        "picture",
                        Value::Image(Image { file, size: 256 }),
                    );
                    self.set(&mut clip, "intensity", Value::Float(level));
                    clips.push(clip);
                }
            }
        } else if let Some(parts) = self.source.mapping.targets.get(self.source.target) {
            let outlines = self.value("ShowOutline") != Some("false");
            let eyes = self.value("EyeMode").unwrap_or("Open");
            for part in parts {
                let mut part_clip = c.window(c.start, c.duration);
                part_clip.target = Some(part.target.clone());
                self.set(&mut part_clip, "light_color", Value::Color(part.light));
                if (outlines && part.components.contains("OUTLINES"))
                    || (eyes == "Open" && part.components.contains("EYESOPEN"))
                    || (eyes == "Closed" && part.components.contains("EYESCLOSED"))
                {
                    clips.push(part_clip)
                } else {
                    for (t, d, label) in &windows {
                        if part.phonemes.contains(label) {
                            clips.push(part_clip.window(*t, *d))
                        }
                    }
                }
            }
        }
        if clips.is_empty() {
            self.note("no matched face components or images for phoneme windows")
        }
        Ok(clips)
    }
    fn timing_curve(&mut self, name: &str, default: f32) -> Vec<(f32, f32)> {
        self.field(name)
            .and_then(|n| match curve(n) {
                Ok(points) => Some(points),
                Err(e) => {
                    self.note(e);
                    None
                }
            })
            .unwrap_or_else(|| vec![(0., default)])
    }
    pub(super) fn flashes(&mut self, c: Instance) -> Result<Vec<Instance>, Error> {
        let period = self.float("CycleTime", 150.).clamp(3., 60000.);
        let on = self.timing_curve("OnTimeCurve", 0.5);
        let variation = self.timing_curve("CycleVariationCurve", 1.);
        let at = |points: &[(f32, f32)], offset: u64| {
            let x = offset as f32 / c.duration.0 as f32;
            let i = points.partition_point(|p| p.0 <= x);
            if i == 0 {
                return points[0].1.clamp(0., 1.);
            }
            let (a, y) = points[i - 1];
            let Some(&(b, z)) = points.get(i) else {
                return y.clamp(0., 1.);
            };
            (y + (z - y) * ((x - a) / (b - a))).clamp(0., 1.)
        };
        let mut flashes = Vec::new();
        let source = self.value("StrobeSource").unwrap_or_default();
        let windows = if source.contains("Mark") {
            self.windows(&c)
        } else {
            vec![(c.start, c.duration, String::new())]
        };
        for (start, duration, label) in windows {
            let end = start.0 + duration.0;
            let mut current = start.0;
            while current < end {
                let offset = current - c.start.0;
                let cycle = match source {
                    "MarkCollectionLabelDuration" => duration.0,
                    "MarkCollectionLabel" => match label.parse::<u32>() {
                        Ok(ms) if ms > 0 => u64::from(ms) * 1_000_000,
                        _ => {
                            self.note(format!("invalid flash period '{label}'"));
                            break;
                        }
                    },
                    _ => {
                        ((1. + (period - 1.) * at(&variation, offset)) * 1_000_000.).round() as u64
                    }
                };
                let width = (cycle as f64 * f64::from(at(&on, offset))).round() as u64;
                let d = Duration(width.min(end - current));
                if d.micros() > 0 {
                    flashes
                        .try_reserve(1)
                        .map_err(|_| bad("Too many flashes"))?;
                    flashes.push(c.window(Duration(current), d))
                }
                current += cycle;
            }
        }
        if flashes.is_empty() {
            self.note("no flashes in effect window")
        }
        Ok(flashes)
    }
    pub(super) fn palette(&mut self, c: &mut Instance) {
        let speed = self.float("Speed", 1.).clamp(0., 100.);
        let count = self.float("Count", 1.).max(0.);
        let Some(palette) = self.field("Palette").or_else(|| self.field("Colors")) else {
            self.note("missing color palette");
            return;
        };
        let colors: Vec<_> = palette
            .children
            .iter()
            .filter_map(|n| color(n).ok())
            .collect();
        if colors.is_empty() {
            self.note("empty color palette");
            return;
        }
        let step = 1e10 / (self.duration.0 as f32 * speed.max(0.01));
        let mut stops = Vec::new();
        for i in 0..=(1. / step).ceil() as usize {
            if count < 10. && i as f32 > count * (colors.len() - 1) as f32 {
                break;
            }
            stops.push(((i as f32 * step).min(1.), colors[i % colors.len()]));
        }
        self.set(
            c,
            "gradient",
            Value::Gradient(GradientStops {
                space: GradientSpace::LinearRgb,
                stops,
            }),
        );
    }
}
