use super::*;

mod numbers;

fn font_properties(font: &Xml) -> (String, f32) {
    let serialized = font.value("SerializeFontAttribute").unwrap_or_default();
    let mut pieces = serialized.split([',', ';']).map(str::trim);
    let family = pieces
        .next()
        .filter(|s| !s.is_empty())
        .or_else(|| font.value("FontFamily"))
        .or_else(|| font.value("Name"))
        .or_else(|| font.value("FamilyName"))
        .unwrap_or_default();
    let size = pieces
        .next()
        .or_else(|| font.value("Size"))
        .and_then(|s| s.trim_end_matches("pt").parse::<f32>().ok())
        .filter(|p| p.is_finite() && *p > 0.)
        .unwrap_or(12.);
    let style = match (serialized.contains("Bold"), serialized.contains("Italic")) {
        (true, true) => "bi",
        (true, false) => "bd",
        (false, true) => "i",
        _ => "",
    };
    let name = font
        .value("FileName")
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{family}{style}.ttf"));
    (name, size * 96. / 72. * 1.15)
}

impl<'a> Settings<'a, '_> {
    pub(super) fn read(&mut self, p: &Parameter, top: bool) -> Result<Value, Error> {
        let name = p.name.0.as_str();
        let value = match &p.ty {
            Type::Scalar(Kind::Float | Kind::Int) => self.number(p, top),
            Type::Scalar(Kind::Bool) => self.boolean(name),
            Type::Scalar(Kind::Color) => self
                .input(name)
                .and_then(|n| self.attempt(color(n).map(Value::Color))),
            Type::Text => None,
            Type::Resource(ResourceKind::Marks) => {
                Some(self.marks().cloned().map_or(Value::None, Value::Marks))
            }
            Type::Resource(ResourceKind::Font) => Some(self.font()?),
            Type::Resource(ResourceKind::Image) => Some(self.picture()?),
            Type::Resource(ResourceKind::Gradient) => Some(self.paint(name)),
            Type::Resource(ResourceKind::Curve) => Some(self.envelope(name)),
            Type::Product(parts) => {
                let [Type::Field(_, item), _] = parts.as_slice() else {
                    return Err(bad("Expected an array parameter"));
                };
                Some(self.array(name, item))
            }
            Type::Enum(_) => self.option(p)?,
            _ => {
                return Err(bad(format!(
                    "Unexpected library parameter type for {}.{name}",
                    self.effect
                )));
            }
        };
        value
            .or_else(|| p.default.clone())
            .ok_or_else(|| bad(format!("Missing required parameter {}.{name}", self.effect)))
    }
    fn attempt(&mut self, result: Result<Value, Error>) -> Option<Value> {
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                self.note(format!("{e}, using default"));
                None
            }
        }
    }
    fn input(&mut self, name: &str) -> Option<&'a Xml> {
        let source = match (self.effect, name) {
            ("Pulse", "pulse_shape") if typed(self.source.data) == "StrobeData" => "IntensityCurve",
            ("Pulse", "pulse_shape") => "LevelCurve",
            ("Wipe" | "RadialWipe", "pulse_shape") => "Curve",
            ("Pulse", "gradient") if typed(self.source.data) == "StrobeData" => "Colors",
            ("Text" | "Picture", "gradient") => "Colors",
            ("Meter" | "MeterBar" | "MeterHistory", "gradient") => "MeterColorGradient",
            ("Fireworks", "colors") => "ColorGradients",
            ("Countdown", "colors") => "GradientColors",
            ("Picture", "colors") => "ColorEffect",
            ("Picture", "motion") => "EffectType",
            ("Text" | "Countdown", "movement") => "Direction",
            ("Fireworks", "source") => "FireworksSource",
            ("Spirograph", "color_type") | (_, "wash_type" | "garland_type") => "Type",
            ("Meteors", "movement") => "MeteorMovement",
            ("Snowflakes", "movement") => "SnowflakeMovement",
            ("Shapes", "source") => "ShapeSource",
            ("Shapes", "fill_colors") => "FirstFillColors",
            ("Shapes", "shape") => "GeometricShapesList",
            ("Snowflakes", "outer_colors") => "OutSideColor",
            ("Snowflakes", "inner_colors") => "InnerColor",
            ("Snowflakes", "flake_type") => "SnowflakeType",
            ("Snowflakes", "forty_five") => "PointFlake45",
            ("Shapes" | "Snowflakes", "fade") => "FadeType",
            ("Shapes", "grow") => "RemoveShape",
            (_, "light_color") => "Color",
            (_, "gradient") => "ColorGradient",
            (_, "background") => "BackgroundColor",
            (_, "levels") if self.effect.starts_with("Meter") => "IntensityCurve",
            (_, "levels") => "Colors",
            (_, "intensity_curve") => "LevelCurve",
            (_, "pulse_shape") => "PulseCurve",
            (_, "chase_position") => "ChaseMovement",
            (_, "wipe_position") => "MovementCurve",
            (_, "reverse") if self.effect == "Spin" => "ReverseSpin",
            (_, "reverse") => "ReverseDirection",
            (_, "extend_to_start") => "ExtendPulseToStart",
            (_, "extend_to_end") => "ExtendPulseToEnd",
            (_, "gradient_mode") => "ColorHandling",
            (_, "positioning") => "TargetPositioning",
            (_, "motion") => "MovementType",
            (_, "individual_elements") => "IndividualChannels",
            (_, "random_reach") => "RandomVelocity",
            (_, "count_per_lane") => "CountPerString",
            (_, "ground") => "EnableGroundLevel",
            (_, "start_position") => "MeteorStartPosition",
            (_, "blade_type") => "PinWheelBladeType",
            (_, "timing") => "AlternatingMode",
            (_, "tail_taper") => "TailTaperCurve",
            (_, "ground_level") => "GroundLevelCurve",
            _ => name,
        };
        self.field(source).or_else(|| self.field(name))
    }
    fn boolean(&mut self, name: &str) -> Option<Value> {
        if self.source.version == 2
            && matches!(
                (self.effect, name),
                ("Fireworks", "random_particles" | "random_reach")
                    | ("Snowflakes", "random_brightness")
            )
        {
            return Some(Value::Bool(false));
        }
        if name == "reverse"
            && self.source.version < 7
            && matches!(self.effect, "Wipe" | "RadialWipe")
        {
            return Some(Value::Bool(matches!(
                self.value("Direction"),
                Some("In" | "Left" | "Up")
            )));
        }
        let n = self.input(name)?;
        match n.text.trim().parse() {
            Ok(v) => Some(Value::Bool(v)),
            Err(_) => {
                self.note(format!("invalid {}, using default", n.name));
                None
            }
        }
    }
    fn option(&mut self, p: &Parameter) -> Result<Option<Value>, Error> {
        let name = p.name.0.as_str();
        let raw = match (self.effect, name) {
            ("Wipe" | "RadialWipe", "mode") => {
                Some(match (self.flag("WipeOn"), self.flag("WipeOff")) {
                    (true, true) => "OnOff",
                    (true, false) => "On",
                    (false, true) => "Off",
                    _ => "Pass",
                })
            }
            ("RadialWipe", "shape") => self.value("Direction").map(|dir| match dir {
                "In" | "Out" => "Burst",
                s => s,
            }),
            ("Picture", "fit") => Some(if self.flag("StretchToGrid") {
                "Stretch"
            } else if self.flag("ScaleToGrid") {
                "Fit"
            } else {
                "Scale"
            }),
            ("Fireworks", "source") if self.source.version == 2 && self.flag("EnableAudio") => {
                Some("Audio")
            }
            _ => self.input(name).map(|n| n.text.trim()),
        };
        let Some(raw) = raw else { return Ok(None) };
        let alias = match raw {
            "GradientAcrossItems" | "ColorAcrossItems" => "AcrossItems",
            "GradientThroughWholeEffect" | "GradientThroughEffect" | "ColorThroughEffect" => {
                "ThroughEffect"
            }
            "TimeInterval" => "Interval",
            "MarkCollection" => "Marks",
            "GradientForEachPulse" | "ColorAcrossPulse" | "StaticColor" => "PerPulse",
            "String" => "Strings",
            "Location" => "Locations",
            "Backward" => "Backwards",
            _ => raw,
        };
        let option = self
            .def
            .variants(&p.ty)
            .unwrap_or_default()
            .iter()
            .find(|v| {
                key(&v.name) == key(raw)
                    || key(&v.name) == key(alias)
                    || v.name == format!("Type{alias}")
            });
        let Some(option) = option else {
            self.note(format!("{name} '{raw}' approximated by library default"));
            return Ok(None);
        };
        let fields = option
            .fields
            .iter()
            .map(|f| Ok((f.name.clone(), self.read(f, false)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Some(Value::Option(option.name.clone(), fields)))
    }
    fn paint(&mut self, name: &str) -> Value {
        if matches!(self.effect, "Chase" | "Spin")
            && self.value("ColorHandling") == Some("StaticColor")
            && let Some(n) = self.field("StaticColor")
        {
            return match color(n) {
                Ok(c) => Value::Gradient(solid(c)),
                Err(e) => {
                    self.note(format!("{e}, using white"));
                    Value::Gradient(solid([255; 3]))
                }
            };
        }
        if let Some(n) = self.input(name) {
            let entry = n
                .children
                .iter()
                .find(|g| g.name == "ColorGradient")
                .unwrap_or(n);
            match gradient(entry) {
                Ok(g) => return Value::Gradient(g),
                Err(e) => self.note(format!("{e}, using solid color")),
            }
        }
        let rgb = self
            .field("StaticColor")
            .and_then(|n| color(n).ok())
            .unwrap_or([255; 3]);
        Value::Gradient(solid(rgb))
    }
    fn envelope(&mut self, name: &str) -> Value {
        if let Some(n) = self.input(name) {
            if n.child("Points").is_some_and(|p| p.children.is_empty()) {
                return shape(vec![(0., 1.)]);
            }
            match curve(n) {
                Ok(points) if points.iter().all(|(_, y)| (0.0..=1.).contains(y)) => {
                    return shape(points);
                }
                Ok(_) => self.note(format!("{name} curve outside unit interval, using default")),
                Err(e) => self.note(format!("{e}, using default curve")),
            }
        }
        if typed(self.source.data) == "StrobeData" {
            return shape(vec![(0., 0.), (0.5, 1.), (1., 0.)]);
        }
        let low = if matches!(
            name,
            "chase_position"
                | "wipe_position"
                | "position_curve"
                | "radius_curve"
                | "dissolve_curve"
        ) {
            0.
        } else {
            1.
        };
        shape(vec![(0., low), (1., 1.)])
    }
    fn array(&mut self, name: &str, item: &Type) -> Value {
        let mut items = Vec::new();
        if self.source.version == 2 && self.effect == "Snowflakes" {
            let source = if name == "outer_colors" {
                "OuterColor"
            } else {
                "CenterColor"
            };
            if let Some(c) = self.field(source) {
                match color(c) {
                    Ok(rgb) => return Value::Array(vec![Value::Gradient(solid(rgb))]),
                    Err(e) => self.note(format!("{e}, using white")),
                }
            }
        }
        if let Some(n) = self.input(name) {
            for entry in &n.children {
                if let Type::Resource(ResourceKind::Curve) = item {
                    let Some(c) = entry.child("Curve").or_else(|| entry.child("LevelCurve")) else {
                        continue;
                    };
                    match curve(c) {
                        Ok(p) => items.push(shape(p)),
                        Err(e) => {
                            self.note(format!("{e}, using full level"));
                            items.push(shape(vec![(0., 1.)]))
                        }
                    }
                } else {
                    let g = entry
                        .child("ColorGradient")
                        .or_else(|| entry.child("Gradient"))
                        .unwrap_or(entry);
                    let value = if self.source.version == 2
                        && matches!(self.effect, "Fireworks" | "Snowflakes")
                    {
                        color(g).map(solid)
                    } else {
                        gradient(g)
                    };
                    match value {
                        Ok(g) => items.push(Value::Gradient(g)),
                        Err(e) => {
                            self.note(format!("{e}, using white"));
                            items.push(Value::Gradient(solid([255; 3])))
                        }
                    }
                }
            }
        }
        if items.is_empty() {
            items.push(if matches!(item, Type::Resource(ResourceKind::Curve)) {
                shape(vec![(0., 1.)])
            } else {
                Value::Gradient(solid([255; 3]))
            });
        }
        Value::Array(items)
    }
    fn font(&mut self) -> Result<Value, Error> {
        let Some(font) = self.field("Font") else {
            self.note("missing font");
            return Ok(Value::None);
        };
        let (path, height) = font_properties(font);
        let asset = self
            .source
            .files
            .asset("fonts", &path, self.source.report)?;
        Ok(asset.map_or(Value::None, |file| {
            Value::Font(Font {
                file,
                height: height.round().clamp(1., 256.) as i64,
            })
        }))
    }
    fn picture(&mut self) -> Result<Value, Error> {
        if typed(self.source.data) == "LipSyncData" {
            return Ok(Value::None);
        }
        let Some(path) = self.value("FileName") else {
            self.note("built-in image unavailable");
            return Ok(Value::None);
        };
        let grid = if typed(self.source.data) == "GlediatorData" {
            let rows = self.source.members;
            let mut height = rows.first().map_or(0, Vec::len);
            let mut width = rows.len();
            if self.value("Orientation") == Some("Horizontal") {
                std::mem::swap(&mut width, &mut height);
            }
            Some(assets::Grid {
                width: u32::try_from(width).map_err(|_| bad("Glediator width too large"))?,
                height: u32::try_from(height).map_err(|_| bad("Glediator height too large"))?,
                interval_ms: self.source.interval_ms.round().max(1.) as u32,
            })
        } else {
            None
        };
        let asset = self
            .source
            .files
            .stage("images", path, self.source.report, grid)?;
        Ok(asset.map_or(Value::None, |file| Value::Image(Image { file, size: 256 })))
    }
}
