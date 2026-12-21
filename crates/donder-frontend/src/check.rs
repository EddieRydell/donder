//! All expression functions produce IDs in the same checked arena. Facts
//! are transient side conditions keyed by those IDs, not a second AST.
use crate::{
    builtins,
    syntax::{self, Block, Decl, Diagnostic, Expr, Name, Span},
};
use donder_ir::{
    Builder, Definitions, Domain, EnumId, ExprId as E, Literal, Observation, Op, ResourceKind, Type,
};
use donder_values::{Color, Kind, Number, Primitive as P, Scalar};
use std::collections::{BTreeMap, BTreeSet};
mod call;
mod declarations;
mod expressions;
mod operators;
mod reductions;

#[derive(Clone, Copy, Eq, PartialEq)]
enum Exit {
    Value,
    Sample,
    Reduction,
}
type Result<T> = std::result::Result<T, Diagnostic>;
const INT: Type = Type::Scalar(Kind::Int);
const FLOAT: Type = Type::Scalar(Kind::Float);
const BOOL: Type = Type::Scalar(Kind::Bool);
const COLOR: Type = Type::Scalar(Kind::Color);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultValue {
    Scalar(Scalar),
    Text(String),
    Option(usize),
}
#[derive(Clone, Debug)]
pub struct Parameter {
    pub name: Name,
    pub ty: Type,
    pub description: Option<String>,
    pub range: Option<(Scalar, Scalar)>,
    pub default: Option<DefaultValue>,
}
#[derive(Clone, Debug)]
pub struct Variant {
    pub name: Name,
    pub fields: Vec<Parameter>,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Requirement {
    FixedAudioSetting,
    Bands,
    NonNegative,
    Present,
    Uniform,
    TableInput,
}
#[derive(Clone, Debug)]
pub struct Obligation {
    pub parameter: usize,
    pub requirement: Requirement,
    pub span: Span,
}
#[derive(Clone, Debug)]
pub struct Definition {
    pub name: Name,
    pub description: Option<String>,
    pub operator: bool,
    pub parameters: Vec<Parameter>,
    pub inputs: Vec<Name>,
    /// Index in Definitions::roots(). The root accepts a product of
    /// parameters, input signals and the following requested integrals.
    pub root: usize,
    pub integrals: Vec<usize>,
    pub obligations: Vec<Obligation>,
}
pub struct Script {
    pub ir: Definitions,
    pub definitions: Vec<Definition>,
    pub variants: BTreeMap<EnumId, Vec<Variant>>,
    pub references: BTreeMap<Span, Span>,
    pub expressions: BTreeMap<Span, E>,
}
fn error(span: Span, msg: impl Into<String>) -> Diagnostic {
    Diagnostic {
        span,
        message: msg.into(),
        fix: None,
    }
}
fn array(item: Type) -> Type {
    Type::Product(vec![Type::Field(Domain::Range, Box::new(item)), INT])
}
fn array_item(ty: &Type) -> Option<&Type> {
    if let Type::Product(parts) = ty
        && let [Type::Field(Domain::Range, item), INT] = parts.as_slice()
    {
        return Some(item);
    }
    None
}

#[derive(Clone, Default)]
struct Facts {
    // Exact lexical aliases can share a presence proof within a scope.
    // A call creates a fresh observation of its helper's result.
    alias: Option<E>,
    parts: Vec<Facts>,
    pixel: bool,
    signal: bool,
    reduction: bool,
    index: bool,
    light: bool,
    missing: bool,
    // Known lower bound on the sign of a present float. Used to prove
    // that a partial operation is defined (e.g. sqrt of a squared length).
    nonnegative: bool,
    constant: Option<Scalar>,
    parameter: Option<usize>,
    // A strict let evaluates its RHS even if the result ignores the
    // value. Only the inputs that supply a value can make it missing.
    formals: BTreeSet<usize>,
    presence_inputs: BTreeSet<usize>,
}
impl Facts {
    fn instantiate(&mut self, values: &[E], facts: &BTreeMap<E, Facts>) {
        self.alias = None;
        let presence = std::mem::take(&mut self.presence_inputs);
        for j in std::mem::take(&mut self.formals) {
            let actual = &facts[&values[j]];
            if presence.contains(&j) {
                self.include(actual);
            } else {
                self.observe(actual);
            }
        }
        self.parameter = self.parameter.and_then(|j| facts[&values[j]].parameter);
        for part in &mut self.parts {
            part.instantiate(values, facts)
        }
    }
    fn choice(test: &Self, left: &Self, right: &Self) -> Self {
        let mut f = Self::default();
        for x in [test, left, right] {
            f.include(x)
        }
        f.missing = left.missing || right.missing;
        f.nonnegative = left.nonnegative && right.nonnegative;
        f.parts = left
            .parts
            .iter()
            .zip(&right.parts)
            .map(|(a, b)| Self::choice(test, a, b))
            .collect();
        f
    }
    fn observe(&mut self, rhs: &Self) {
        self.pixel |= rhs.pixel;
        self.signal |= rhs.signal;
        self.reduction |= rhs.reduction;
        self.index |= rhs.index;
        self.light |= rhs.light;
        self.formals.extend(&rhs.formals);
    }
    fn include(&mut self, rhs: &Self) {
        self.observe(rhs);
        self.missing |= rhs.missing;
        self.presence_inputs.extend(&rhs.presence_inputs);
    }
}
#[derive(Clone, Default)]
struct Scope {
    parameters: BTreeSet<Span>,
    locals: BTreeMap<String, (Span, E)>,
    inputs: BTreeMap<String, (Span, E)>,
    present: BTreeSet<E>,
    integrals: BTreeMap<String, (usize, E)>,
    obligations: Vec<Obligation>,
}
#[derive(Clone)]
struct Helper {
    arguments: Vec<Type>,
    root: E,
    result: Facts,
    obligations: Vec<Obligation>,
}
struct Checker<'a> {
    b: Builder,
    doc: &'a syntax::Document,
    names: BTreeMap<String, usize>,
    enums: BTreeMap<String, EnumId>,
    variants: BTreeMap<EnumId, Vec<Variant>>,
    visiting: BTreeSet<usize>,
    helpers: BTreeMap<usize, Helper>,
    scope: Scope,
    facts: BTreeMap<E, Facts>,
    references: BTreeMap<Span, Span>,
    expressions: BTreeMap<Span, E>,
    bound: Option<BTreeMap<Span, E>>,
    roots: Vec<E>,
    span: Span,
}
pub fn check(source: &str) -> std::result::Result<Script, Vec<Diagnostic>> {
    elaborate(&syntax::parse(source))
}

/// Checked facts available even when another declaration failed. No executable
/// program escapes admission on a failed check.
#[derive(Default)]
pub struct Analysis {
    pub diagnostics: Vec<Diagnostic>,
    pub references: BTreeMap<Span, Span>,
    pub types: BTreeMap<Span, String>,
    pub bindings: BTreeSet<Span>,
}

pub fn analyze(doc: &syntax::Document) -> Analysis {
    let mut analysis = Analysis::default();
    if let Err(errors) = run(doc, Some(&mut analysis)) {
        analysis.diagnostics = errors;
    }
    analysis
}

pub fn valid_identifier(text: &str, pascal: bool) -> bool {
    text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && declarations::spelling(
            &Name {
                text: text.to_owned(),
                span: Span::default(),
            },
            pascal,
        )
        .is_ok()
}

pub fn elaborate(doc: &syntax::Document) -> std::result::Result<Script, Vec<Diagnostic>> {
    run(doc, None)
}
fn run(
    doc: &syntax::Document,
    analysis: Option<&mut Analysis>,
) -> std::result::Result<Script, Vec<Diagnostic>> {
    let mut c = Checker {
        b: Builder::new(vec![]).expect("empty layout"),
        doc,
        names: BTreeMap::new(),
        enums: BTreeMap::new(),
        variants: BTreeMap::new(),
        visiting: BTreeSet::new(),
        helpers: BTreeMap::new(),
        scope: Scope::default(),
        facts: BTreeMap::new(),
        references: BTreeMap::new(),
        expressions: BTreeMap::new(),
        bound: analysis.is_some().then(BTreeMap::new),
        roots: vec![],
        span: Span::default(),
    };
    let mut diagnostics = doc.diagnostics.clone();
    let mut definitions = vec![];
    for (i, d) in doc.declarations.iter().enumerate() {
        if let Err(e) = c.register(i, d) {
            diagnostics.push(e)
        }
    }
    for (i, d) in doc.declarations.iter().enumerate() {
        let r = match &d.kind {
            Decl::Enum(_) => c.named_enum(&d.name).map(|_| ()),
            Decl::Function { .. } => c.helper(i, &d.name).map(|_| ()),
            Decl::Sample { .. } => c.sample(d).map(|def| definitions.push(def)),
        };
        if let Err(e) = r {
            diagnostics.push(e)
        }
    }
    if let Some(a) = analysis {
        a.references.clone_from(&c.references);
        let bound = c.bound.take().unwrap();
        a.bindings.extend(bound.keys().copied());
        for (&span, &e) in c.expressions.iter().chain(&bound) {
            let ty = match c.ty(e) {
                Type::Scalar(kind) => format!("{kind:?}").to_ascii_lowercase(),
                Type::Resource(kind) => format!("{kind:?}").to_ascii_lowercase(),
                ty => format!("{ty:?}"),
            };
            a.types.insert(span, ty);
        }
    }
    if !diagnostics.is_empty() {
        diagnostics.sort_by_key(|d| d.span);
        diagnostics.dedup();
        return Err(diagnostics);
    }
    let ir =
        c.b.definitions(c.roots)
            .map_err(|e| vec![error(c.span, format!("Invalid script definition ({e:?})"))])?;
    Ok(Script {
        ir,
        definitions,
        variants: c.variants,
        references: c.references,
        expressions: c.expressions,
    })
}
impl Checker<'_> {
    fn ty(&self, e: E) -> &Type {
        self.b.ty(e).expect("local ID")
    }
    fn origin(&self, e: E) -> E {
        self.facts[&e].alias.unwrap_or(e)
    }
    fn alias(&self, value: E) -> Facts {
        let mut facts = self.facts[&value].clone();
        facts.alias = Some(self.origin(value));
        facts
    }
    fn node(&mut self, op: Op, args: impl Into<Box<[E]>>) -> Result<E> {
        let args = args.into();
        let mut facts = Facts::default();
        for i in &args {
            if self.scope.present.contains(&self.origin(*i)) {
                facts.observe(&self.facts[i])
            } else {
                facts.include(&self.facts[i])
            }
        }
        match &op {
            Op::Let(_) => {
                facts = self.alias(args[1]);
                // Check the evaluation of the whole block, preserving
                // per-field facts for later projections of its value.
                facts.observe(&self.facts[&args[0]]);
            }
            Op::Tuple => facts.parts = args.iter().map(|x| self.facts[x].clone()).collect(),
            Op::Project(i) => {
                if let Some(part) = self.facts[&args[0]].parts.get(*i) {
                    facts = part.clone()
                }
            }
            Op::If | Op::CaseOpt(_) => {
                facts = Facts::choice(
                    &self.facts[&args[0]],
                    &self.facts[&args[1]],
                    &self.facts[&args[2]],
                );
                // The selected Keep arm can return the option payload.
                // In particular a skipped reduction item is harmless,
                // whereas a kept missing one can poison the state.
                if matches!(op, Op::CaseOpt(_)) {
                    facts.include(&self.facts[&args[0]]);
                }
            }
            Op::At if self.ty(args[0]) == &Type::signal() => {
                facts.missing = true;
            }
            Op::Literal(Literal::Scalar(v)) => facts.constant = Some(*v),
            Op::Prim(p) => {
                let constants = args
                    .iter()
                    .map(|i| self.facts[i].constant)
                    .collect::<Option<Vec<_>>>();
                facts.constant = constants.and_then(|v| p.apply(&v));
                if matches!(p, P::Float | P::Int | P::Floor | P::Neg) && args.len() == 1 {
                    facts.parameter = self.facts[&args[0]].parameter;
                }
                let number = |i: usize| match self.facts[&args[i]].constant {
                    Some(Scalar::Float(v)) => v.get(),
                    _ => None,
                };
                let nonnegative = |i: usize| self.facts[&args[i]].nonnegative;
                facts.nonnegative = match p {
                    P::Sqrt | P::Exp | P::Abs | P::Fract | P::Rand | P::Step | P::Smoothstep => {
                        true
                    }
                    P::Max => nonnegative(0) || nonnegative(1),
                    P::Mul if self.origin(args[0]) == self.origin(args[1]) => true,
                    P::Add | P::Mul | P::Min => nonnegative(0) && nonnegative(1),
                    _ => false,
                };
                match p {
                    P::ValueOr => {
                        let fallback = &self.facts[&args[1]];
                        facts.missing = fallback.missing;
                        facts.presence_inputs.clone_from(&fallback.presence_inputs);
                    }
                    P::Div | P::Rem | P::FloorDiv if self.ty(args[0]) != &INT => {
                        facts.missing |= number(1).is_none_or(|x| x == 0.);
                    }
                    P::Sqrt => facts.missing |= !nonnegative(0),
                    P::Tan => facts.missing = true,
                    P::Log => facts.missing |= number(0).is_none_or(|x| x <= 0.),
                    P::Pow => {
                        facts.missing |= !number(0).is_some_and(|x| x > 0.)
                            && !number(1)
                                .is_some_and(|y| y >= 0. && (nonnegative(0) || y.fract() == 0.));
                    }
                    P::Smoothstep => {
                        facts.missing |= number(0).zip(number(1)).is_none_or(|(x, y)| x == y);
                    }
                    _ => {}
                }
            }
            Op::Observe(o) => {
                facts.pixel |= matches!(
                    o,
                    Observation::Pixel
                        | Observation::Index
                        | Observation::Fraction
                        | Observation::X
                        | Observation::Y
                        | Observation::Z
                        | Observation::Member
                        | Observation::Strand
                        | Observation::Along
                );
                facts.missing |= matches!(
                    o,
                    Observation::MarkAt
                        | Observation::MarkDuration
                        | Observation::CurveFirstCrossing
                        | Observation::CurveLastCrossing
                );
            }
            _ => {}
        }
        if let Some(Scalar::Float(v)) = facts.constant {
            facts.missing = v.get().is_none();
            facts.nonnegative = v.get().is_some_and(|x| x >= 0.);
        }
        let id = self
            .b
            .add(op, args)
            .map_err(|e| error(self.span, format!("Invalid expression ({e:?})")))?;
        if matches!(self.ty(id), &INT | &BOOL) {
            facts.missing = false;
            facts.presence_inputs.clear();
            facts.nonnegative = false;
        }
        self.facts.insert(id, facts);
        Ok(id)
    }
    fn scalar(&mut self, x: Scalar) -> Result<E> {
        self.node(Op::Literal(Literal::Scalar(x)), [])
    }
    fn int(&mut self, x: i32) -> Result<E> {
        self.scalar(Scalar::Int(x))
    }
    fn float(&mut self, x: f32) -> Result<E> {
        self.scalar(Scalar::Float(Number::new(x)))
    }
    fn boolean(&mut self, x: bool) -> Result<E> {
        self.scalar(Scalar::Bool(x))
    }
    fn prim(&mut self, p: P, args: impl Into<Box<[E]>>) -> Result<E> {
        self.node(Op::Prim(p), args)
    }
    fn project(&mut self, x: E, i: usize) -> Result<E> {
        self.node(Op::Project(i), [x])
    }
    fn binder(&mut self, t: Type) -> Result<donder_ir::Binder> {
        self.b
            .binder(t)
            .map_err(|_| error(self.span, "Invalid binding type"))
    }
    fn variable(&mut self, t: Type) -> Result<(donder_ir::Binder, E)> {
        let b = self.binder(t)?;
        Ok((b, self.node(Op::Var(b), [])?))
    }
}
