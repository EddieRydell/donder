use super::*;
use SequenceParamValue as V;
use donder_model::{Definition, Parameter, ResourceKind as R, Type};
use donder_values::{Kind, Scalar};

fn points(items: &[SequenceCurvePoint]) -> Vec<(Float, Float)> {
    items.iter().map(|p| (p.time, p.value)).collect()
}
pub(crate) fn project_points(items: &[(Float, Float)]) -> Vec<SequenceCurvePoint> {
    items
        .iter()
        .map(|&(time, value)| SequenceCurvePoint { time, value })
        .collect()
}

impl AudioCurveSettings {
    /// Both the editor commit and live audio-follow preview need the same curve.
    pub fn curve(&self) -> Result<InlineCurve> {
        Ok(InlineCurve::AudioCurve {
            low: self.low,
            high: self.high,
            attack: duration(self.attack)?,
            release: duration(self.release)?,
            normalization: match self.normalization {
                AudioNormalization::Song => Normalization::Song,
                AudioNormalization::Clip => Normalization::Clip,
                AudioNormalization::None => Normalization::None,
            },
            gain: self.gain,
            floor: self.floor,
            invert: self.invert,
            offset: self.offset,
            response: CurvePoints {
                points: points(&self.response),
            },
        })
    }
}

impl Show<'_> {
    pub(crate) fn reference(&self, id: Id) -> Result<Reference> {
        let doc = self
            .session
            .owner(id)
            .and_then(|d| self.session.document(d))
            .ok_or_else(|| invalid("Missing document"))?;
        Ok(Reference {
            path: doc.path.clone(),
            object_key: self.session.project.names[&id].clone(),
        })
    }
    fn resolve(&self, path: &str, name: &str) -> Result<Link> {
        let id = self
            .session
            .find_address(path, name)
            .ok_or_else(|| invalid(format!("Unknown {name} in {path}")))?;
        Ok(Link { id, member: None })
    }
    fn library(&self, id: Id) -> Result<SequenceLibraryLink> {
        let Reference { path, object_key } = self.reference(id)?;
        Ok(SequenceLibraryLink::Library {
            path,
            display_name: object_key.clone(),
            object_key,
        })
    }
    pub(crate) fn initial(&self, r: &Reference, operator: bool, c: &str) -> Result<(Link, Params)> {
        let script = self.resolve(&r.path, &r.object_key)?;
        let def = self
            .session
            .project
            .definition(&script, operator)
            .map_err(|e| invalid(e.message))?;
        let initial_color = color(c)?;
        let params = def
            .parameters
            .iter()
            .filter(|p| p.default.is_none())
            .map(|p| Ok((p.name.clone(), initial(def, p, initial_color)?)))
            .collect::<Result<_>>()?;
        Ok((script, params))
    }
    pub(crate) fn input(&self, value: &V) -> Result<Value> {
        use SequenceLibraryLink as L;
        Ok(match value {
            V::Int { value } => Value::Integer(*value),
            V::Float { value } => Value::Float(*value),
            V::Bool { value } => Value::Bool(*value),
            V::Text { value } => Value::Text(value.clone()),
            V::Color { value } => Value::Color(color(value)?),
            V::Array { values } => Value::Array(
                values
                    .iter()
                    .map(|v| self.input(v))
                    .collect::<Result<_>>()?,
            ),
            V::Enum { value, fields } => Value::Option(
                value.clone(),
                fields
                    .iter()
                    .map(|f| Ok((Name(f.name.clone()), self.input(&f.value)?)))
                    .collect::<Result<_>>()?,
            ),
            V::Marks { id: Some(id) } => Value::Marks(self.local(&by_id(self.marks, *id)?.name.0)),
            V::Font { value: Some(f) } => Value::Font(Font {
                file: Path(f.file.clone()),
                height: f.height.into(),
            }),
            V::Image { value: Some(i) } => Value::Image(Image {
                file: Path(i.file.clone()),
                size: i.size.into(),
            }),
            V::Marks { id: None } | V::Font { value: None } | V::Image { value: None } => {
                Value::None
            }
            V::Curve { value } => match &value.link {
                L::Library {
                    path, object_key, ..
                } => Value::CurveRef(self.resolve(path, object_key)?),
                L::Inline => Value::Curve(InlineCurve::Curve {
                    points: points(&value.points),
                }),
            },
            V::Gradient { value } => match &value.link {
                L::Library {
                    path, object_key, ..
                } => Value::GradientRef(self.resolve(path, object_key)?),
                L::Inline => Value::Gradient(stops(&value.gradient)?),
            },
            V::AudioCurve { settings } => Value::Curve(settings.curve()?),
        })
    }

    pub(crate) fn project_value(&self, def: &Definition, ty: &Type, v: &Value) -> Result<V> {
        use SequenceLibraryLink::Inline;
        Ok(match v {
            Value::None => match ty {
                Type::Resource(R::Marks) => V::Marks { id: None },
                Type::Resource(R::Font) => V::Font { value: None },
                Type::Resource(R::Image) => V::Image { value: None },
                _ => return Err(invalid("Unexpected empty value")),
            },
            Value::Integer(i) => V::Int { value: *i },
            Value::Float(f) => V::Float { value: *f },
            Value::Bool(b) => V::Bool { value: *b },
            Value::Text(t) => V::Text { value: t.clone() },
            Value::Color(c) => V::Color { value: hex(*c) },
            Value::Option(name, values) => {
                let option = def
                    .variants(ty)
                    .and_then(|vs| vs.iter().find(|v| v.name == *name))
                    .ok_or_else(|| invalid("Unknown option"))?;
                V::Enum {
                    value: name.clone(),
                    fields: values
                        .iter()
                        .map(|(n, v)| {
                            let field = option
                                .fields
                                .iter()
                                .find(|f| f.name == *n)
                                .ok_or_else(|| invalid("Unknown field"))?;
                            Ok(OptionField {
                                name: n.0.clone(),
                                value: self.project_value(def, &field.ty, v)?,
                            })
                        })
                        .collect::<Result<_>>()?,
                }
            }
            Value::Array(items) => {
                let Type::Product(parts) = ty else {
                    return Err(invalid("Expected an array"));
                };
                let Some(Type::Field(_, inner)) = parts.first() else {
                    return Err(invalid("Expected an array type"));
                };
                V::Array {
                    values: items
                        .iter()
                        .map(|v| self.project_value(def, inner, v))
                        .collect::<Result<_>>()?,
                }
            }
            Value::Marks(l) => V::Marks {
                id: Some(
                    self.marks
                        .iter()
                        .position(|m| Some(m.name.0.as_str()) == l.name())
                        .ok_or_else(|| invalid("Unknown marks"))?
                        + 1,
                ),
            },
            Value::Font(f) => V::Font {
                value: Some(FontValue {
                    file: f.file.0.clone(),
                    height: f.height as i32,
                }),
            },
            Value::Image(i) => V::Image {
                value: Some(ImageValue {
                    file: i.file.0.clone(),
                    size: i.size as i32,
                }),
            },
            Value::Curve(curve) => curve_value(curve),
            Value::Gradient(g) => gradient(&g.space, &g.stops, Inline),
            Value::CurveRef(l) => {
                let Ok(Declaration::Curve(c)) = self.session.project.get(l.id) else {
                    return Err(invalid("Expected curve"));
                };
                V::Curve {
                    value: SequenceCurveValue {
                        link: self.library(l.id)?,
                        points: project_points(&c.points),
                    },
                }
            }
            Value::GradientRef(l) => {
                let Ok(Declaration::Gradient(g)) = self.session.project.get(l.id) else {
                    return Err(invalid("Expected gradient"));
                };
                gradient(&g.space, &g.stops, self.library(l.id)?)
            }
        })
    }
}
pub(crate) fn initial(def: &Definition, p: &Parameter, c: Color) -> Result<Value> {
    if let Some(v) = &p.default {
        return Ok(v.clone());
    }
    Ok(match &p.ty {
        Type::Scalar(Kind::Int) => Value::Integer(match p.range {
            Some((Scalar::Int(lo), Scalar::Int(hi))) => 0.clamp(lo, hi),
            _ => 0,
        }),
        Type::Scalar(Kind::Float) => Value::Float(match p.range {
            Some((Scalar::Float(lo), Scalar::Float(hi))) => 0f32.clamp(
                lo.get().ok_or_else(|| invalid("Invalid minimum"))?,
                hi.get().ok_or_else(|| invalid("Invalid maximum"))?,
            ),
            _ => 0.,
        }),
        Type::Scalar(Kind::Color) => Value::Color(c),
        Type::Scalar(Kind::Bool) => Value::Bool(false),
        Type::Text => Value::Text(String::new()),
        Type::Resource(R::Curve) => Value::Curve(InlineCurve::Curve {
            points: vec![(0., 1.), (1., 0.)],
        }),
        Type::Resource(R::Gradient) => Value::Gradient(GradientStops {
            space: GradientSpace::LinearRgb,
            stops: vec![(0., c), (1., c)],
        }),
        Type::Resource(R::Image | R::Font | R::Marks) => Value::None,
        Type::Enum(_) => {
            let v = def
                .variants(&p.ty)
                .and_then(|v| v.first())
                .ok_or_else(|| invalid("Empty option"))?;
            Value::Option(
                v.name.clone(),
                v.fields
                    .iter()
                    .map(|f| Ok((f.name.clone(), initial(def, f, c)?)))
                    .collect::<Result<_>>()?,
            )
        }
        Type::Product(_) => Value::Array(vec![]),
        _ => return Err(invalid("Invalid parameter type")),
    })
}

pub(crate) fn gradient(
    s: &GradientSpace,
    stops: &[(Float, Color)],
    link: SequenceLibraryLink,
) -> V {
    V::Gradient {
        value: SequenceGradientValue {
            gradient: SequenceGradient {
                space: match s {
                    GradientSpace::LinearRgb => SequenceGradientSpace::LinearRgb,
                    GradientSpace::Hsv => SequenceGradientSpace::Hsv,
                    GradientSpace::Oklab => SequenceGradientSpace::Oklab,
                },
                stops: stops
                    .iter()
                    .map(|&(time, c)| SequenceGradientStop {
                        time,
                        value: hex(c),
                    })
                    .collect(),
            },
            link,
        },
    }
}
pub(crate) fn curve_value(curve: &InlineCurve) -> V {
    use SequenceLibraryLink::Inline;
    match curve {
        InlineCurve::Curve { points } => V::Curve {
            value: SequenceCurveValue {
                link: Inline,
                points: project_points(points),
            },
        },
        InlineCurve::AudioCurve {
            low,
            high,
            attack,
            release,
            normalization,
            gain,
            floor,
            invert,
            offset,
            response,
        } => V::AudioCurve {
            settings: AudioCurveSettings {
                low: *low,
                high: *high,
                attack: seconds(*attack),
                release: seconds(*release),
                normalization: match normalization {
                    Normalization::Song => AudioNormalization::Song,
                    Normalization::Clip => AudioNormalization::Clip,
                    Normalization::None => AudioNormalization::None,
                },
                gain: *gain,
                floor: *floor,
                invert: *invert,
                offset: *offset,
                response: project_points(&response.points),
            },
        },
    }
}

pub(crate) fn stops(g: &SequenceGradient) -> Result<GradientStops> {
    Ok(GradientStops {
        space: match g.space {
            SequenceGradientSpace::LinearRgb => GradientSpace::LinearRgb,
            SequenceGradientSpace::Hsv => GradientSpace::Hsv,
            SequenceGradientSpace::Oklab => GradientSpace::Oklab,
        },
        stops: g
            .stops
            .iter()
            .map(|p| Ok((p.time, color(&p.value)?)))
            .collect::<Result<_>>()?,
    })
}
