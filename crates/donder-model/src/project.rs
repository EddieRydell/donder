use crate::data::{Declaration, Id, Link, Name, Target, Value};
use donder_ir::{Definitions, Type};
use donder_values::Scalar;
use std::{collections::BTreeMap, sync::Arc};

/// Parameter and enum names are part of the authoring interface. The
/// underlying checked terms live once per document and contain no paths.
#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: Name,
    pub description: Option<String>,
    pub ty: Type,
    pub default: Option<Value>,
    pub range: Option<(Scalar, Scalar)>,
    pub constraints: Vec<Constraint>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constraint {
    Fixed,
    Bands,
    NonNegative,
}
#[derive(Clone, Debug)]
pub struct Variant {
    pub name: String,
    pub fields: Vec<Parameter>,
}
pub struct Library {
    pub ir: Definitions,
    pub variants: BTreeMap<donder_ir::EnumId, Vec<Variant>>,
}
#[derive(Clone)]
pub struct Definition {
    pub library: Arc<Library>,
    pub root: usize,
    pub operator: bool,
    pub description: Option<String>,
    pub parameters: Vec<Parameter>,
    pub inputs: Vec<Name>,
    pub integrals: Vec<usize>,
}
impl Definition {
    /// Includes text in referenced helpers. Walk each shared term once.
    pub fn text_literals(&self) -> impl Iterator<Item = &str> {
        use donder_ir::{Literal, Op};
        let ir = &self.library.ir;
        let mut pending = vec![ir.roots()[self.root]];
        let mut seen = std::collections::BTreeSet::new();
        std::iter::from_fn(move || {
            while let Some(id) = pending.pop() {
                if seen.insert(id) {
                    let node = ir.term(id).expect("root belongs to library");
                    pending.extend(node.children.iter().copied());
                    if let Op::Literal(Literal::Text(text)) = &node.op {
                        return Some(text.as_str());
                    }
                }
            }
            None
        })
    }
    pub fn parameter(&self, name: &str) -> Option<&Parameter> {
        self.parameters.iter().find(|p| p.name.0 == name)
    }
    pub fn variants(&self, ty: &Type) -> Option<&[Variant]> {
        if let Type::Enum(id) = ty {
            self.library.variants.get(id).map(Vec::as_slice)
        } else {
            None
        }
    }
}
impl Parameter {
    /// A curve resource is sampled at script-chosen coordinates. Only a
    /// curve supplied in place of a value runs on the application's clock.
    pub(crate) fn follows_curve(&self, value: &Value) -> bool {
        self.ty != Type::Resource(donder_ir::ResourceKind::Curve)
            && matches!(value, Value::Curve(_) | Value::CurveRef(_))
    }

    pub fn automatable(&self, definition: &Definition) -> bool {
        matches!(
            self.ty,
            Type::Scalar(
                donder_values::Kind::Int | donder_values::Kind::Float | donder_values::Kind::Bool
            ) | Type::Resource(donder_ir::ResourceKind::Curve)
        ) || definition
            .variants(&self.ty)
            .is_some_and(|v| v.iter().all(|o| o.fields.is_empty()))
    }
}
impl Declaration {
    pub fn target(&self) -> Target {
        match self {
            Self::Project(_) => Target::Project,
            Self::Layout(_) => Target::Layout,
            Self::FixtureDefinition(_) => Target::FixtureDefinition,
            Self::Sequence(_) => Target::Sequence,
            Self::Console(_) => Target::Console,
            Self::InputDevice(_) => Target::InputDevice,
            Self::Controller(_) => Target::Controller,
            Self::Curve(_) => Target::Curve,
            Self::Gradient(_) => Target::Gradient,
        }
    }
}
#[derive(Clone)]
pub struct Project {
    pub root: Id,
    pub names: BTreeMap<Id, String>,
    pub objects: BTreeMap<Id, Arc<Declaration>>,
    pub scripts: BTreeMap<Id, Definition>,
}
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Problem {
    pub owner: Id,
    pub message: String,
    pub(crate) site: Option<Box<crate::edit::Site>>,
}
impl Problem {
    pub(crate) fn new(owner: Id, message: impl Into<String>) -> Self {
        Self {
            owner,
            message: message.into(),
            site: None,
        }
    }
    pub(crate) fn at(site: crate::edit::Site, message: impl Into<String>) -> Self {
        Self {
            owner: site.owner,
            site: Some(Box::new(site)),
            message: message.into(),
        }
    }
}
impl Project {
    pub fn new(root: Id) -> Self {
        Self {
            root,
            names: BTreeMap::new(),
            objects: BTreeMap::new(),
            scripts: BTreeMap::new(),
        }
    }
    pub fn target(&self, id: Id) -> Option<Target> {
        self.objects.get(&id).map(|decl| decl.target()).or_else(|| {
            self.scripts.get(&id).map(|s| {
                if s.operator {
                    Target::Operator
                } else {
                    Target::Effect
                }
            })
        })
    }
    pub fn get(&self, id: Id) -> Result<&Declaration, Problem> {
        self.objects
            .get(&id)
            .map(Arc::as_ref)
            .ok_or_else(|| Problem::new(id, "Missing declaration"))
    }
    pub fn definition(&self, link: &Link, operator: bool) -> Result<&Definition, Problem> {
        self.scripts
            .get(&link.id)
            .filter(|d| d.operator == operator)
            .ok_or_else(|| Problem::new(link.id, "Missing script definition or incorrect kind"))
    }
    pub fn settings(&self) -> Result<&crate::data::Project, Problem> {
        match self.get(self.root)? {
            Declaration::Project(p) => Ok(p),
            _ => Err(Problem::new(self.root, "Expected Project")),
        }
    }
    pub fn layout(&self) -> Result<&crate::data::Layout, Problem> {
        let id = self.settings()?.layout.id;
        match self.get(id)? {
            Declaration::Layout(l) => Ok(l),
            _ => Err(Problem::new(id, "Expected Layout")),
        }
    }
}
