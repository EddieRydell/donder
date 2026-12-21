//! Authoritative surface signatures, lowering choices and author documentation.
//! A variadic signature describes the first call. Further operands are folded
//! into the result, using the last parameter type again.
use donder_ir::{Observation, ResourceKind, Type};
use donder_values::{Kind, Number, Primitive};

mod catalog;
#[cfg(test)]
mod tests;

pub use catalog::{BUILTINS, CONTEXT};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum Ty {
    Bool,
    Int,
    Float,
    Color,
    Text,
    Marks,
    Curve,
    Font,
    Image,
    Point,
    Array,
}

impl Ty {
    /// Points need their dimension and arrays need their element type.
    pub fn ir(self) -> Option<Type> {
        Some(match self {
            Self::Bool => Type::Scalar(Kind::Bool),
            Self::Int => Type::Scalar(Kind::Int),
            Self::Float => Type::Scalar(Kind::Float),
            Self::Color => Type::Scalar(Kind::Color),
            Self::Text => Type::Text,
            Self::Marks => Type::Resource(ResourceKind::Marks),
            Self::Curve => Type::Resource(ResourceKind::Curve),
            Self::Font => Type::Resource(ResourceKind::Font),
            Self::Image => Type::Resource(ResourceKind::Image),
            Self::Point | Self::Array => return None,
        })
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float => "float",
            Self::Color => "color",
            Self::Text => "text",
            Self::Marks => "marks",
            Self::Curve => "curve",
            Self::Font => "font",
            Self::Image => "image",
            Self::Point => "(float, ...)",
            Self::Array => "array<T>",
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lowering {
    Primitive(Primitive),
    Observe(Observation),
    Identity,
    ClampUnit,
    PowInt,
    IsNan,
    Integral,
    ArrayLength,
    Length,
    Distance,
    Dot,
    Normalize,
    Rotate,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Parameter {
    pub name: &'static str,
    pub ty: Ty,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Signature {
    pub parameters: &'static [Parameter],
    pub result: Ty,
    pub variadic: bool,
    pub lowering: Lowering,
}

impl Signature {
    pub fn render(&self, name: &str) -> String {
        let mut args = self
            .parameters
            .iter()
            .map(|p| format!("{}: {}", p.name, p.ty))
            .collect::<Vec<_>>();
        if self.variadic {
            args.push("...".to_owned());
        }
        format!("{}({}) -> {}", name, args.join(", "), self.result)
    }
    pub fn accepts_arity(&self, n: usize) -> bool {
        n == self.parameters.len() || (self.variadic && n > self.parameters.len())
    }

    pub fn parameter(&self, index: usize) -> Option<&'static Parameter> {
        if self.variadic && index >= self.parameters.len() {
            self.parameters.last()
        } else {
            self.parameters.get(index)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Builtin {
    pub name: &'static str,
    pub category: &'static str,
    pub signatures: &'static [Signature],
    pub description: &'static str,
    pub example: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContextValue {
    Observe(Observation),
    Constant(Number),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Context {
    pub name: &'static str,
    pub kind: Kind,
    pub value: ContextValue,
    pub description: &'static str,
}

pub fn lookup(name: &str) -> Option<&'static Builtin> {
    BUILTINS.iter().find(|b| b.name == name)
}

pub fn context(name: &str) -> Option<&'static Context> {
    CONTEXT.iter().find(|c| c.name == name)
}

/// Context roots are reserved for all bindings. Only function declarations
/// also need to reject names matched by `lookup`.
pub fn reserved(name: &str) -> bool {
    CONTEXT
        .iter()
        .any(|c| c.name.split('.').next() == Some(name))
}

mod reference;
pub use reference::reference;
