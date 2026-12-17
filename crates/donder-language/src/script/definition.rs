//! Reusable checked definitions and validated calls with their values and automation.
use super::check::{self, Definition};
use super::declarations::{check_ranges, map_curves, program_params};
use super::syntax::ast::DeclarationKind;
use super::{Diagnostic, OperatorInputDecl, ParamDecl, ParamRange};
use crate::ir::Op;
use crate::ir::interval::{Bounds, interval};
use donder_runtime_types::PreparedAutomation;
use donder_runtime_types::bytecode::SignalPixel;
use donder_runtime_types::{BindingError, BoundParams, Identifier, Type, Value};
use std::sync::Arc;

/// A checked effect or operator declaration. An effect is an operator with
/// no signal inputs.
#[derive(Clone, Debug)]
pub struct CheckedDefinition(Arc<Definition>);

impl PartialEq for CheckedDefinition {
    fn eq(&self, other: &Self) -> bool {
        same_definition(&self.0, &other.0)
    }
}

fn same_definition(a: &Arc<Definition>, b: &Arc<Definition>) -> bool {
    Arc::ptr_eq(a, b)
        || (a.name == b.name && a.params == b.params && a.fingerprint == b.fingerprint)
}

/// A read-only view of a declaration's typed expression. Node identifiers
/// belong to this graph. Specialization builds a fresh graph.
#[derive(Clone, Copy)]
pub struct Body<'a> {
    pub graph: &'a crate::ir::Graph,
    pub root: crate::ir::Node,
}

impl Definition {
    fn body(&self) -> Body<'_> {
        Body {
            graph: &self.graph,
            root: self.root,
        }
    }
}

/// Elaborate once. Both consumers use the same immutable, unsimplified terms.
pub fn check_script(source: &str) -> Result<Vec<CheckedDefinition>, Vec<Diagnostic>> {
    let module = super::syntax::parse(source)?;
    check::check_recording(module, source, false).0.map(checked)
}

pub(crate) fn checked(definitions: Vec<Definition>) -> Vec<CheckedDefinition> {
    definitions
        .into_iter()
        .map(|d| CheckedDefinition(Arc::new(d)))
        .collect()
}

impl CheckedDefinition {
    pub fn body(&self) -> Body<'_> {
        self.0.body()
    }
    pub fn span(&self) -> super::TextSpan {
        self.0.span
    }

    /// Bind instantaneous values, with any audio tracks after the program values.
    pub fn bind(&self, values: Vec<Value>) -> Result<Reference<'_>, BindingError> {
        let invocation = invoke(&self.0, values, Box::default())?;
        Ok(Reference {
            body: self.0.body(),
            params: invocation
                .params
                .values()
                .iter()
                .cloned()
                .map(Some)
                .collect(),
        })
    }
}

pub struct Reference<'a> {
    body: Body<'a>,
    params: Vec<Option<Value>>,
}

impl Reference<'_> {
    /// None signals an unavailable observation or an exceeded iteration bound.
    pub fn sample(&self, env: &dyn crate::ir::Observation) -> Option<donder_runtime_types::Color> {
        crate::ir::Evaluator::new(self.body.graph, &self.params).observe(self.body.root, env)
    }
}

impl CheckedDefinition {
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
    pub fn audio(&self) -> &[super::AudioSpec] {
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

    /// Positional `values`, as [`super::program_values`] orders them,
    /// respect every declared range and the
    /// iteration limit of reductions bounded by parameter lengths.
    pub fn check_values(&self, values: &[Value]) -> Result<(), BindingError> {
        check_values(&self.0, values, &[])
    }

    /// Bind validated positional values and automation. An automated
    /// parameter's length is unknown, so no reduction may be bounded by a
    /// live marks parameter's.
    pub fn invoke(
        &self,
        values: Vec<Value>,
        automation: Box<[PreparedAutomation]>,
    ) -> Result<Invocation, BindingError> {
        invoke(&self.0, values, automation)
    }
}

fn sets_audio(definition: &Definition, index: usize) -> bool {
    definition
        .audio
        .iter()
        .any(|spec| spec.params().any(|param| param == index))
}

fn check_values(
    definition: &Definition,
    values: &[Value],
    automation: &[PreparedAutomation],
) -> Result<(), BindingError> {
    let params: Vec<&ParamDecl> = program_params(definition.params.iter()).collect();
    let expected = params.len() + definition.audio.len();
    if values.len() != expected {
        return Err(BindingError {
            message: format!("expected {expected} values, found {}", values.len()),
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
    if definition.length_bounds.is_empty() {
        return Ok(());
    }
    let ranges: Vec<_> = params
        .iter()
        .map(|param| match (&param.ty, param.range) {
            (Type::Int, Some(ParamRange::Int { min, max })) => {
                Some((f64::from(min), f64::from(max)))
            }
            (Type::Float, Some(ParamRange::Float { min, max })) => {
                Some((f64::from(min), f64::from(max)))
            }
            _ => None,
        })
        .collect();
    let lengths: Vec<_> = values
        .iter()
        .enumerate()
        .map(|(index, value)| match value {
            _ if automation
                .iter()
                .any(|binding| usize::from(binding.param_index) == index) =>
            {
                None
            }
            Value::Array(items) => Some(items.len()),
            Value::Marks(marks) => Some(marks.len()),
            _ => None,
        })
        .collect();
    let bounds = Bounds {
        ranges: &ranges,
        lengths: &lengths,
    };
    for &(start, end) in &definition.length_bounds {
        let range = interval(&definition.graph, start, &bounds).iterations_to(interval(
            &definition.graph,
            end,
            &bounds,
        ));
        if range.max.is_nan() || range.max > donder_runtime_types::bytecode::MAX_ITERATIONS as f64 {
            return Err(BindingError {
                message: format!(
                    "a reduction can run {} times with these parameter values; the limit is {}",
                    if range.max.is_finite() {
                        range.max.to_string()
                    } else {
                        "unboundedly many".into()
                    },
                    donder_runtime_types::bytecode::MAX_ITERATIONS
                ),
            });
        }
    }
    Ok(())
}

fn invoke(
    definition: &Arc<Definition>,
    values: Vec<Value>,
    automation: Box<[PreparedAutomation]>,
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
    definition: Arc<Definition>,
    params: BoundParams,
    automation: Box<[PreparedAutomation]>,
}

impl Invocation {
    pub fn params(&self) -> &BoundParams {
        &self.params
    }

    pub fn automation(&self) -> &[PreparedAutomation] {
        &self.automation
    }

    /// Whether it samples pixels of the current fixture other than the
    /// current one: by index, by offset, or along it in a scan.
    pub fn reads_fixture_pixels(&self) -> bool {
        let graph = &self.definition.graph;
        crate::ir::reachable(graph, self.definition.root)
            .into_iter()
            .any(|node| match graph.op(node) {
                Op::Scan { .. } | Op::Tap { .. } => true,
                Op::Read { pixel, .. } => !matches!(pixel, SignalPixel::Current),
                _ => false,
            })
    }

    /// The reusable expression before substitution of this call's bindings.
    pub fn body(&self) -> Body<'_> {
        self.definition.body()
    }

    /// Whether `other` prepares identically: the same definition, bitwise
    /// equal values and the same automation.
    pub fn same(&self, other: &Self) -> bool {
        same_definition(&self.definition, &other.definition)
            && self.params.types() == other.params.types()
            && self
                .params
                .values()
                .iter()
                .zip(other.params.values())
                .all(|(a, b)| a.same(b))
            && self.automation.len() == other.automation.len()
            && self
                .automation
                .iter()
                .zip(other.automation.iter())
                .all(|(a, b)| a.same(b))
    }

    /// A hash consistent with [`Self::same`].
    pub fn hash_same<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash;
        self.definition.name.hash(state);
        self.definition.fingerprint.hash(state);
        self.params.types().hash(state);
        for value in self.params.values() {
            value.hash_same(state);
        }
        self.automation.len().hash(state);
        for automation in self.automation.iter() {
            automation.hash_same(state);
        }
    }
}
