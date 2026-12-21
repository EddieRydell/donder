//! Schema-driven admission, inspection and printing of document records.
//! Only typed links survive admission. Their spelling belongs to the current
//! document's resolver, as do the signatures needed for parameter maps.
mod metadata;
mod values;
use crate::data::{Kind, Value};
use donder_frontend::syntax::{Diagnostic, Span};
use donder_model::data::{self as model, Link, Params, Target};
pub use metadata::{Field, FieldType, Role, Schema, Variant, schema};
use std::sync::Arc;

pub(crate) trait Context {
    fn resolve(&mut self, kind: Target, path: &[String], span: Span) -> Result<Link, Diagnostic>;
    fn spell(&self, kind: Target, link: &Link) -> Result<Vec<String>, String>;
    fn params(&mut self, definition: &Link, value: &Value) -> Result<Params, Diagnostic>;
    fn write_params(&self, params: &Params) -> Result<Value, String>;
    fn asset(&mut self, _path: &model::Path, _span: Span) {}
}

pub(crate) trait Codec: Sized {
    const FIELD: FieldType;
    fn read(cx: &mut impl Context, value: &Value) -> Result<Self, Diagnostic>;
    fn write(&self, cx: &impl Context) -> Result<Value, String>;
}

trait Record: Codec {
    const SCHEMA: Schema;
}

fn invalid(value: &Value, message: impl Into<String>) -> Diagnostic {
    Diagnostic {
        span: value.span,
        message: message.into(),
        fix: None,
    }
}

fn output(kind: Kind) -> Value {
    Value {
        kind,
        span: Span::default(),
    }
}

fn link(cx: &mut impl Context, kind: Target, value: &Value) -> Result<Link, Diagnostic> {
    match &value.kind {
        Kind::Ref(path) => cx.resolve(kind, path, value.span),
        _ => Err(invalid(value, format!("Expected a {kind:?} reference"))),
    }
}

fn reference(cx: &impl Context, kind: Target, link: &Link) -> Result<Value, String> {
    Ok(output(Kind::Ref(cx.spell(kind, link)?)))
}

fn record(name: &str, fields: Vec<(String, Value)>) -> Value {
    output(Kind::Record(name.to_owned(), fields))
}

type Fields = [(String, Value)];
fn unpack(value: &Value) -> Result<(&str, &Fields), Diagnostic> {
    if let Kind::Record(name, fields) = &value.kind {
        Ok((name, fields))
    } else {
        Err(invalid(value, "Expected a record or variant"))
    }
}

pub(crate) fn validate(
    value: &Value,
    fields: &Fields,
    expected: &[Field],
) -> Result<(), Diagnostic> {
    for (i, spec) in expected.iter().enumerate() {
        let Some((name, item)) = fields.get(i) else {
            return Err(invalid(value, format!("Missing field '{}'", spec.name)));
        };
        if name != spec.name {
            return Err(invalid(
                item,
                format!("Expected field '{}', found '{name}'", spec.name),
            ));
        }
    }
    if let Some((name, item)) = fields.get(expected.len()) {
        return Err(invalid(item, format!("Unexpected field '{name}'")));
    }
    Ok(())
}

donder_model::schema!(donder_data_derive::codec);

pub(crate) fn declaration(kind: &str) -> Option<Target> {
    SCHEMA.iter().find_map(|schema| match schema.role {
        Role::Declaration(target) if schema.name == kind => Some(target),
        _ => None,
    })
}

/// A version mismatch takes precedence over errors in imports and the
/// remaining fields, whose meaning depends on the current schema.
pub(crate) fn check_format(declarations: &[crate::data::Declaration]) -> Result<(), Diagnostic> {
    let schema = model::Project::SCHEMA;
    let marker = schema.variants[0].fields[0];
    for decl in declarations {
        let (kind, fields) = unpack(&decl.value)?;
        if kind != schema.name {
            continue;
        }
        let Some((name, value)) = fields.first() else {
            return Err(invalid(
                &decl.value,
                format!("Missing field '{}'", marker.name),
            ));
        };
        if name != marker.name {
            return Err(invalid(
                value,
                format!("Expected field '{}', found '{name}'", marker.name),
            ));
        }
        let version = values::integer(value)?;
        if version != crate::PROJECT_FORMAT_VERSION {
            return Err(invalid(
                value,
                format!(
                    "Unsupported project format {version}, expected {}",
                    crate::PROJECT_FORMAT_VERSION
                ),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
