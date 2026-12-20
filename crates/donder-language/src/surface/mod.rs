//! Reusable checked definitions and validated calls with their values and automation.
pub mod expressions;
mod script;
pub mod show;
use crate::{AutomationBinding, BindingError, BoundParams, Identifier, SignalPixel, Type, Value};
use expressions::{Expressions, Node, Op};
pub use script::{
    AudioSpec, BuiltinId, ContextId, DeclarationKind, OperatorInputDecl, ParamDecl, ParamRange,
    ROOT_NODE, Setting, keywords, program_params, program_values,
};
use script::{check_ranges, map_curves};
use std::sync::Arc;

/// One checked effect or operator.
#[derive(Clone, Debug)]
pub struct DefinitionBuilder {
    pub kind: DeclarationKind,
    pub name: Identifier,
    pub description: Option<String>,
    pub params: Vec<ParamDecl>,
    pub inputs: Vec<OperatorInputDecl>,
    pub graph: Expressions,
    /// The current pixel's color.
    pub root: Node,
    /// The analyses of the sequence's audio it reads, whose samples are the
    /// parameter slots after the declared ones and their fields, in order.
    pub audio: Vec<AudioSpec>,
}

/// A checked effect or operator declaration. An effect is an operator with
/// no signal inputs.
#[derive(Clone, Debug)]
/// ~~~compile_fail
/// use donder_language::surface::{CheckedDefinition, DefinitionBuilder};
/// fn forge(d:DefinitionBuilder) -> CheckedDefinition { CheckedDefinition(d.into()) }
/// ~~~
pub struct CheckedDefinition(Arc<DefinitionBuilder>);

impl Eq for CheckedDefinition {}
impl std::hash::Hash for CheckedDefinition {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name().hash(state)
    }
}
impl PartialEq for CheckedDefinition {
    fn eq(&self, other: &Self) -> bool {
        same_definition(&self.0, &other.0)
    }
}

fn same_definition(a: &Arc<DefinitionBuilder>, b: &Arc<DefinitionBuilder>) -> bool {
    Arc::ptr_eq(a, b)
        || (a.name == b.name
            && a.params == b.params
            && a.root == b.root
            && a.graph == b.graph
            && a.inputs == b.inputs
            && a.audio == b.audio
            && a.kind == b.kind)
}

/// A read-only view of a declaration's typed expression. Node identifiers
/// belong to this graph. Specialization builds a fresh graph.
#[derive(Clone, Copy)]
pub struct Body<'a> {
    pub graph: &'a expressions::Expressions,
    pub root: expressions::Node,
}

impl DefinitionBuilder {
    fn body(&self) -> Body<'_> {
        Body {
            graph: &self.graph,
            root: self.root,
        }
    }
}

impl From<&ParamDecl> for expressions::Param {
    fn from(param: &ParamDecl) -> Self {
        let range = match (&param.ty, param.range) {
            (Type::Int, Some(ParamRange::Int { min, max })) => {
                Some((f64::from(min), f64::from(max)))
            }
            (Type::Float, Some(ParamRange::Float { min, max })) => {
                Some((f64::from(min), f64::from(max)))
            }
            _ => None,
        };
        Self {
            ty: param.ty.clone(),
            domain: expressions::Domain::PARAM,
            range,
        }
    }
}
#[derive(Debug)]
pub struct SurfaceError;
impl DefinitionBuilder {
    pub fn finish(mut self) -> Result<CheckedDefinition, SurfaceError> {
        let g = &self.graph;
        let params = program_params(self.params.iter()).collect::<Vec<_>>();
        let mut names = std::collections::HashSet::new();
        if !self
            .inputs
            .iter()
            .map(|p| &p.name)
            .chain(self.params.iter().map(|p| &p.name))
            .all(|name| names.insert(name))
        {
            return Err(SurfaceError);
        }
        if self.root.index() >= g.nodes().len()
            || g.ty(self.root) != &Type::Color
            || !g.loops_of(self.root).is_empty()
            || (self.kind == DeclarationKind::Effect) != self.inputs.is_empty()
            || g.inputs() as usize != self.inputs.len()
            || g.params().len() != params.len() + self.audio.len()
            || params.iter().zip(g.params()).any(|(p, slot)| {
                *slot != expressions::Param::from(*p)
                    || p.range.is_some()
                        != (matches!(p.ty, Type::Int | Type::Float | Type::Curve)
                            || matches!(&p.ty,Type::Array(item) if **item==Type::Curve))
                    || p.range.is_some_and(|r| !r.fits(&p.ty))
                    || p.default.as_ref().is_some_and(|v| !p.accepts_value(v))
            })
            || g.params()[params.len()..].iter().any(|p| {
                p.ty != Type::Track || p.domain != expressions::Domain::PARAM || p.range.is_some()
            })
            || self.audio.iter().flat_map(AudioSpec::params).any(|i| {
                params
                    .get(i)
                    .is_none_or(|p| !matches!(p.ty, Type::Int | Type::Float))
            })
            || !g.valid(self.root)
        {
            return Err(SurfaceError);
        }
        self.graph.freeze();
        Ok(CheckedDefinition(Arc::new(self)))
    }
}
impl CheckedDefinition {
    pub fn body(&self) -> Body<'_> {
        self.0.body()
    }
    pub fn kind(&self) -> DeclarationKind {
        self.0.kind
    }

    pub fn name(&self) -> &Identifier {
        &self.0.name
    }

    pub fn params(&self) -> &[ParamDecl] {
        &self.0.params
    }

    /// Whether parameter `index` sets an audio analysis, which is fixed per
    /// clip, so nothing can automate it.
    pub fn sets_audio(&self, index: usize) -> bool {
        sets_audio(&self.0, index)
    }

    /// The signal inputs an operator declares; an effect has none.
    pub fn inputs(&self) -> &[OperatorInputDecl] {
        &self.0.inputs
    }

    /// The declaration's description string, if it has one.
    pub fn description(&self) -> Option<&str> {
        self.0.description.as_deref()
    }

    /// The analyses of the sequence's audio it reads. Binding takes one
    /// track value for each, in order, after the program's values.
    pub fn audio(&self) -> &[crate::surface::AudioSpec] {
        &self.0.audio
    }

    /// The character codes of its text literals and text parameter defaults.
    pub fn characters(&self) -> Vec<u32> {
        let graph = &self.0.graph;
        let literals = graph
            .nodes()
            .filter(|&node| *graph.ty(node) == Type::Text)
            .filter_map(|node| graph.constant_value(node));
        let defaults = self
            .0
            .params
            .iter()
            .filter(|param| param.ty == Type::Text)
            .filter_map(|param| param.default.as_ref());
        let mut characters: Vec<u32> = literals
            .chain(defaults)
            .filter_map(|value| match value {
                Value::Array(codes) => Some(codes.iter()),
                _ => None,
            })
            .flatten()
            .filter_map(|code| match code {
                Value::Int(code) => u32::try_from(*code).ok(),
                _ => None,
            })
            .collect();
        characters.sort_unstable();
        characters.dedup();
        characters
    }

    /// Positional `values`, as [`crate::surface::program_values`] orders them,
    /// respect every declared range.
    pub fn check_values(&self, values: &[Value]) -> Result<(), BindingError> {
        check_values(&self.0, values, &[])
    }

    /// Bind validated positional values and automation.
    pub fn invoke(
        &self,
        values: Vec<Value>,
        automation: Box<[AutomationBinding]>,
    ) -> Result<Invocation, BindingError> {
        invoke(&self.0, values, automation)
    }
}

fn sets_audio(definition: &DefinitionBuilder, index: usize) -> bool {
    definition
        .audio
        .iter()
        .any(|spec| spec.params().any(|param| param == index))
}

fn check_values(
    definition: &DefinitionBuilder,
    values: &[Value],
    automation: &[AutomationBinding],
) -> Result<(), BindingError> {
    let params: Vec<&ParamDecl> = program_params(definition.params.iter()).collect();
    let expected = params.len() + definition.audio.len();
    if values.len() != expected {
        return Err(BindingError {
            message: format!("expected {expected} values, found {}", values.len()),
        });
    }
    if definition
        .graph
        .params()
        .iter()
        .zip(values)
        .any(|(p, v)| !p.ty.accepts_value(v))
    {
        return Err(BindingError {
            message: "parameter type mismatch".into(),
        });
    }
    check_ranges(params.iter().copied(), &values[..params.len()])?;
    if let Some(binding) = automation
        .iter()
        .find(|binding| sets_audio(definition, usize::from(binding.param_index)))
    {
        return Err(BindingError {
            message: format!(
                "parameter {} sets an audio analysis, which is fixed per clip, so it cannot be automated",
                params[usize::from(binding.param_index)].name.as_str()
            ),
        });
    }
    for (i, driver) in automation.iter().enumerate() {
        let index = usize::from(driver.param_index);
        let Some(param) = params.get(index) else {
            return Err(BindingError {
                message: format!("no parameter at index {index}"),
            });
        };
        if automation[..i]
            .iter()
            .any(|a| a.param_index == driver.param_index)
        {
            return Err(BindingError {
                message: format!("multiple drivers for parameter {}", param.name.as_str()),
            });
        }
        if param
            .range
            .is_some_and(|range| !range.covers(&driver.mapping))
        {
            return Err(BindingError {
                message: format!(
                    "automation exceeds the declared range of {}",
                    param.name.as_str()
                ),
            });
        }
    }
    Ok(())
}

fn invoke(
    definition: &Arc<DefinitionBuilder>,
    values: Vec<Value>,
    automation: Box<[AutomationBinding]>,
) -> Result<Invocation, BindingError> {
    check_values(definition, &values, &automation)?;
    let declared = program_params(definition.params.iter()).count();
    let mut values = values;
    let audio = values.split_off(declared);
    let values = program_params(definition.params.iter())
        .zip(values)
        .map(|(param, value)| map_curves(param, value))
        .chain(audio)
        .collect();
    let types: Vec<_> = program_params(definition.params.iter())
        .map(|param| param.ty.clone())
        .chain(definition.audio.iter().map(|_| Type::Track))
        .collect();
    let params = BoundParams::bind_values(&types, values)?;
    if !params.accepts_automation(&automation) {
        return Err(BindingError {
            message: "automation does not match its declaration".into(),
        });
    }
    Ok(Invocation {
        definition: Arc::clone(definition),
        params,
        automation,
    })
}

/// A definition bound to validated values and automation.
#[derive(Clone, Debug)]
pub struct Invocation {
    definition: Arc<DefinitionBuilder>,
    params: BoundParams,
    automation: Box<[AutomationBinding]>,
}

impl Invocation {
    /// The open function. Argument values belong to this call alone.
    pub fn definition(&self) -> CheckedDefinition {
        CheckedDefinition(self.definition.clone())
    }

    pub fn params(&self) -> &BoundParams {
        &self.params
    }

    pub fn automation(&self) -> &[AutomationBinding] {
        &self.automation
    }

    /// Whether it samples pixels of the current fixture other than the
    /// current one: by index, by offset, or along it in a scan.
    pub fn reads_fixture_pixels(&self) -> bool {
        let graph = &self.definition.graph;
        expressions::reachable(graph, self.definition.root)
            .into_iter()
            .any(|node| match graph.op(node) {
                Op::Scan { .. } => true,
                Op::Read { pixel, .. } => !matches!(pixel, SignalPixel::Current),
                _ => false,
            })
    }

    /// The reusable expression before substitution of this call's bindings.
    pub fn body(&self) -> Body<'_> {
        self.definition.body()
    }
}

#[derive(Clone, Debug)]
pub struct CheckedScript {
    definitions: Arc<[CheckedDefinition]>,
    helpers: Arc<[Helper]>,
}

/// A helper checked with open arguments. At a call site the frontend also
/// checks the body with the actual arguments for audio and presence rules.
#[derive(Clone, Debug)]
pub struct Helper {
    pub name: Identifier,
    pub arguments: Vec<(Identifier, expressions::Product)>,
    pub graph: Expressions,
    pub result: expressions::Product,
}

impl CheckedScript {
    pub fn definitions(&self) -> impl ExactSizeIterator<Item = &CheckedDefinition> {
        self.definitions.iter()
    }
    pub fn helpers(&self) -> &[Helper] {
        &self.helpers
    }
    pub fn into_definitions(self) -> Vec<CheckedDefinition> {
        self.definitions.to_vec()
    }
}
#[derive(Default)]
pub struct ScriptBuilder {
    definitions: Vec<CheckedDefinition>,
    helpers: Vec<Helper>,
}
impl ScriptBuilder {
    pub fn helper(&mut self, mut helper: Helper) {
        helper.graph.freeze();
        self.helpers.push(helper);
    }
    pub fn push(&mut self, d: CheckedDefinition) {
        self.definitions.push(d)
    }
    pub fn finish(self) -> Result<CheckedScript, SurfaceError> {
        let mut names = std::collections::HashSet::new();
        if !self.definitions.iter().all(|d| names.insert(d.name())) {
            return Err(SurfaceError);
        }
        let mut functions = std::collections::HashSet::new();
        for h in &self.helpers {
            let mut names = std::collections::HashSet::new();
            let graph = &h.graph;
            let roots = h.result.leaves();
            if !functions.insert(&h.name)
                || graph.inputs() != 0
                || !h.arguments.iter().all(|(name, _)| names.insert(name))
                || h.arguments.iter().flat_map(|(_, v)| v.leaves()).count() != graph.params().len()
                || !h
                    .arguments
                    .iter()
                    .flat_map(|(_, v)| v.leaves())
                    .enumerate()
                    .all(|(i, n)| {
                        n.index() < graph.nodes().len()
                            && matches!(graph.op(n),Op::Param(j) if i==*j as usize)
                    })
                || roots.is_empty()
                || !roots.iter().all(|&n| {
                    n.index() < graph.nodes().len()
                        && graph.loops_of(n).is_empty()
                        && graph.valid(n)
                })
            {
                return Err(SurfaceError);
            }
        }
        Ok(CheckedScript {
            definitions: self.definitions.into(),
            helpers: self.helpers.into(),
        })
    }
}
