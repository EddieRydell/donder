//! A mapped effect's clips, in the standard library's terms, checked against
//! the library's own declarations when they become the project's clips.

use super::values::VixenCurve;
use crate::setup::ImportError;
use camino::Utf8PathBuf;
use donder_language::surface::{ParamDecl, ParamRange};
use donder_language::{
    TargetScope, values::Color, values::Curve, values::CurvePoint, values::Gradient, values::Type,
};
use donder_model::{
    AssetId, Clip, ClipContent, ClipId, CurveValue, Effect, FixtureId, FontFace, GradientValue,
    ImageSource, LayerId, MarkCollectionId, ParamValue, Placement, ScriptId,
};
use indexmap::IndexMap;
use std::collections::HashMap;
use std::time::Duration;

/// A parameter's value, before it meets its declaration.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Value {
    Float(f64),
    Int(i64),
    Bool(bool),
    /// An enum option without fields.
    Option(&'static str),
    /// An enum option and its fields' values; fields left out take their
    /// defaults.
    Variant(&'static str, Vec<(&'static str, Value)>),
    Color(Color),
    Gradient(Gradient),
    Gradients(Vec<Gradient>),
    /// A curve parameter's curve, values 0..1 of its range.
    Curve(Curve),
    Curves(Vec<Curve>),
    /// A number that changes over the clip: `(position 0..1, value)` in the
    /// parameter's own units, which becomes a curve value of its range.
    Over(Vec<(f64, f64)>),
    Marks(Option<MarkCollectionId>),
    Text(String),
    /// A font file of the project, by its project-relative path, drawn at a
    /// line height in pixels.
    Font {
        file: Utf8PathBuf,
        height: u32,
    },
    /// An image file of the project, by its project-relative path, scaled so
    /// its longer side is at most `size` pixels.
    Image {
        file: Utf8PathBuf,
        size: u32,
    },
}

impl Value {
    /// The project files the value names.
    pub(crate) fn assets(&self) -> Vec<&Utf8PathBuf> {
        match self {
            Self::Font { file, .. } | Self::Image { file, .. } => vec![file],
            Self::Variant(_, fields) => fields
                .iter()
                .flat_map(|(_, value)| value.assets())
                .collect(),
            _ => Vec::new(),
        }
    }

    /// A number that follows a Vixen curve over the clip, each value mapped
    /// into the parameter's units by `map`; constant when the curve is.
    pub(crate) fn follow(curve: &VixenCurve, map: impl Fn(f64) -> f64) -> Self {
        match curve.constant() {
            Some(value) => Self::Float(map(value)),
            None => Self::Over(
                curve
                    .normalized()
                    .points
                    .iter()
                    .map(|point| {
                        (
                            f64::from(point.position),
                            map(f64::from(point.value) * 100.0),
                        )
                    })
                    .collect(),
            ),
        }
    }
}

/// One clip of a library effect.
#[derive(Clone, Debug)]
pub(crate) struct ClipSpec {
    /// The library effect's name.
    pub(crate) effect: &'static str,
    pub(crate) target: FixtureId,
    pub(crate) scope: TargetScope,
    pub(crate) start: Duration,
    pub(crate) duration: Duration,
    pub(crate) params: Vec<(&'static str, Value)>,
}

fn mismatch(effect: &str, param: &str, why: &str) -> ImportError {
    ImportError::Sequence(format!(
        "the standard library's {effect} {why} `{param}`; use the library the starter project ships"
    ))
}

fn range(param: &ParamDecl) -> Option<(f64, f64)> {
    match param.range {
        Some(ParamRange::Float { min, max }) => Some((f64::from(min), f64::from(max))),
        Some(ParamRange::Int { min, max }) => Some((f64::from(min), f64::from(max))),
        None => None,
    }
}

/// The value as `param` takes it, held inside its range.
fn param_value(
    effect: &str,
    param: &ParamDecl,
    value: &Value,
    assets: &HashMap<Utf8PathBuf, AssetId>,
) -> Result<ParamValue, ImportError> {
    let name = param.name.as_str();
    let wrong = || mismatch(effect, name, "takes another kind of value for");
    let held = |value: f64| match range(param) {
        Some((min, max)) => value.clamp(min, max),
        None => value,
    };
    Ok(match (&param.ty, value) {
        (Type::Float, Value::Float(value)) => ParamValue::Float(held(*value) as f32),
        (Type::Float, Value::Int(value)) => ParamValue::Float(held(*value as f64) as f32),
        (Type::Int, Value::Int(value)) => ParamValue::Int(held(*value as f64) as i32),
        (Type::Int, Value::Float(value)) => ParamValue::Int(held(value.round()) as i32),
        (Type::Bool, Value::Bool(value)) => ParamValue::Bool(*value),
        (Type::Color, Value::Color(value)) => ParamValue::Color(*value),
        (Type::Enum(options), Value::Option(option)) => {
            let option = options
                .iter()
                .find(|candidate| candidate.as_str() == *option)
                .ok_or_else(|| mismatch(effect, name, &format!("has no option {option} for")))?;
            ParamValue::option(param, option.clone())
        }
        (Type::Enum(options), Value::Variant(option, fields)) => {
            let option = options
                .iter()
                .find(|candidate| candidate.as_str() == *option)
                .ok_or_else(|| mismatch(effect, name, &format!("has no option {option} for")))?;
            let mut value = ParamValue::option(param, option.clone());
            if let ParamValue::Enum { fields: values, .. } = &mut value {
                let declared = param.fields_of(option);
                for (field, field_value) in fields {
                    let declaration = declared
                        .iter()
                        .find(|candidate| candidate.name.as_str() == *field)
                        .ok_or_else(|| {
                            mismatch(effect, field, &format!("{} has no field", option.as_str()))
                        })?;
                    values.insert(
                        declaration.name.clone(),
                        param_value(effect, declaration, field_value, assets)?,
                    );
                }
            }
            value
        }
        (Type::Gradient, Value::Gradient(gradient)) => {
            ParamValue::Gradient(GradientValue::Literal(simplify_gradient(gradient)))
        }
        (Type::Array(item), Value::Gradients(list)) if **item == Type::Gradient => {
            ParamValue::Array(
                list.iter()
                    .map(|gradient| {
                        ParamValue::Gradient(GradientValue::Literal(simplify_gradient(gradient)))
                    })
                    .collect(),
            )
        }
        (Type::Curve, Value::Curve(curve)) => ParamValue::Curve(CurveValue::Literal(curve.clone())),
        (Type::Array(item), Value::Curves(list)) if **item == Type::Curve => ParamValue::Array(
            list.iter()
                .map(|curve| ParamValue::Curve(CurveValue::Literal(curve.clone())))
                .collect(),
        ),
        // A number over the clip is a curve value of the parameter's range.
        (Type::Float | Type::Int, Value::Over(points)) => {
            let (min, max) = range(param).ok_or_else(wrong)?;
            let span = max - min;
            let points = points
                .iter()
                .map(|&(position, value)| CurvePoint {
                    position: position.clamp(0.0, 1.0) as f32,
                    value: if span > 0.0 {
                        ((held(value) - min) / span) as f32
                    } else {
                        0.0
                    },
                })
                .collect::<Vec<_>>();
            match points.as_slice() {
                [first, rest @ ..] if rest.iter().all(|point| point.value == first.value) => {
                    let value = min + f64::from(first.value) * span;
                    if param.ty == Type::Int {
                        ParamValue::Int(value.round() as i32)
                    } else {
                        ParamValue::Float(value as f32)
                    }
                }
                _ => ParamValue::Curve(CurveValue::Literal(Curve::linear(points))),
            }
        }
        (Type::Marks, Value::Marks(marks)) => ParamValue::Marks(*marks),
        (Type::Text, Value::Text(text)) => ParamValue::Text(text.clone()),
        // A file not yet referenced is no file, until the sequence's
        // document references it.
        (Type::Font, Value::Font { file, height }) => {
            ParamValue::Font(assets.get(file).map(|file| FontFace {
                file: file.clone(),
                height: (*height).clamp(1, FontFace::MAX_HEIGHT),
            }))
        }
        (Type::Image, Value::Image { file, size }) => {
            ParamValue::Image(assets.get(file).map(|file| ImageSource {
                file: file.clone(),
                size: (*size).clamp(1, ImageSource::MAX_SIZE),
            }))
        }
        _ => return Err(wrong()),
    })
}

/// Collapse constant or redundant interior flat stops in an imported gradient.
fn simplify_gradient(gradient: &Gradient) -> Gradient {
    let stops = &gradient.stops;
    if stops.len() <= 1 {
        return gradient.clone();
    }
    let first_color = stops[0].color;
    if stops.iter().all(|stop| stop.color == first_color) {
        return Gradient {
            space: donder_language::values::GradientSpace::LinearRgb,
            stops: vec![donder_language::values::GradientStop {
                position: 0.0,
                color: first_color,
            }],
        };
    }
    let mut simplified = Vec::with_capacity(stops.len());
    for (index, stop) in stops.iter().enumerate() {
        let redundant = index > 0
            && index + 1 < stops.len()
            && stops[index - 1].color == stop.color
            && stops[index + 1].color == stop.color;
        if !redundant {
            simplified.push(stop.clone());
        }
    }
    Gradient {
        space: gradient.space,
        stops: simplified,
    }
}

fn matches_default(param: &ParamDecl, value: &ParamValue) -> bool {
    let Some(default) = &param.default else {
        return false;
    };
    match (value, default) {
        (ParamValue::Int(a), donder_language::values::Value::Int(b)) => a == b,
        (ParamValue::Float(a), donder_language::values::Value::Float(b)) => {
            a.to_bits() == b.to_bits()
        }
        (ParamValue::Bool(a), donder_language::values::Value::Bool(b)) => a == b,
        (ParamValue::Color(a), donder_language::values::Value::Color(b)) => a == b,
        (ParamValue::Enum { option, fields }, donder_language::values::Value::Enum(def)) => {
            option == def && fields.is_empty()
        }
        _ => false,
    }
}

/// The clip `spec` describes, of the library effect `definition`.
pub(crate) fn clip(
    spec: &ClipSpec,
    id: ClipId,
    layer: LayerId,
    definition: (ScriptId, &[ParamDecl]),
    assets: &HashMap<Utf8PathBuf, AssetId>,
) -> Result<Clip, ImportError> {
    let (script, declarations) = definition;
    let mut params = IndexMap::new();
    for (param_name, value) in &spec.params {
        let param = declarations
            .iter()
            .find(|param| param.name.as_str() == *param_name)
            .ok_or_else(|| mismatch(spec.effect, param_name, "has no parameter"))?;
        let resolved = param_value(spec.effect, param, value, assets)?;
        if !matches_default(param, &resolved) {
            params.insert(param.name.clone(), resolved);
        }
    }
    // Written in the definition's order.
    params.sort_by_cached_key(|name, _| declarations.iter().position(|param| &param.name == name));
    Ok(Clip {
        id,
        name: None,
        target: spec.target,
        placement: Placement::Timed {
            start: donder_language::DonderTime(spec.start),
            duration: donder_language::DonderDuration(spec.duration),
        },
        content: ClipContent::Effect(Effect {
            layer,
            scope: spec.scope,
            definition: script,
            params,
            raw_params: Default::default(),
            param_error: None,
        }),
    })
}
