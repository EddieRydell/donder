//! Immutable, schema-checked inputs for portable program construction.
//! Runtime parameter banks and prepared curve caches belong to the interpreter.
use crate::prepared::{AutomationBinding, AutomationSource};
use crate::{Type, Value};
use alloc::{boxed::Box, string::String, vec::Vec};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BindingError {
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct BoundParams {
    types: Box<[Type]>,
    values: Box<[Value]>,
}

impl Type {
    /// Check and normalize one argument, including numeric conversions
    /// inside arrays. The resulting value has the declared playback type.
    pub fn bind_value(&self, value: Value) -> Option<Value> {
        self.accepts_value(&value).then(|| floats(self, value))
    }
}

impl BoundParams {
    pub fn bind_values(types: &[Type], values: Vec<Value>) -> Result<Self, BindingError> {
        let mismatch = || BindingError {
            message: "parameter values do not match the admitted program".into(),
        };
        if types.len() != values.len() {
            return Err(mismatch());
        }
        let mut bound = Vec::with_capacity(types.len());
        for (ty, value) in types.iter().zip(values) {
            bound.push(ty.bind_value(value).ok_or_else(mismatch)?);
        }
        Ok(Self {
            types: types.into(),
            values: bound.into(),
        })
    }

    pub fn types(&self) -> &[Type] {
        &self.types
    }
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    pub fn accepts_automation(&self, bindings: &[AutomationBinding]) -> bool {
        bindings.iter().all(|binding| {
            let source = match &binding.source {
                AutomationSource::Curve {
                    duration, curve, ..
                } => duration.as_ticks() != 0 && curve.validate().is_ok(),
                AutomationSource::Own(curve) => curve.validate().is_ok(),
                AutomationSource::Live(_) => true,
            };
            source
                && binding.mapping.is_well_formed()
                && self
                    .types
                    .get(usize::from(binding.param_index))
                    .is_some_and(|ty| binding.mapping.accepts_type(ty))
        })
    }
}

/// `value` with each int that `ty` takes as a float, an array's items
/// among them, made a float: playback reads values by their declared type.
fn floats(ty: &Type, value: Value) -> Value {
    match (ty, value) {
        (Type::Float, Value::Int(value)) => Value::Float(value as f32),
        (Type::Array(item), Value::Array(items))
            if items.iter().any(|value| takes_int(item, value)) =>
        {
            Value::Array(
                items
                    .iter()
                    .map(|value| floats(item, value.clone()))
                    .collect(),
            )
        }
        (_, value) => value,
    }
}

/// Whether `value` holds an int where `ty` takes a float.
fn takes_int(ty: &Type, value: &Value) -> bool {
    match (ty, value) {
        (Type::Float, Value::Int(_)) => true,
        (Type::Array(item), Value::Array(items)) => {
            items.iter().any(|value| takes_int(item, value))
        }
        _ => false,
    }
}
