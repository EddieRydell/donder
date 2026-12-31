//! Shared parameter-shape and binding schema checks used by both the deferred
//! usage index and the repair analyzer so script-compatibility rules live in
//! one place.

use std::collections::HashSet;

use donder_frontend::data::DataValue;
use donder_language::surface::ParamDecl;
use donder_language::values::Type;
use donder_model::ScriptDefinition;
use serde::{Deserialize, Serialize};

/// Type-level shape of a parameter value, stripped of bulky payloads.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum ParamValueShape {
    Int,
    WholeFloat,
    FractionalFloat,
    Bool,
    Color,
    String,
    None,
    Curve,
    Gradient,
    Font,
    Image,
    Variant(String),
    Reference(Vec<String>),
    Record {
        name: String,
        fields: Vec<(String, ParamValueShape)>,
    },
    List(Vec<ParamValueShape>),
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ParamMatchStatus {
    Valid,
    InvalidOwnCurve,
    TypeMismatch,
    RemovedEnumOption(String),
}

pub(crate) fn data_value_shape(value: &DataValue) -> ParamValueShape {
    match value {
        DataValue::Integer(_) => ParamValueShape::Int,
        DataValue::Float(v) => {
            if v.fract() == 0.0 && *v >= i32::MIN as f32 && *v <= i32::MAX as f32 {
                ParamValueShape::WholeFloat
            } else {
                ParamValueShape::FractionalFloat
            }
        }
        DataValue::Bool(_) => ParamValueShape::Bool,
        DataValue::Color(_) => ParamValueShape::Color,
        DataValue::String(_) => ParamValueShape::String,
        DataValue::None => ParamValueShape::None,
        DataValue::Reference(segments) => ParamValueShape::Reference(
            segments
                .iter()
                .map(|s| s.value.as_str().to_string())
                .collect(),
        ),
        DataValue::Variant(opt) => ParamValueShape::Variant(opt.value.as_str().to_string()),
        DataValue::Record(ty, fields) => match ty.value.as_str() {
            "Curve" | "AudioCurve" => ParamValueShape::Curve,
            "Gradient" => ParamValueShape::Gradient,
            "Font" => ParamValueShape::Font,
            "Image" => ParamValueShape::Image,
            other => ParamValueShape::Record {
                name: other.to_string(),
                fields: fields
                    .value
                    .iter()
                    .map(|f| {
                        (
                            f.name.value.as_str().to_string(),
                            data_value_shape(&f.value.value),
                        )
                    })
                    .collect(),
            },
        },
        DataValue::List(items) => {
            ParamValueShape::List(items.iter().map(|i| data_value_shape(&i.value)).collect())
        }
        _ => ParamValueShape::Other,
    }
}

pub(crate) fn check_param_shape(
    shape: &ParamValueShape,
    decl: &ParamDecl,
    marks: &HashSet<&str>,
) -> ParamMatchStatus {
    if decl.ty != Type::Curve && matches!(shape, ParamValueShape::Curve) {
        return if decl.automation_mapping().is_some() {
            ParamMatchStatus::Valid
        } else {
            ParamMatchStatus::InvalidOwnCurve
        };
    }
    if decl.ty != Type::Curve
        && matches!(shape, ParamValueShape::Reference(_))
        && decl.automation_mapping().is_some()
    {
        return ParamMatchStatus::Valid;
    }
    check_typed_shape(shape, &decl.ty, &decl.option_fields, marks)
}

fn check_typed_shape(
    shape: &ParamValueShape,
    ty: &Type,
    option_fields: &[Vec<ParamDecl>],
    marks: &HashSet<&str>,
) -> ParamMatchStatus {
    match (ty, shape) {
        (Type::Int, ParamValueShape::Int | ParamValueShape::WholeFloat) => ParamMatchStatus::Valid,
        (
            Type::Float,
            ParamValueShape::Int | ParamValueShape::WholeFloat | ParamValueShape::FractionalFloat,
        ) => ParamMatchStatus::Valid,
        (Type::Bool, ParamValueShape::Bool) => ParamMatchStatus::Valid,
        (Type::Color, ParamValueShape::Color) => ParamMatchStatus::Valid,
        (Type::Text, ParamValueShape::String) => ParamMatchStatus::Valid,
        (Type::Marks, ParamValueShape::None) => ParamMatchStatus::Valid,
        (Type::Marks, ParamValueShape::Reference(segs)) if matches!(segs.as_slice(), [one] if marks.contains(one.as_str())) => {
            ParamMatchStatus::Valid
        }
        (Type::Curve, ParamValueShape::Curve | ParamValueShape::Reference(_)) => {
            ParamMatchStatus::Valid
        }
        (Type::Gradient, ParamValueShape::Gradient | ParamValueShape::Reference(_)) => {
            ParamMatchStatus::Valid
        }
        (Type::Font, ParamValueShape::None | ParamValueShape::Font) => ParamMatchStatus::Valid,
        (Type::Image, ParamValueShape::None | ParamValueShape::Image) => ParamMatchStatus::Valid,
        (Type::Enum(options), ParamValueShape::Variant(option)) => {
            let Some(idx) = options.iter().position(|opt| opt.as_str() == option) else {
                return ParamMatchStatus::RemovedEnumOption(option.clone());
            };
            if option_fields.get(idx).is_none_or(Vec::is_empty) {
                ParamMatchStatus::Valid
            } else {
                ParamMatchStatus::TypeMismatch
            }
        }
        (Type::Enum(options), ParamValueShape::Record { name, fields }) => {
            let Some(idx) = options.iter().position(|opt| opt.as_str() == name) else {
                return ParamMatchStatus::RemovedEnumOption(name.clone());
            };
            let declared = option_fields.get(idx).map_or(&[][..], Vec::as_slice);
            let ok = !declared.is_empty()
                && fields.len() == declared.len()
                && fields
                    .iter()
                    .zip(declared)
                    .all(|((f_name, f_shape), decl)| {
                        f_name == decl.name.as_str()
                            && check_typed_shape(f_shape, &decl.ty, &decl.option_fields, marks)
                                == ParamMatchStatus::Valid
                    });
            if ok {
                ParamMatchStatus::Valid
            } else {
                ParamMatchStatus::TypeMismatch
            }
        }
        (Type::Array(inner), ParamValueShape::List(items))
            if items.iter().all(|item| {
                check_typed_shape(item, inner, &[], marks) == ParamMatchStatus::Valid
            }) =>
        {
            ParamMatchStatus::Valid
        }
        _ => ParamMatchStatus::TypeMismatch,
    }
}

pub(crate) fn check_params_against_def(
    def: &ScriptDefinition,
    params: &[(String, ParamValueShape)],
    marks: &HashSet<&str>,
) -> Option<String> {
    let declarations = def.params();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut prev_index: Option<usize> = None;

    for (name, shape) in params {
        let Some(index) = declarations
            .iter()
            .position(|decl| decl.name.as_str() == name)
        else {
            return Some(format!("no parameter `{name}`"));
        };
        if prev_index.is_some_and(|prev| index <= prev) {
            return Some("parameters are written once each, in the definition's order".into());
        }
        prev_index = Some(index);
        seen.insert(name.as_str());
        if check_param_shape(shape, &declarations[index], marks) != ParamMatchStatus::Valid {
            return Some(format!(
                "parameter `{name}` does not match `{}`",
                def.name()
            ));
        }
    }

    for decl in declarations {
        if decl.default.is_none() && !seen.contains(decl.name.as_str()) {
            return Some(format!(
                "missing required parameter `{}`",
                decl.name.as_str()
            ));
        }
    }
    None
}

pub(crate) fn param_is_automatable(def: &ScriptDefinition, name: &str) -> bool {
    def.params()
        .iter()
        .find(|decl| decl.name.as_str() == name)
        .is_some_and(|decl| decl.automation_mapping().is_some())
}

pub(crate) fn check_binding_against_def(
    def: &ScriptDefinition,
    param: &str,
    has_own_curve: bool,
) -> Option<String> {
    let Some(decl) = def.params().iter().find(|d| d.name.as_str() == param) else {
        return Some(format!(
            "effect `{}` has no parameter `{param}`",
            def.name()
        ));
    };
    if decl.automation_mapping().is_none() {
        return Some(format!(
            "parameter `{param}` on `{}` cannot be automated",
            def.name()
        ));
    }
    if decl.ty != Type::Curve && has_own_curve {
        return Some(format!(
            "parameter `{param}` on `{}` already follows its own curve",
            def.name()
        ));
    }
    None
}
