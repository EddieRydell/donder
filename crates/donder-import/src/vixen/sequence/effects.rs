use super::super::{color, curve, gradient};
use super::*;
use donder_values::{Kind, Scalar, TEXT_LIMIT};

mod chase;
mod parameters;
mod timing;

pub(super) struct Source<'a> {
    pub session: &'a ProjectSession,
    pub data: &'a Xml,
    pub version: u8,
    pub interval_ms: f32,
    pub mark_ids: &'a BTreeMap<String, Link>,
    pub marks: &'a [MarkCollection],
    pub files: &'a mut assets::Files,
    pub report: &'a mut Report,
    pub members: &'a [Vec<usize>],
    pub mapping: &'a mapping::Mapping,
    pub target: &'a str,
}
pub(super) struct Instance {
    pub effect: Id,
    pub params: Params,
    pub start: Duration,
    pub duration: Duration,
    pub target: Option<String>,
}
fn key(name: &str) -> String {
    name.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}
fn solid(color: Color) -> GradientStops {
    GradientStops {
        space: GradientSpace::LinearRgb,
        stops: vec![(0., color)],
    }
}
fn shape(points: Vec<(f32, f32)>) -> Value {
    Value::Curve(InlineCurve::Curve { points })
}
fn text(s: &str) -> Value {
    Value::Text(s.chars().take(TEXT_LIMIT).collect())
}

// Resolve source fields against checked parameters of the actual library.
// Unknown fields remain in the report even if another field supplied a value.
struct Settings<'a, 'b> {
    source: &'b mut Source<'a>,
    effect: &'a str,
    def: &'a Definition,
    used: BTreeSet<&'a str>,
    duration: Duration,
}
impl<'a> Source<'a> {
    pub(super) fn convert(
        &mut self,
        start: Duration,
        duration: Duration,
    ) -> Result<Vec<Instance>, Error> {
        let original = typed(self.data).trim_end_matches("Data");
        let requested = match original {
            "Wipe"
                if matches!(
                    self.data.value("Direction"),
                    Some("In" | "Out" | "Circle" | "Diamond" | "Burst")
                ) =>
            {
                "RadialWipe"
            }
            "CandleFlicker" => "Candle",
            "Balls" => "Ball",
            "VUMeter" => "Meter",
            "VerticalMeter" => "MeterBar",
            "Waveform" => "MeterHistory",
            "Nutcracker" if self.data.descendants().any(|n| key(&n.text) == "colorwash") => {
                "Colorwash"
            }
            "LipSync"
                if self.data.value("MappingType") == Some("Map")
                    || self
                        .data
                        .value("PhonemeMapping")
                        .is_some_and(|s| self.mapping.matrices.contains(s)) =>
            {
                "Picture"
            }
            "LipSync" => "SetLevel",
            "Glediator" => "Picture",
            "Strobe"
                if self.data.value("StrobeMode") == Some("Advanced")
                    || self
                        .data
                        .value("StrobeSource")
                        .is_some_and(|s| s.contains("Mark")) =>
            {
                "Pulse"
            }
            n => n,
        };
        let script = self.session.project.scripts.iter().find_map(|(id, def)| {
            let name = &self.session.project.names[id];
            (!def.operator && name.eq_ignore_ascii_case(requested)).then_some(name.as_str())
        });
        let Some(effect) = script else {
            self.report
                .messages
                .push(format!("Dropped unsupported Vixen {original}"));
            return Ok(Vec::new());
        };
        let (id, def) = definitions(self.session, effect, false)?;
        let mut settings = Settings {
            source: self,
            effect,
            def,
            used: BTreeSet::new(),
            duration,
        };
        let mut params = Vec::new();
        for p in &def.parameters {
            let value = settings.read(p, true)?;
            if Some(&value) != p.default.as_ref() {
                params.push((p.name.clone(), value))
            }
        }
        let mut instances = vec![Instance {
            effect: id,
            target: None,
            params,
            start,
            duration,
        }];
        if matches!(effect, "Meter" | "MeterBar" | "MeterHistory") && settings.flag("Normalize") {
            settings.normalize(&mut instances[0]);
        }
        match original {
            "Chase" | "Spin" => instances = settings.chase(instances.remove(0))?,
            "Text" => instances = settings.lines(instances.remove(0)),
            "LipSync" => instances = settings.phonemes(instances.remove(0))?,
            "Strobe" if effect == "Pulse" => instances = settings.flashes(instances.remove(0))?,
            "Nutcracker" => settings.palette(&mut instances[0]),
            _ => {}
        }
        let unhandled: Vec<_> = settings
            .source
            .data
            .children
            .iter()
            .map(|n| n.name.as_str())
            .filter(|name| {
                !matches!(*name, "ModuleInstanceId" | "ModuleTypeId")
                    && !settings.used.contains(name)
            })
            .collect();
        if !unhandled.is_empty() {
            settings.note(format!(
                "settings approximated by library defaults: {}",
                unhandled.join(", ")
            ))
        }
        Ok(instances)
    }
}
impl<'a> Settings<'a, '_> {
    fn normalize(&mut self, clip: &mut Instance) {
        let scalar = |name: &str| {
            let value = clip
                .params
                .iter()
                .find(|p| p.0.0 == name)
                .map(|p| &p.1)
                .or_else(|| self.def.parameter(name)?.default.as_ref());
            match value {
                Some(Value::Float(n)) => *n,
                _ => 0.,
            }
        };
        let argument = |name: &str| donder_values::Number::new(scalar(name));
        let analysis = donder_model::prepared::Analysis::Level {
            low: argument("low"),
            high: argument("high"),
            attack: argument("attack"),
            decay: argument("decay"),
        };
        let gain = scalar("gain");
        match self.source.files.peak(analysis, clip.start, clip.duration) {
            Ok(peak) if peak > 0. => self.set(
                clip,
                "gain",
                Value::Float((gain - 20. * peak.log10()).clamp(-100., 100.)),
            ),
            Ok(_) => self.note("silent meter window, leaving gain unchanged"),
            Err(e) => self.note(format!("{e}, leaving meter gain unchanged")),
        }
    }
    fn note(&mut self, msg: impl std::fmt::Display) {
        self.source
            .report
            .messages
            .push(format!("{}: {msg}", typed(self.source.data)))
    }
    fn field(&mut self, name: &str) -> Option<&'a Xml> {
        let k = key(name);
        let n = self
            .source
            .data
            .children
            .iter()
            .find(|n| key(&n.name) == k)?;
        self.used.insert(&n.name);
        Some(n)
    }
    fn value(&mut self, name: &str) -> Option<&'a str> {
        self.field(name)
            .map(|n| n.text.trim())
            .filter(|s| !s.is_empty())
    }
    fn float(&mut self, name: &str, default: f32) -> f32 {
        let Some(raw) = self.value(name) else {
            return default;
        };
        if let Ok(x) = raw.parse::<f32>()
            && x.is_finite()
        {
            return x;
        }
        self.note(format!("invalid {name} '{raw}', using {default}"));
        default
    }
    fn flag(&mut self, name: &str) -> bool {
        self.value(name) == Some("true")
    }
    fn marks(&mut self) -> Option<&'a Link> {
        let id = guid(self.value("MarkCollectionId")?);
        let found = self.source.mark_ids.get(&id);
        if found.is_none() && id.chars().any(|c| c != '0' && c != '-') {
            self.note(format!("missing mark collection {id}"))
        }
        found
    }
    fn set(&self, instance: &mut Instance, name: &str, value: Value) {
        if let Some((_, v)) = instance.params.iter_mut().find(|(n, _)| n.0 == name) {
            *v = value;
            return;
        }
        let index = self
            .def
            .parameters
            .iter()
            .position(|p| p.name.0 == name)
            .expect("standard effect parameter");
        let before = instance
            .params
            .iter()
            .take_while(|(n, _)| self.def.parameters[..index].iter().any(|p| &p.name == n))
            .count();
        instance.params.insert(before, (Name(name.into()), value));
    }
}
