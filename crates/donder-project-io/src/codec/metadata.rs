use super::{SCHEMA, Target};
use std::fmt::{self, Display, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldType {
    Integer,
    Float,
    Bool,
    Color,
    String,
    Path,
    Name,
    Duration,
    Distance,
    Reference(Target),
    Params,
    Record(&'static Schema),
    List(&'static Self),
    Optional(&'static Self),
    Tuple(&'static [Self]),
    Choice(&'static [Self]),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    pub name: &'static str,
    pub ty: FieldType,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variant {
    pub name: &'static str,
    pub fields: &'static [Field],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Declaration(Target),
    Nested,
    Inline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schema {
    pub name: &'static str,
    pub role: Role,
    pub is_enum: bool,
    pub variants: &'static [Variant],
}

impl Display for FieldType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::List(t) => write!(f, "[{t}]"),
            Self::Optional(t) => write!(f, "{t}?"),
            Self::Reference(Target::NodeInput) => f.write_str("@Node"),
            Self::Reference(t) => write!(f, "@{t:?}"),
            Self::Record(shape) => f.write_str(shape.name),
            Self::Tuple(items) => write!(
                f,
                "({})",
                items
                    .iter()
                    .map(Self::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Choice(items) => f.write_str(
                &items
                    .iter()
                    .map(Self::to_string)
                    .collect::<Vec<_>>()
                    .join(" | "),
            ),
            Self::Integer
            | Self::Float
            | Self::Bool
            | Self::Color
            | Self::String
            | Self::Path
            | Self::Name
            | Self::Duration
            | Self::Distance
            | Self::Params => write!(f, "{self:?}"),
        }
    }
}

fn row(out: &mut String, schema: &Schema, width: usize) {
    write!(out, "{:<width$} =", schema.name).unwrap();
    for (i, variant) in schema.variants.iter().enumerate() {
        if schema.is_enum {
            let prefix = if i == 0 { "    " } else { "  | " };
            write!(out, "\n{prefix}{}", variant.name).unwrap();
            if variant.fields.is_empty() {
                continue;
            }
        }
        out.push_str(" { ");
        for (i, field) in variant.fields.iter().enumerate() {
            if i != 0 {
                out.push_str(", ")
            }
            write!(out, "{}: {}", field.name, field.ty).unwrap();
        }
        out.push_str(" }");
    }
    out.push('\n');
}

/// The reference page uses the same field and variant order as the codec.
pub fn schema() -> String {
    let mut out=String::from("# Data document field order

<!-- Generated from crates/donder-model/src/data.rs by `pnpm generate:schema`. Do not edit. -->

The [project language](../project_language.md) defines spelling and scope. Top-level declarations take a name before their record. `@T` is a reference with scope T. A field marked `?` accepts `none` and must still be written. Lists retain order, tuples have exact arity, and vertical bars separate variants or permitted forms. `Params` is the declared parameter map.

```text
");
    for s in SCHEMA.iter().filter(|s| s.role != Role::Inline) {
        row(&mut out, s, 0)
    }
    out.push_str("```

## Inline values

The surrounding field determines which shape applies. Inline curves and gradients omit the declaration's description. An AudioCurve response always uses the inline Curve form.

```text
");
    let inline = SCHEMA.iter().filter(|s| s.role == Role::Inline);
    let width = inline.clone().map(|s| s.name.len()).max().unwrap_or(0);
    for s in inline {
        row(&mut out, s, width);
    }
    out.push_str("```\n");
    out
}
