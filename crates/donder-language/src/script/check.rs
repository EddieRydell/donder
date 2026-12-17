//! Name resolution and type checking. A declaration is lowered straight into
//! its definition IR; diagnostics point at the syntax that produced a node.
//! A check can also record every name it declares and resolves, which is all
//! editor analysis knows of a script's names.
use super::Diagnostic;
use super::audio::{AudioKind, AudioSpec, Setting};
use super::builtins::{
    self, Builtin, Fit, Lowering, NAMED_TYPES, Read, Signature, builtin, context_field,
    context_value, describe, is_context_scope,
};
use super::declarations::{OperatorInputDecl, ParamDecl, ParamRange, program_params};
use super::syntax::ast::*;
use super::syntax::lexer::{Keyword, TextSpan};
use crate::analysis::{ScriptReference, ScriptTarget, Symbol, SymbolKind};
use crate::ir::Ternary;
use crate::ir::{Binary, Domain, Graph, LoopId, LoopSet, Node, Op, Param, Reducer, Unary};
use crate::names::{NameError, NameKind, name_from_text, pascal_from_snake};
use donder_runtime_types::Color;
use donder_runtime_types::bytecode::{Edges, MAX_ITERATIONS, SignalPixel};
use donder_runtime_types::{Identifier, Type, Value};
use std::rc::Rc;

mod tuples;
use tuples::resolve_shape;
pub(crate) use tuples::{Shape, Val};

/// One checked effect or operator.
#[derive(Clone, Debug)]
pub(crate) struct Definition {
    pub(crate) kind: DeclarationKind,
    pub(crate) name: Identifier,
    pub(crate) description: Option<String>,
    pub(crate) params: Vec<ParamDecl>,
    pub(crate) inputs: Vec<OperatorInputDecl>,
    pub(crate) graph: Graph,
    /// The current pixel's color.
    pub(crate) root: Node,
    /// Iteration counts whose bound depends on the lengths of parameters.
    pub(crate) length_bounds: Vec<(Node, Node)>,
    /// The analyses of the sequence's audio it reads, whose samples are the
    /// parameter slots after the declared ones and their fields, in order.
    pub(crate) audio: Vec<AudioSpec>,
    /// The declaration's name in its source.
    pub(crate) span: TextSpan,
    pub(crate) fingerprint: u64,
}

/// Every name a check declared, and each name it resolved.
#[derive(Debug, Default)]
pub(crate) struct Names {
    pub(crate) symbols: Vec<Symbol>,
    pub(crate) references: Vec<ScriptReference>,
}

impl Names {
    fn define(&mut self, symbol: Symbol) -> usize {
        self.symbols.push(symbol);
        self.symbols.len() - 1
    }
}

/// A name that declares a symbol: what it is and where it is declared.
struct Declared<'a> {
    name: &'a super::syntax::ast::Name,
    kind: SymbolKind,
    extent: TextSpan,
    detail: String,
    description: Option<String>,
    ty: Option<Type>,
    parent: Option<usize>,
}

impl Declared<'_> {
    fn symbol(self) -> Symbol {
        Symbol {
            name: self.name.name.as_str().to_string(),
            kind: self.kind,
            span: self.name.span,
            extent: self.extent,
            detail: self.detail,
            description: self.description,
            ty: self.ty,
            parent: self.parent,
        }
    }
}

/// Check `module`, the parse of `source`. When `recording`, also record its
/// names, even of declarations that fail.
pub(crate) fn check_recording(
    module: Module,
    source: &str,
    recording: bool,
) -> (Result<Vec<Definition>, Vec<Diagnostic>>, Names) {
    let text = |span: TextSpan| &source[span.start.min(source.len())..span.end.min(source.len())];
    let mut names = Names::default();
    let function_symbols = module
        .functions
        .iter()
        .map(|function| {
            recording.then(|| {
                let args = function
                    .args
                    .iter()
                    .map(|(name, ty)| format!("{}: {}", name.name.as_str(), text(ty.span)))
                    .collect::<Vec<_>>()
                    .join(", ");
                names.define(
                    Declared {
                        name: &function.name,
                        kind: SymbolKind::Function,
                        extent: function.span,
                        detail: format!(
                            "{} {}({args}) -> {}",
                            Keyword::Fn.text(),
                            function.name.name.as_str(),
                            text(function.result.span)
                        ),
                        description: function.description.clone(),
                        ty: None,
                        parent: None,
                    }
                    .symbol(),
                )
            })
        })
        .collect::<Rc<[_]>>();
    let enums: Rc<[DeclaredEnum]> = check_enums(module.enums, recording, &mut names).into();
    let functions: Rc<[Function]> = module.functions.into();
    let mut diagnostics = enums
        .iter()
        .flat_map(|declared| declared.diagnostics.clone())
        .collect::<Vec<_>>();
    diagnostics.extend(check_functions(
        &functions,
        &function_symbols,
        &enums,
        source,
        recording,
        &mut names,
    ));
    let mut definitions = Vec::new();
    let mut declaration_diagnostics = Vec::new();
    for declaration in module.declarations {
        let checked = Checker::declaration(
            declaration,
            functions.clone(),
            function_symbols.clone(),
            enums.clone(),
            source,
            recording,
            &mut names,
        );
        match checked {
            Ok(definition) => definitions.push(definition),
            Err(errors) => declaration_diagnostics.extend(errors),
        }
    }
    // Errors in functions make their callers' errors moot.
    if diagnostics.is_empty() {
        diagnostics = declaration_diagnostics;
    }
    // A function's error repeats at every call that inlines it.
    let mut unique = Vec::new();
    for diagnostic in diagnostics {
        if !unique.contains(&diagnostic) {
            unique.push(diagnostic);
        }
    }
    let checked = if unique.is_empty() {
        Ok(definitions)
    } else {
        Err(unique)
    };
    (checked, names)
}

/// A declared enum: its declaration, the problems with it, and the symbols
/// of it, its options and their fields when recorded.
pub(crate) struct DeclaredEnum {
    declaration: EnumDeclaration,
    diagnostics: Vec<Diagnostic>,
    symbol: Option<usize>,
    options: Vec<Option<usize>>,
    fields: Vec<Vec<Option<usize>>>,
}

/// Check every enum declaration: its name, its options and their fields.
fn check_enums(
    declarations: Vec<EnumDeclaration>,
    recording: bool,
    names: &mut Names,
) -> Vec<DeclaredEnum> {
    let mut checked: Vec<DeclaredEnum> = Vec::new();
    for declaration in declarations {
        let mut diagnostics = Vec::new();
        diagnostics.extend(name_diagnostic(NameKind::Definition, &declaration.name));
        if checked
            .iter()
            .any(|other| other.declaration.name.name == declaration.name.name)
        {
            diagnostics.push(Diagnostic::new(
                declaration.name.span,
                format!("`{}` is declared twice", declaration.name.name.as_str()),
            ));
        }
        if let Err(diagnostic) = enum_type(&declaration.options) {
            diagnostics.push(diagnostic);
        }
        let symbol = recording.then(|| {
            names.define(
                Declared {
                    name: &declaration.name,
                    kind: SymbolKind::Enum,
                    extent: declaration.span,
                    detail: format!("{} {}", builtins::ENUM_WORD, declaration.name.name.as_str()),
                    description: declaration.description.clone(),
                    ty: None,
                    parent: None,
                }
                .symbol(),
            )
        });
        let mut options = Vec::new();
        let mut fields = Vec::new();
        for option in &declaration.options {
            let option_symbol = recording.then(|| {
                names.define(
                    Declared {
                        name: &option.name,
                        kind: SymbolKind::EnumOption,
                        extent: option.name.span,
                        detail: format!(
                            "{} (an option of `{}`)",
                            option.name.name.as_str(),
                            declaration.name.name.as_str()
                        ),
                        description: None,
                        ty: None,
                        parent: symbol,
                    }
                    .symbol(),
                )
            });
            options.push(option_symbol);
            fields.push(
                option
                    .fields
                    .iter()
                    .map(|field| {
                        recording.then(|| {
                            names.define(
                                Declared {
                                    name: &field.name,
                                    kind: SymbolKind::Param,
                                    extent: field.name.span,
                                    detail: format!(
                                        "{} (a field of `{}`)",
                                        field.name.name.as_str(),
                                        option.name.name.as_str()
                                    ),
                                    description: field.description.clone(),
                                    ty: None,
                                    parent: option_symbol,
                                }
                                .symbol(),
                            )
                        })
                    })
                    .collect(),
            );
        }
        checked.push(DeclaredEnum {
            declaration,
            diagnostics,
            symbol,
            options,
            fields,
        });
    }
    // Fields may name enums declared after their own.
    for index in 0..checked.len() {
        let problems = checked[index]
            .declaration
            .options
            .iter()
            .filter_map(|option| check_fields(option, &checked).err())
            .collect::<Vec<_>>();
        checked[index].diagnostics.extend(problems);
    }
    checked
}

/// Check every function's declaration and, once on its own, its body, so a
/// function nobody calls is still valid. Iteration bounds that depend on
/// arguments are proven where the function is inlined.
fn check_functions(
    functions: &Rc<[Function]>,
    function_symbols: &Rc<[Option<usize>]>,
    enums: &Rc<[DeclaredEnum]>,
    source: &str,
    recording: bool,
    names: &mut Names,
) -> Vec<Diagnostic> {
    let text = |span: TextSpan| &source[span.start.min(source.len())..span.end.min(source.len())];
    let mut diagnostics = Vec::new();
    for (index, function) in functions.iter().enumerate() {
        let name = function.name.name.as_str();
        diagnostics.extend(name_diagnostic(NameKind::Function, &function.name));
        if functions[..index]
            .iter()
            .any(|other| other.name.name == function.name.name)
        {
            diagnostics.push(Diagnostic::new(
                function.name.span,
                format!("`{name}` is declared twice"),
            ));
        }
        let mut types = Vec::new();
        let mut arg_symbols = Vec::new();
        for (position, (arg, ty)) in function.args.iter().enumerate() {
            diagnostics.extend(name_diagnostic(NameKind::Value, arg));
            if function.args[..position]
                .iter()
                .any(|(other, _)| other.name == arg.name)
            {
                diagnostics.push(Diagnostic::new(
                    arg.span,
                    format!("`{}` is declared twice", arg.name.as_str()),
                ));
            }
            let resolved = resolve_shape(ty, enums);
            if recording {
                names.references.extend(type_reference(ty, enums));
            }
            arg_symbols.push(recording.then(|| {
                names.define(
                    Declared {
                        name: arg,
                        kind: SymbolKind::Argument,
                        extent: arg.span,
                        detail: format!("{}: {}", arg.name.as_str(), text(ty.span)),
                        description: None,
                        ty: resolved.as_ref().ok().and_then(Shape::one).cloned(),
                        parent: function_symbols[index],
                    }
                    .symbol(),
                )
            }));
            match resolved {
                Ok(ty) => types.push(ty),
                Err(diagnostic) => diagnostics.push(diagnostic),
            }
        }
        if recording {
            names
                .references
                .extend(type_reference(&function.result, enums));
        }
        let result = resolve_shape(&function.result, enums)
            .map_err(|diagnostic| diagnostics.push(diagnostic));
        let (Ok(result), true) = (result, types.len() == function.args.len()) else {
            continue;
        };
        let graph = Graph::core(types.iter().flat_map(Shape::params).collect(), 0);
        let mut checker = Checker {
            graph,
            params: Vec::new(),
            inputs: Vec::new(),
            scopes: Vec::new(),
            present: Vec::new(),
            length_bounds: Vec::new(),
            diagnostics: Vec::new(),
            functions: functions.clone(),
            enums: enums.clone(),
            frames: vec![index],
            standalone: true,
            recording,
            names: std::mem::take(names),
            parent: function_symbols[index],
            function_symbols: function_symbols.clone(),
            options: Vec::new(),
            fields: Vec::new(),
            audio: Vec::new(),
            call_span: TextSpan { start: 0, end: 0 },
        };
        let mut slot = 0;
        for (position, (arg, _)) in function.args.iter().enumerate() {
            let value = types[position].read(&mut checker.graph, &mut slot);
            checker
                .scopes
                .push((arg.name.clone(), Some(value), arg_symbols[position]));
        }
        if let Some(value) = checker
            .tail_block(&function.body, Mode::Value)
            .and_then(|outcome| outcome.value)
        {
            checker.require_val(value, &result, function.body.result.span);
        }
        *names = std::mem::take(&mut checker.names);
        diagnostics.extend(checker.diagnostics);
    }
    diagnostics
}

/// The names a pattern binds.
fn pattern_names(pattern: &Pattern) -> Vec<&Name> {
    match pattern {
        Pattern::Name(name) => vec![name],
        Pattern::Tuple(patterns, _) => patterns.iter().flat_map(pattern_names).collect(),
        Pattern::Ignore => Vec::new(),
    }
}

/// The diagnostic for a name that breaks its kind's rule. A name in the wrong
/// case carries the right spelling as its fix.
fn name_diagnostic(kind: NameKind, name: &Name) -> Option<Diagnostic> {
    let text = name.name.as_str();
    let error = kind.check(text).err()?;
    let diagnostic = Diagnostic::new(name.span, error.message(text));
    Some(match error {
        NameError::NotPascalCase => diagnostic.with_fix(pascal_from_snake(text)),
        NameError::NotSnakeCase => diagnostic.with_fix(name_from_text(text, text)),
        NameError::Keyword | NameError::Context | NameError::Builtin => diagnostic,
    })
}

/// A block's result where guards may produce nothing: whether it holds a value,
/// and the value, which is meaningless when it does not. A guard's skipped
/// branch has no value at all, so a consumer that tests `valid` (a reduction
/// filter) reads the guarded value without a redundant choice.
#[derive(Clone)]
struct Outcome {
    valid: Node,
    value: Option<Val>,
}

/// Whether guards without `else` may skip a block.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Value,
    Tail,
}

/// A checked operand, or an unbound name that may be an enum option.
enum Operand {
    Value(Val),
    Option(Identifier, TextSpan),
}

/// A declared value of a declaration: its declaration and symbol.
struct Member<T> {
    value: T,
    symbol: Option<usize>,
}

pub(crate) struct Checker {
    pub(crate) graph: Graph,
    params: Vec<Member<ParamDecl>>,
    inputs: Vec<Member<Identifier>>,
    /// Names in scope, innermost last, with their symbols. A name whose
    /// value failed to check has none, so its uses report nothing more.
    scopes: Vec<(Identifier, Option<Val>, Option<usize>)>,
    // Numeric facts established by enclosing conditions. They apply
    // only to the branch in which the condition holds.
    present: Vec<Node>,
    length_bounds: Vec<(Node, Node)>,
    diagnostics: Vec<Diagnostic>,
    functions: Rc<[Function]>,
    function_symbols: Rc<[Option<usize>]>,
    /// The enums the module declares.
    enums: Rc<[DeclaredEnum]>,
    /// Functions being inlined, innermost last. Their bodies see only their
    /// arguments and context values.
    frames: Vec<usize>,
    /// Checking a function body on its own, with arguments of unknown value.
    standalone: bool,
    recording: bool,
    /// The names recorded so far; inlined function bodies are recorded once,
    /// when checked on their own.
    names: Names,
    /// The symbol whose body is checked.
    parent: Option<usize>,
    /// The enum options of the declaration's parameters, with their symbols.
    options: Vec<(Identifier, usize)>,
    /// The symbol of each option field: its parameter, option and name.
    fields: Vec<(FieldName, usize)>,
    /// The analyses of the sequence's audio the declaration reads, each with
    /// its hidden parameter slot.
    audio: Vec<(AudioSpec, u32)>,
    /// The builtin call being checked, where its expansion reports errors.
    call_span: TextSpan,
}

/// Which part of a reduction's body a reduction reduces.
#[derive(Clone, Copy)]
enum Projection {
    /// The body, or its first item when it is a tuple.
    Whole,
    /// One item of a tuple, counting its items' items in order.
    Leaf(usize),
    /// An item at the first index where the first item reaches `best`.
    Arg { leaf: usize, best: Node },
}

/// A field by its parameter's, its option's and its own name.
#[derive(PartialEq)]
struct FieldName {
    param: Identifier,
    option: Identifier,
    field: Identifier,
}

type Checked<T> = Option<T>;

impl Checker {
    fn declaration(
        declaration: Declaration,
        functions: Rc<[Function]>,
        function_symbols: Rc<[Option<usize>]>,
        enums: Rc<[DeclaredEnum]>,
        source: &str,
        recording: bool,
        names: &mut Names,
    ) -> Result<Definition, Vec<Diagnostic>> {
        let text =
            |span: TextSpan| &source[span.start.min(source.len())..span.end.min(source.len())];
        let mut diagnostics = Vec::new();
        let mut params = Vec::new();
        let mut options = Vec::new();
        let mut fields = Vec::new();
        let (kind, keyword) = match declaration.kind {
            DeclarationKind::Effect => (SymbolKind::Effect, Keyword::Effect),
            DeclarationKind::Operator => (SymbolKind::Operator, Keyword::Operator),
        };
        let symbol = recording.then(|| {
            names.define(
                Declared {
                    name: &declaration.name,
                    kind,
                    extent: declaration.span,
                    detail: format!("{} {}", keyword.text(), declaration.name.name.as_str()),
                    description: declaration.description.clone(),
                    ty: None,
                    parent: None,
                }
                .symbol(),
            )
        });
        let inputs = declaration
            .inputs
            .iter()
            .map(|input| Member {
                value: input.name.clone(),
                symbol: recording.then(|| {
                    names.define(
                        Declared {
                            name: input,
                            kind: SymbolKind::Input,
                            extent: input.span,
                            detail: format!("input {}", input.name.as_str()),
                            description: None,
                            ty: None,
                            parent: symbol,
                        }
                        .symbol(),
                    )
                }),
            })
            .collect::<Vec<_>>();
        let mut names_seen: Vec<&Identifier> = Vec::new();
        diagnostics.extend(name_diagnostic(NameKind::Definition, &declaration.name));
        for input in &declaration.inputs {
            diagnostics.extend(name_diagnostic(NameKind::Member, input));
        }
        for param in &declaration.params {
            diagnostics.extend(name_diagnostic(NameKind::Member, &param.name));
            let param_symbol = recording.then(|| {
                let end = param
                    .default
                    .as_ref()
                    .map(|literal| literal.span)
                    .or(param.range.as_ref().map(|(_, max)| max.span))
                    .unwrap_or(param.ty.span);
                names.define(
                    Declared {
                        name: &param.name,
                        kind: SymbolKind::Param,
                        extent: param.name.span.to(end),
                        detail: format!(
                            "param {}",
                            text(TextSpan {
                                start: param.name.span.start,
                                end: end.end,
                            })
                        ),
                        description: param.description.clone(),
                        ty: resolve_param_type(&param.ty, &enums).ok(),
                        parent: symbol,
                    }
                    .symbol(),
                )
            });
            let first = options.len();
            if recording {
                names.references.extend(type_reference(&param.ty, &enums));
            }
            if let (TypeKind::Named(name), true) = (&param.ty.kind, recording)
                && let Some(declared) = enums
                    .iter()
                    .find(|declared| &declared.declaration.name.name == name)
            {
                for (index, option) in declared.declaration.options.iter().enumerate() {
                    options.extend(
                        declared.options[index].map(|symbol| (option.name.name.clone(), symbol)),
                    );
                    for (field, symbol) in option.fields.iter().zip(&declared.fields[index]) {
                        if let Some(symbol) = *symbol {
                            fields.push((
                                FieldName {
                                    param: param.name.name.clone(),
                                    option: option.name.name.clone(),
                                    field: field.name.name.clone(),
                                },
                                symbol,
                            ));
                        }
                    }
                }
            }
            if let (TypeKind::Enum(choices), true) = (&param.ty.kind, recording) {
                for option in choices {
                    let option_symbol = names.define(
                        Declared {
                            name: &option.name,
                            kind: SymbolKind::EnumOption,
                            extent: option.name.span,
                            detail: format!(
                                "{} (an option of `{}`)",
                                option.name.name.as_str(),
                                param.name.name.as_str()
                            ),
                            description: None,
                            ty: None,
                            parent: param_symbol,
                        }
                        .symbol(),
                    );
                    options.push((option.name.name.clone(), option_symbol));
                    for field in &option.fields {
                        let end = field
                            .default
                            .as_ref()
                            .map_or(field.ty.span, |literal| literal.span);
                        let field_symbol = names.define(
                            Declared {
                                name: &field.name,
                                kind: SymbolKind::Param,
                                extent: field.name.span.to(end),
                                detail: format!(
                                    "{} (a field of `{}`)",
                                    text(TextSpan {
                                        start: field.name.span.start,
                                        end: end.end,
                                    }),
                                    option.name.name.as_str()
                                ),
                                description: field.description.clone(),
                                ty: resolve_type(&field.ty, &enums).ok(),
                                parent: Some(option_symbol),
                            }
                            .symbol(),
                        );
                        fields.push((
                            FieldName {
                                param: param.name.name.clone(),
                                option: option.name.name.clone(),
                                field: field.name.name.clone(),
                            },
                            field_symbol,
                        ));
                        names.references.extend(type_reference(&field.ty, &enums));
                        if let TypeKind::Enum(field_options) = &field.ty.kind {
                            for field_option in field_options {
                                let symbol = names.define(
                                    Declared {
                                        name: &field_option.name,
                                        kind: SymbolKind::EnumOption,
                                        extent: field_option.name.span,
                                        detail: format!(
                                            "{} (an option of `{}`)",
                                            field_option.name.name.as_str(),
                                            field.name.name.as_str()
                                        ),
                                        description: None,
                                        ty: None,
                                        parent: Some(field_symbol),
                                    }
                                    .symbol(),
                                );
                                options.push((field_option.name.name.clone(), symbol));
                            }
                        }
                    }
                }
            }
            if let Some(Literal {
                kind: LiteralKind::Name(name),
                span,
            }) = &param.default
                && let Some((_, option)) =
                    options[first..].iter().find(|(option, _)| option == name)
            {
                names.references.push(ScriptReference {
                    span: *span,
                    target: ScriptTarget::Symbol(*option),
                });
            }
            match check_param(param, &enums) {
                Ok(value) => params.push(Member {
                    value,
                    symbol: param_symbol,
                }),
                Err(diagnostic) => diagnostics.push(diagnostic),
            }
        }
        for name in declaration
            .inputs
            .iter()
            .chain(declaration.params.iter().map(|param| &param.name))
        {
            if names_seen.contains(&&name.name) {
                diagnostics.push(Diagnostic::new(
                    name.span,
                    format!("`{}` is declared twice", name.name.as_str()),
                ));
            }
            names_seen.push(&name.name);
        }
        match declaration.kind {
            DeclarationKind::Effect if !declaration.inputs.is_empty() => {
                diagnostics.push(Diagnostic::new(
                    declaration.inputs[0].span,
                    "effects have no signal inputs; declare them on an operator",
                ));
            }
            DeclarationKind::Operator if declaration.inputs.is_empty() => {
                diagnostics.push(Diagnostic::new(
                    declaration.name.span,
                    "an operator declares at least one `input`",
                ));
            }
            _ => {}
        }
        let Some(sample) = &declaration.sample else {
            diagnostics.push(Diagnostic::new(
                declaration.name.span,
                "a declaration needs a `sample` block",
            ));
            return Err(diagnostics);
        };
        // A declaration with errors is still checked for the names it uses.
        let failed = !diagnostics.is_empty();
        if failed && !recording {
            return Err(diagnostics);
        }
        let graph = Graph::core(
            program_params(params.iter().map(|param: &Member<ParamDecl>| &param.value))
                .map(|param| Param {
                    ty: param.ty.clone(),
                    domain: crate::ir::Domain::PARAM,
                    range: param_range(param),
                })
                .collect(),
            declaration.inputs.len() as u32,
        );
        let mut checker = Self {
            graph,
            params,
            inputs,
            scopes: Vec::new(),
            present: Vec::new(),
            length_bounds: Vec::new(),
            diagnostics,
            functions,
            function_symbols,
            enums,
            frames: Vec::new(),
            standalone: false,
            recording,
            names: std::mem::take(names),
            parent: symbol,
            options,
            fields,
            audio: Vec::new(),
            call_span: TextSpan { start: 0, end: 0 },
        };
        let declared = checker.diagnostics.len();
        let root = checker.tail_block(sample, Mode::Tail).and_then(|outcome| {
            let value = checker.one(outcome.value?, sample.result.span)?;
            let value = checker.require(value, &Type::Color, sample.result.span)?;
            // A sample that produces nothing is black.
            let black = checker.graph.color(Color::BLACK);
            Some(checker.graph.select(outcome.valid, value, black))
        });
        *names = std::mem::take(&mut checker.names);
        if failed {
            checker.diagnostics.truncate(declared);
        }
        match root {
            Some(root) if checker.diagnostics.is_empty() => Ok(Definition {
                audio: checker.audio.iter().map(|(spec, _)| spec.clone()).collect(),
                kind: declaration.kind,
                description: declaration.description,
                span: declaration.name.span,
                fingerprint: checker.graph.fingerprint(root),
                name: declaration.name.name,
                params: checker
                    .params
                    .into_iter()
                    .map(|param| param.value)
                    .collect(),
                inputs: declaration
                    .inputs
                    .into_iter()
                    .map(|input| OperatorInputDecl { name: input.name })
                    .collect(),
                graph: checker.graph,
                root,
                length_bounds: checker.length_bounds,
            }),
            _ => Err(checker.diagnostics),
        }
    }

    fn error(&mut self, span: TextSpan, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(span, message));
    }

    /// Report `message` at the call unless `node` is the same for every
    /// pixel of a frame.
    pub(crate) fn require_per_frame(&mut self, node: Node, message: &str) {
        let varies = !self.graph.loops_of(node).is_empty()
            || self
                .graph
                .domain(node)
                .intersects(Domain::PIXEL.union(Domain::SIGNAL));
        if varies {
            self.error(self.call_span, message);
        }
    }

    /// Whether names are recorded here: in the checked body itself, not in a
    /// function body inlined into it.
    fn records(&self) -> bool {
        self.recording && self.frames.len() == usize::from(self.standalone)
    }

    fn refer(&mut self, span: TextSpan, target: ScriptTarget) {
        if self.records() {
            self.names.references.push(ScriptReference { span, target });
        }
    }

    fn refer_symbol(&mut self, span: TextSpan, symbol: Option<usize>) {
        if let Some(symbol) = symbol {
            self.refer(span, ScriptTarget::Symbol(symbol));
        }
    }

    /// A value the checked body declares, named at `name`, of type `ty`.
    fn define(&mut self, name: &Name, kind: SymbolKind, shape: &Shape) -> Option<usize> {
        let detail = match kind {
            SymbolKind::Let => format!("let {}: {}", name.name.as_str(), shape.text()),
            _ => format!("{}: {}", name.name.as_str(), shape.text()),
        };
        self.records().then(|| {
            self.names.define(
                Declared {
                    name,
                    kind,
                    extent: name.span,
                    detail,
                    description: None,
                    ty: shape.one().cloned(),
                    parent: self.parent,
                }
                .symbol(),
            )
        })
    }

    /// A value bound by name in the scope of the block being checked.
    fn bind(&mut self, name: &Name, kind: SymbolKind, value: Val) {
        let shape = self.shape(&value);
        let symbol = self.define(name, kind, &shape);
        self.scopes.push((name.name.clone(), Some(value), symbol));
    }

    /// Bind `pattern` to `value`, or, when it failed, mark its names so
    /// their uses report nothing more.
    fn bind_pattern(&mut self, pattern: &Pattern, value: Option<Val>) -> bool {
        match (pattern, value) {
            (Pattern::Ignore, _) => true,
            (Pattern::Name(name), Some(value)) => {
                self.bind(name, SymbolKind::Let, value);
                true
            }
            (Pattern::Name(name), None) => {
                self.scopes.push((name.name.clone(), None, None));
                false
            }
            (Pattern::Tuple(patterns, _), Some(Val::Tuple(items)))
                if patterns.len() == items.len() =>
            {
                let mut bound = true;
                for (pattern, item) in patterns.iter().zip(items) {
                    bound &= self.bind_pattern(pattern, Some(item));
                }
                bound
            }
            (Pattern::Tuple(patterns, pattern_span), value) => {
                if let Some(value) = value {
                    let message = format!(
                        "this pattern takes a tuple of {} items, but the value is {}",
                        patterns.len(),
                        self.shape(&value).describe()
                    );
                    self.error(*pattern_span, message);
                }
                for pattern in patterns {
                    self.bind_pattern(pattern, None);
                }
                false
            }
        }
    }

    fn ty(&self, node: Node) -> &Type {
        self.graph.ty(node)
    }

    fn assume_presence(&mut self, condition: Node, holds: bool) {
        match *self.graph.op(condition) {
            Op::Unary(Unary::Not, inner) => self.assume_presence(inner, !holds),
            Op::Binary(op, a, b) if *self.ty(a) == Type::Float => {
                let proves = match op {
                    Binary::Equal
                    | Binary::Less
                    | Binary::LessEqual
                    | Binary::Greater
                    | Binary::GreaterEqual => holds,
                    Binary::NotEqual => !holds,
                    _ => false,
                };
                if proves {
                    self.present.extend([a, b]);
                }
            }
            _ => {}
        }
    }

    fn require_present(&mut self, node: Node, span: TextSpan) -> Checked<()> {
        let graph = &self.graph;
        if graph.interval(node).is_finite()
            || (!self.present.is_empty()
                && crate::ir::interval::assuming(
                    graph,
                    node,
                    self.present
                        .iter()
                        .map(|&n| (n, graph.interval(n).present())),
                )
                .is_finite())
        {
            return Some(());
        }
        self.error(span, "this number may be missing where an integer is required. Guard with `is_present` or choose a default with `value_or`");
        None
    }

    fn require(&mut self, node: Node, expected: &Type, span: TextSpan) -> Checked<Node> {
        match (expected, self.ty(node)) {
            (expected, actual) if expected == actual => Some(node),
            (Type::Float, Type::Int) => Some(self.graph.unary(Unary::IntToFloat, node)),
            (Type::Int, Type::Float) => {
                self.require_present(node, span)?;
                Some(self.floored(node))
            }
            (Type::Enum(options), Type::Enum(values))
                if values.iter().all(|value| options.contains(value)) =>
            {
                Some(node)
            }
            (expected, actual) => {
                let message = format!(
                    "expected {}, found {}",
                    describe(expected),
                    describe(actual)
                );
                self.error(span, message);
                None
            }
        }
    }

    fn float(&mut self, expr: &Expr) -> Checked<Node> {
        let node = self.value(expr)?;
        self.require(node, &Type::Float, expr.span)
    }

    fn int(&mut self, expr: &Expr) -> Checked<Node> {
        let node = self.value(expr)?;
        self.require(node, &Type::Int, expr.span)
    }

    fn boolean(&mut self, expr: &Expr) -> Checked<Node> {
        let node = self.value(expr)?;
        self.require(node, &Type::Bool, expr.span)
    }

    fn typed(&mut self, expr: &Expr, expected: &Shape) -> Checked<Val> {
        let value = self.item(expr)?;
        self.require_val(value, expected, expr.span)
    }

    /// A checked block. In `Tail` mode, guards without `else` may skip it.
    fn tail_block(&mut self, block: &Block, mode: Mode) -> Checked<Outcome> {
        let depth = self.scopes.len();
        let facts = self.present.len();
        let mut guards = Vec::new();
        let mut failed = false;
        for statement in &block.statements {
            match statement {
                Statement::Let { pattern, ty, value } => {
                    let named = pattern_names(pattern)
                        .into_iter()
                        .filter_map(|name| name_diagnostic(NameKind::Value, name))
                        .collect::<Vec<_>>();
                    if !named.is_empty() {
                        self.diagnostics.extend(named);
                        self.bind_pattern(pattern, None);
                        failed = true;
                        continue;
                    }
                    if let Some(ty) = ty
                        && self.records()
                    {
                        self.names
                            .references
                            .extend(type_reference(ty, &self.enums));
                    }
                    let checked = match ty {
                        Some(ty) => match resolve_shape(ty, &self.enums) {
                            Ok(ty) => self.typed(value, &ty),
                            Err(diagnostic) => {
                                self.diagnostics.push(diagnostic);
                                None
                            }
                        },
                        None => self.item(value),
                    };
                    if !self.bind_pattern(pattern, checked) {
                        failed = true;
                    }
                }
                Statement::Guard {
                    condition,
                    otherwise,
                    span,
                } => {
                    let condition = self.boolean(condition);
                    let otherwise = match otherwise {
                        Some(otherwise) => self.tail(otherwise, mode).map(Some),
                        None if mode == Mode::Value => {
                            self.error(
                                *span,
                                "a guard without `else` can only skip a sample block or a reduction body",
                            );
                            None
                        }
                        None => Some(None),
                    };
                    match (condition, otherwise) {
                        (Some(condition), Some(otherwise)) => {
                            self.assume_presence(condition, true);
                            guards.push((condition, otherwise, *span))
                        }
                        _ => failed = true,
                    }
                }
            }
        }
        let result = if failed {
            None
        } else {
            self.tail(&block.result, mode)
        };
        self.scopes.truncate(depth);
        self.present.truncate(facts);
        let mut result = result?;
        for (condition, otherwise, span) in guards.into_iter().rev() {
            let otherwise = match otherwise {
                Some(otherwise) => otherwise,
                None => Outcome {
                    valid: self.graph.bool(false),
                    value: None,
                },
            };
            result = self.choose(condition, result, otherwise, span)?;
        }
        Some(result)
    }

    fn choose(
        &mut self,
        condition: Node,
        yes: Outcome,
        no: Outcome,
        span: TextSpan,
    ) -> Checked<Outcome> {
        let value = match (yes.value, no.value) {
            (Some(yes), Some(no)) => {
                let (yes, no) = self.unify_val(yes, no, span)?;
                Some(self.select_val(condition, &yes, &no))
            }
            (value, None) | (None, value) => value,
        };
        Some(Outcome {
            valid: if yes.valid == no.valid {
                yes.valid
            } else {
                self.graph.select(condition, yes.valid, no.valid)
            },
            value,
        })
    }

    /// An expression in a position whose block may be skipped.
    fn tail(&mut self, expr: &Expr, mode: Mode) -> Checked<Outcome> {
        match &expr.kind {
            ExprKind::Block(block) => self.tail_block(block, mode),
            ExprKind::If(condition, yes, no) => {
                let condition = self.boolean(condition);
                let facts = self.present.len();
                if let Some(c) = condition {
                    self.assume_presence(c, true);
                }
                let yes = self.tail_block(yes, mode);
                self.present.truncate(facts);
                if let Some(c) = condition {
                    self.assume_presence(c, false);
                }
                let no = self.tail(no, mode);
                self.present.truncate(facts);
                let (condition, yes, no) = (condition?, yes?, no?);
                self.choose(condition, yes, no, expr.span)
            }
            ExprKind::Match(matched) => self.match_arms(matched, expr.span, mode),
            _ => {
                let value = self.item(expr)?;
                let valid = self.graph.bool(true);
                Some(Outcome {
                    valid,
                    value: Some(value),
                })
            }
        }
    }

    /// Two values of one type: equal types, or an int widened to float.
    fn unify(&mut self, a: Node, b: Node, span: TextSpan) -> Checked<(Node, Node)> {
        match (self.ty(a).clone(), self.ty(b).clone()) {
            (left, right) if left == right => Some((a, b)),
            (Type::Int, Type::Float) => Some((self.graph.unary(Unary::IntToFloat, a), b)),
            (Type::Float, Type::Int) => Some((a, self.graph.unary(Unary::IntToFloat, b))),
            (left, right) => {
                self.error(
                    span,
                    format!(
                        "the branches produce {} and {}",
                        describe(&left),
                        describe(&right)
                    ),
                );
                None
            }
        }
    }

    /// A value that is not a tuple.
    fn value(&mut self, expr: &Expr) -> Checked<Node> {
        let value = self.item(expr)?;
        self.one(value, expr.span)
    }

    /// A value, which may be a tuple.
    fn item(&mut self, expr: &Expr) -> Checked<Val> {
        match self.operand(expr)? {
            Operand::Value(value) => Some(value),
            Operand::Option(name, span) => {
                let hint = if self.frames.is_empty() {
                    ""
                } else {
                    "; a function sees only its arguments and context values"
                };
                self.error(span, format!("unknown name `{}`{hint}", name.as_str()));
                None
            }
        }
    }

    fn operand(&mut self, expr: &Expr) -> Checked<Operand> {
        let one = |node: Option<Node>| node.map(|node| Operand::Value(Val::One(node)));
        let value = match &expr.kind {
            ExprKind::Literal(literal) => return one(self.literal(literal, expr.span)),
            ExprKind::Name(name) => return self.name(name, expr.span),
            ExprKind::Field(target, field) => return one(self.field(target, field)),
            ExprKind::Call(name, args) => self.call(name, args, expr.span)?,
            ExprKind::Index(target, index) => self.index(target, index)?,
            ExprKind::Unary(UnaryOp::Negate, operand) => {
                let value = self.item(operand)?;
                self.negate(value, expr.span)?
            }
            ExprKind::Unary(UnaryOp::Not, operand) => {
                let value = self.value(operand)?;
                if *self.ty(value) != Type::Bool {
                    let message = format!("`!` needs a bool, found {}", describe(self.ty(value)));
                    self.error(expr.span, message);
                    return None;
                }
                Val::One(self.graph.unary(Unary::Not, value))
            }
            ExprKind::Binary(op, left, right) => self.binary(*op, left, right, expr.span)?,
            ExprKind::Array(items) => return one(self.array(items, expr.span)),
            ExprKind::Tuple(items) => self.tuple(items)?,
            ExprKind::Item(target, index, span) => self.tuple_item(target, *index, *span)?,
            ExprKind::If(..) | ExprKind::Block(_) | ExprKind::Match(_) => {
                let outcome = self.tail(expr, Mode::Value)?;
                outcome.value?
            }
            ExprKind::Reduce(reduction) => {
                self.reduction(reduction, expr.span, Projection::Whole)?
            }
            ExprKind::Scan(scan) => return one(self.scan(scan)),
        };
        Some(Operand::Value(value))
    }

    fn literal(&mut self, literal: &LiteralKind, span: TextSpan) -> Checked<Node> {
        Some(match literal {
            LiteralKind::Int(value) => match i32::try_from(*value) {
                Ok(value) => self.graph.int(value),
                Err(_) => {
                    self.error(span, "integer literal is out of range");
                    return None;
                }
            },
            LiteralKind::Float(value) => self.graph.float(*value),
            LiteralKind::Bool(value) => self.graph.bool(*value),
            LiteralKind::Color(value) => self.graph.color(*value),
            LiteralKind::Name(name) => {
                return self.value(&Expr {
                    kind: ExprKind::Name(name.clone()),
                    span,
                });
            }
            LiteralKind::String(text) => match text_value(text) {
                Some(value) => self.graph.typed_constant(value, Type::Text),
                None => {
                    self.error(span, TEXT_ERROR);
                    return None;
                }
            },
        })
    }

    /// A table of `len` entries: the body at each index, or with
    /// [`Reducer::RunningSum`] its running sums.
    pub(crate) fn tabulated(
        &mut self,
        reducer: Reducer,
        len: i32,
        body: impl FnOnce(&mut Self, Node) -> Node,
    ) -> Node {
        let (start, end) = (self.graph.int(0), self.graph.int(len));
        match self.graph.begin_loop(start, end, false) {
            Ok((id, index)) => {
                let value = body(self, index);
                self.graph.finish_loop(id, reducer, value, None, None)
            }
            Err(_) => {
                let message = format!("a definition has at most {} reductions", LoopSet::LIMIT);
                self.error(self.call_span, message);
                self.graph.typed_constant(
                    Value::Array(std::sync::Arc::from([])),
                    Type::array(Type::Int),
                )
            }
        }
    }

    /// `text` as a table of its character codes, 0 past its end.
    pub(crate) fn characters(&mut self, text: Node) -> Node {
        if *self.ty(text) != Type::Text {
            return text;
        }
        self.tabulated(
            Reducer::Table,
            donder_runtime_types::TEXT_LENGTH as i32,
            |checker, index| {
                let graph = &mut checker.graph;
                let length = graph.unary(Unary::Len, text);
                let within = graph.binary(Binary::Less, index, length);
                let code = graph.binary(Binary::Index, text, index);
                let zero = graph.int(0);
                graph.select(within, code, zero)
            },
        )
    }

    fn name(&mut self, name: &Identifier, span: TextSpan) -> Checked<Operand> {
        if let Some((_, value, symbol)) = self.scopes.iter().rev().find(|(bound, ..)| bound == name)
        {
            let (value, symbol) = (value.clone(), *symbol);
            self.refer_symbol(span, symbol);
            return value.map(Operand::Value);
        }
        let in_function = !self.frames.is_empty();
        if let Some(index) = self
            .params
            .iter()
            .position(|param| &param.value.name == name)
            && !in_function
        {
            self.refer_symbol(span, self.params[index].symbol);
            let node = self.graph.add(Op::Param(index as u32));
            return Some(Operand::Value(Val::One(node)));
        }
        if let Some(input) = self.inputs.iter().position(|input| &input.value == name)
            && !in_function
        {
            self.refer_symbol(span, self.inputs[input].symbol);
            // A signal used as a color reads the current pixel.
            let node = self.graph.add(Op::Read {
                input: input as u32,
                pixel: SignalPixel::Current,
            });
            return Some(Operand::Value(Val::One(node)));
        }
        if let Some(value) = context_value(name.as_str()) {
            self.refer(span, ScriptTarget::Context(value));
            let node = self.read(value.read);
            return Some(Operand::Value(Val::One(node)));
        }
        if is_context_scope(name.as_str()) {
            let example = builtins::CONTEXT
                .iter()
                .find(|value| {
                    value
                        .field()
                        .is_some_and(|(scope, _)| scope == name.as_str())
                })
                .map_or("", |value| value.name);
            self.error(
                span,
                format!("use a field of `{}`, like `{example}`", name.as_str()),
            );
            return None;
        }
        Some(Operand::Option(name.clone(), span))
    }

    /// The node a context value reads.
    fn read(&mut self, read: Read) -> Node {
        match read {
            Read::Context(context) => self.graph.add(Op::Context(context)),
            Read::Constant(value) => self.graph.float(value),
            Read::Expand(expand) => expand(self),
        }
    }

    fn field(&mut self, target: &Expr, field: &Name) -> Checked<Node> {
        let scopes = || {
            let mut scopes = Vec::new();
            for (scope, _) in builtins::CONTEXT.iter().filter_map(|value| value.field()) {
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            let scopes = scopes
                .iter()
                .map(|scope| format!("`{scope}`"))
                .collect::<Vec<_>>();
            format!("only {} have fields", scopes.join(" and "))
        };
        let ExprKind::Name(scope) = &target.kind else {
            self.error(field.span, scopes());
            return None;
        };
        let Some(value) = context_field(scope.as_str(), field.name.as_str()) else {
            let message = if is_context_scope(scope.as_str()) {
                format!(
                    "`{}` has no field `{}`",
                    scope.as_str(),
                    field.name.as_str()
                )
            } else {
                scopes()
            };
            self.error(field.span, message);
            return None;
        };
        self.refer(target.span, ScriptTarget::Context(value));
        self.refer(field.span, ScriptTarget::Context(value));
        Some(self.read(value.read))
    }

    /// The operator input `name` reads. Not inside a function, where inputs
    /// are out of scope.
    fn signal(&mut self, name: &Name) -> Option<u32> {
        if !self.frames.is_empty() || self.scopes.iter().any(|(known, ..)| known == &name.name) {
            return None;
        }
        let index = self
            .inputs
            .iter()
            .position(|input| input.value == name.name)?;
        self.refer_symbol(name.span, self.inputs[index].symbol);
        Some(index as u32)
    }

    /// An array literal of one item type; ints widen when any item is a float.
    fn array(&mut self, items: &[Expr], span: TextSpan) -> Checked<Node> {
        let operands = items
            .iter()
            .map(|item| self.operand(item))
            .collect::<Vec<_>>();
        let operands = operands.into_iter().collect::<Option<Vec<_>>>()?;
        if operands
            .iter()
            .any(|operand| matches!(operand, Operand::Option(..)))
        {
            return self.option_array(operands, span);
        }
        let nodes = operands
            .into_iter()
            .zip(items)
            .map(|(operand, item)| match operand {
                Operand::Value(value) => self.one(value, item.span),
                Operand::Option(..) => unreachable!("arrays of options are checked apart"),
            })
            .collect::<Vec<_>>();
        let mut nodes = nodes.into_iter().collect::<Option<Vec<_>>>()?;
        let float = nodes.iter().any(|&node| *self.ty(node) == Type::Float);
        let ty = if float {
            Type::Float
        } else {
            self.ty(nodes[0]).clone()
        };
        if !matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Color) {
            self.error(span, "array literals hold numbers, bools or colors");
            return None;
        }
        for (node, item) in nodes.iter_mut().zip(items) {
            *node = self.require(*node, &ty, item.span)?;
        }
        Some(self.graph.add(Op::Items(nodes.into())))
    }

    /// An array literal of bare options, of the one named enum that has
    /// every one of them.
    fn option_array(&mut self, operands: Vec<Operand>, span: TextSpan) -> Checked<Node> {
        let mixed = operands
            .iter()
            .any(|operand| matches!(operand, Operand::Value(_)));
        let names = operands
            .into_iter()
            .filter_map(|operand| match operand {
                Operand::Option(name, span) => Some((name, span)),
                Operand::Value(_) => None,
            })
            .collect::<Vec<_>>();
        let enums = self.enums.clone();
        let holding = enums
            .iter()
            .filter(|declared| {
                names.iter().all(|(name, _)| {
                    declared
                        .declaration
                        .options
                        .iter()
                        .any(|option| &option.name.name == name)
                })
            })
            .collect::<Vec<_>>();
        let declared = match holding[..] {
            [declared] if !mixed => declared,
            [_, _, ..] if !mixed => {
                self.error(span, "several named enums have every one of these options");
                return None;
            }
            // Names that are not options, or options among values.
            _ => {
                for (name, span) in names {
                    self.error(span, format!("unknown name `{}`", name.as_str()));
                }
                return None;
            }
        };
        let ty = enum_type(&declared.declaration.options).ok()?;
        let mut nodes = Vec::new();
        for (name, span) in names {
            let option = declared
                .declaration
                .options
                .iter()
                .position(|option| option.name.name == name)
                .unwrap_or_else(|| unreachable!("the enum has every option"));
            self.refer_symbol(span, declared.options[option]);
            nodes.push(self.graph.typed_constant(Value::Enum(name), ty.clone()));
        }
        Some(self.graph.add(Op::Items(nodes.into())))
    }

    fn index(&mut self, target: &Expr, index: &Expr) -> Checked<Val> {
        // An operator input at another pixel of this fixture, at this frame.
        if let ExprKind::Name(name) = &target.kind
            && let Some(input) = self.signal(&Name {
                name: name.clone(),
                span: target.span,
            })
        {
            let pixel = SignalPixel::Local(self.int(index)?);
            return Some(Val::One(self.graph.add(Op::Read { input, pixel })));
        }
        // A tuple of tables is indexed item by item.
        let collection = self.item(target)?;
        if let Val::Tuple(_) = collection {
            let position = self.value(index)?;
            let leaves = collection.leaves();
            let mut entries = Vec::new();
            for leaf in leaves {
                entries.push(self.index_node(leaf, position, target.span, index.span)?);
            }
            return Some(collection.rebuilt(&mut entries.into_iter()));
        }
        let collection = self.one(collection, target.span)?;
        let position = self.value(index)?;
        self.index_node(collection, position, target.span, index.span)
            .map(Val::One)
    }

    /// `collection[position]`.
    fn index_node(
        &mut self,
        collection: Node,
        position: Node,
        target: TextSpan,
        index: TextSpan,
    ) -> Checked<Node> {
        match self.ty(collection).clone() {
            Type::Array(_) | Type::Text => {
                // A float index floors; clamping makes truncation agree below zero.
                let position = match self.ty(position) {
                    Type::Float => self.graph.unary(Unary::FloatToInt, position),
                    _ => self.require(position, &Type::Int, index)?,
                };
                Some(self.graph.binary(Binary::Index, collection, position))
            }
            Type::Curve => {
                let position = self.require(position, &Type::Float, index)?;
                Some(self.graph.binary(Binary::CurveSample, collection, position))
            }
            Type::Gradient => {
                let position = self.require(position, &Type::Float, index)?;
                Some(
                    self.graph
                        .binary(Binary::GradientSample, collection, position),
                )
            }
            ty => {
                let message = format!(
                    "only arrays, texts, curves, gradients and operator inputs can be indexed, not {}",
                    describe(&ty)
                );
                self.error(target, message);
                None
            }
        }
    }

    fn binary(&mut self, op: BinaryOp, left: &Expr, right: &Expr, span: TextSpan) -> Checked<Val> {
        if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
            return self
                .equality(op == BinaryOp::Equal, left, right, span)
                .map(Val::One);
        }
        let a = self.item(left);
        let b = self.item(right);
        let (a, b) = (a?, b?);
        let arithmetic = matches!(
            op,
            BinaryOp::Add
                | BinaryOp::Subtract
                | BinaryOp::Multiply
                | BinaryOp::Power
                | BinaryOp::Divide
                | BinaryOp::FloorDivide
                | BinaryOp::Remainder
        );
        if !arithmetic && (matches!(a, Val::Tuple(_)) || matches!(b, Val::Tuple(_))) {
            let message = format!("`{}` does not apply to tuples", operator_text(op));
            self.error(span, message);
            return None;
        }
        // Tuples combine item by item.
        let spans = [left.span, right.span];
        self.zip_with(&[a, b], span, &mut |checker, nodes| {
            checker.binary_nodes(op, nodes[0], nodes[1], spans, span)
        })
    }

    fn binary_nodes(
        &mut self,
        op: BinaryOp,
        a: Node,
        b: Node,
        spans: [TextSpan; 2],
        span: TextSpan,
    ) -> Checked<Node> {
        if op == BinaryOp::Power {
            let pow = builtin("pow").unwrap_or_else(|| unreachable!("`pow` is a builtin"));
            self.call_span = span;
            return self.apply(pow, &[a, b], &spans);
        }
        let (left_ty, right_ty) = (self.ty(a).clone(), self.ty(b).clone());
        let numeric = |ty: &Type| matches!(ty, Type::Int | Type::Float);
        let ints = left_ty == Type::Int && right_ty == Type::Int;
        let graph = &mut self.graph;
        let floats = |graph: &mut Graph| {
            let a = if left_ty == Type::Int {
                graph.unary(Unary::IntToFloat, a)
            } else {
                a
            };
            let b = if right_ty == Type::Int {
                graph.unary(Unary::IntToFloat, b)
            } else {
                b
            };
            (a, b)
        };
        let node = match op {
            BinaryOp::And | BinaryOp::Or if left_ty == Type::Bool && right_ty == Type::Bool => {
                if op == BinaryOp::And {
                    graph.and(a, b)
                } else {
                    graph.or(a, b)
                }
            }
            BinaryOp::Add | BinaryOp::Subtract | BinaryOp::Multiply
                if left_ty == Type::Color && right_ty == Type::Color =>
            {
                let op = match op {
                    BinaryOp::Add => Binary::Add,
                    BinaryOp::Subtract => Binary::Subtract,
                    _ => Binary::Multiply,
                };
                graph.binary(op, a, b)
            }
            // A color scaled by a number, the color first.
            BinaryOp::Multiply | BinaryOp::Divide
                if left_ty == Type::Color && numeric(&right_ty) =>
            {
                let (_, scale) = floats(graph);
                let op = if op == BinaryOp::Multiply {
                    Binary::Multiply
                } else {
                    Binary::Divide
                };
                graph.binary(op, a, scale)
            }
            BinaryOp::Multiply if numeric(&left_ty) && right_ty == Type::Color => {
                let (scale, _) = floats(graph);
                graph.binary(Binary::Multiply, b, scale)
            }
            BinaryOp::FloorDivide if !ints && numeric(&left_ty) && numeric(&right_ty) => {
                let (a, b) = floats(graph);
                let quotient = graph.binary(Binary::Divide, a, b);
                graph.unary(Unary::Floor, quotient)
            }
            // Ints keep their type, so `//` of ints is the floored quotient;
            // `/` divides floats.
            BinaryOp::Add
            | BinaryOp::Subtract
            | BinaryOp::Multiply
            | BinaryOp::Divide
            | BinaryOp::FloorDivide
            | BinaryOp::Remainder
            | BinaryOp::Less
            | BinaryOp::LessEqual
            | BinaryOp::Greater
            | BinaryOp::GreaterEqual
                if numeric(&left_ty) && numeric(&right_ty) =>
            {
                let (a, b) = if ints && op != BinaryOp::Divide {
                    (a, b)
                } else {
                    floats(graph)
                };
                let op = match op {
                    BinaryOp::Add => Binary::Add,
                    BinaryOp::Subtract => Binary::Subtract,
                    BinaryOp::Multiply => Binary::Multiply,
                    BinaryOp::Divide | BinaryOp::FloorDivide => Binary::Divide,
                    BinaryOp::Remainder => Binary::Remainder,
                    BinaryOp::Less => Binary::Less,
                    BinaryOp::LessEqual => Binary::LessEqual,
                    BinaryOp::Greater => Binary::Greater,
                    _ => Binary::GreaterEqual,
                };
                graph.binary(op, a, b)
            }
            _ => {
                let message = format!(
                    "`{}` does not apply to {} and {}",
                    operator_text(op),
                    describe(&left_ty),
                    describe(&right_ty)
                );
                self.error(span, message);
                return None;
            }
        };
        Some(node)
    }

    fn equality(
        &mut self,
        equal: bool,
        left: &Expr,
        right: &Expr,
        span: TextSpan,
    ) -> Checked<Node> {
        let a = self.operand(left);
        let b = self.operand(right);
        let (a, b) = (a?, b?);
        let (a, b) = match (a, b) {
            (Operand::Value(Val::One(a)), Operand::Value(Val::One(b))) => (a, b),
            // Tuples are equal when every item is.
            (Operand::Value(a), Operand::Value(b)) => {
                let pairs = self.zip_with(&[a, b], span, &mut |checker, nodes| {
                    checker.equal_nodes(equal, nodes[0], nodes[1], span)
                })?;
                let mut leaves = pairs.leaves().into_iter();
                let first = leaves
                    .next()
                    .unwrap_or_else(|| unreachable!("a tuple has items"));
                return Some(leaves.fold(first, |all, leaf| {
                    if equal {
                        self.graph.and(all, leaf)
                    } else {
                        self.graph.or(all, leaf)
                    }
                }));
            }
            (Operand::Value(Val::One(node)), Operand::Option(name, option_span))
            | (Operand::Option(name, option_span), Operand::Value(Val::One(node))) => {
                let option = self.option(node, name, option_span)?;
                (node, option)
            }
            (Operand::Value(_), Operand::Option(name, span))
            | (Operand::Option(name, span), Operand::Value(_)) => {
                self.error(span, format!("unknown name `{}`", name.as_str()));
                return None;
            }
            (Operand::Option(name, span), Operand::Option(..)) => {
                self.error(span, format!("unknown name `{}`", name.as_str()));
                return None;
            }
        };
        self.equal_nodes(equal, a, b, span)
    }

    fn equal_nodes(&mut self, equal: bool, a: Node, b: Node, span: TextSpan) -> Checked<Node> {
        let op = if equal {
            Binary::Equal
        } else {
            Binary::NotEqual
        };
        let (left_ty, right_ty) = (self.ty(a).clone(), self.ty(b).clone());
        let (a, b) = match (&left_ty, &right_ty) {
            (Type::Int, Type::Float) | (Type::Float, Type::Int) => self.unify(a, b, span)?,
            (Type::Int | Type::Float | Type::Bool | Type::Color, _) if left_ty == right_ty => {
                (a, b)
            }
            (Type::Enum(_), Type::Enum(_)) => (a, b),
            _ => {
                let message = format!(
                    "{} and {} cannot be compared",
                    describe(&left_ty),
                    describe(&right_ty)
                );
                self.error(span, message);
                return None;
            }
        };
        Some(self.graph.binary(op, a, b))
    }

    /// `match`: each arm's value where the matched value is its option. An
    /// arm binds its option's fields only when the match names an enum
    /// parameter itself, whose fields are parameters too.
    fn match_arms(&mut self, matched: &Match, span: TextSpan, mode: Mode) -> Checked<Outcome> {
        let param = match &matched.value.kind {
            ExprKind::Name(name)
                if self.frames.is_empty()
                    && !self.scopes.iter().any(|(bound, ..)| bound == name) =>
            {
                self.params
                    .iter()
                    .position(|param| &param.value.name == name)
            }
            _ => None,
        };
        let value = self.value(&matched.value)?;
        let Type::Enum(options) = self.ty(value).clone() else {
            let message = format!("`match` needs an enum, found {}", describe(self.ty(value)));
            self.error(matched.value.span, message);
            return None;
        };
        let mut arms = vec![None; options.len()];
        let mut wildcard = None;
        let mut failed = false;
        for arm in &matched.arms {
            let Some(option) = &arm.option else {
                if wildcard.is_some() {
                    self.error(arm.pattern, "a match has one `_` arm");
                    failed = true;
                }
                wildcard = Some(arm);
                continue;
            };
            let name = option.name.as_str();
            match options
                .iter()
                .position(|candidate| candidate == &option.name)
            {
                None => {
                    self.error(
                        option.span,
                        format!("`{name}` is not an option of this enum"),
                    );
                    failed = true;
                }
                Some(index) if arms[index].is_some() => {
                    self.error(option.span, format!("`{name}` has two arms"));
                    failed = true;
                }
                Some(index) => {
                    let symbol = self
                        .options
                        .iter()
                        .find(|(candidate, _)| candidate == &option.name)
                        .map(|(_, symbol)| *symbol);
                    self.refer_symbol(option.span, symbol);
                    arms[index] = Some(arm);
                }
            }
        }
        let missing = options
            .iter()
            .zip(&arms)
            .filter(|(_, arm)| arm.is_none())
            .map(|(option, _)| format!("`{}`", option.as_str()))
            .collect::<Vec<_>>();
        match wildcard {
            None if !missing.is_empty() => {
                self.error(
                    span,
                    format!("the match has no arm for {}", missing.join(", ")),
                );
                failed = true;
            }
            Some(arm) if missing.is_empty() => {
                self.error(
                    arm.pattern,
                    "every option has an arm, so `_` matches nothing",
                );
                failed = true;
            }
            _ => {}
        }
        if failed {
            return None;
        }
        // The explicit arms in option order, then `_`.
        let mut chosen: Vec<(Option<usize>, &Arm)> = arms
            .into_iter()
            .enumerate()
            .filter_map(|(index, arm)| Some((Some(index), arm?)))
            .collect();
        chosen.extend(wildcard.map(|arm| (None, arm)));
        let mut outcomes = Vec::new();
        for &(index, arm) in &chosen {
            let depth = self.scopes.len();
            let bound = arm
                .fields
                .iter()
                .map(|field| {
                    let index = index.unwrap_or_else(|| unreachable!("`_` binds no fields"));
                    self.bind_field(param, &options[index], index, field)
                })
                .collect::<Vec<_>>();
            let outcome = if bound.iter().all(|bound| *bound) {
                self.tail(&arm.result, mode)
            } else {
                None
            };
            self.scopes.truncate(depth);
            outcomes.push(outcome);
        }
        let outcomes = outcomes.into_iter().collect::<Option<Vec<_>>>()?;
        // Each option's arm: its own, or `_`, the last.
        let taken = (0..options.len())
            .map(|option| {
                chosen
                    .iter()
                    .position(|(index, _)| *index == Some(option))
                    .unwrap_or(chosen.len() - 1)
            })
            .collect::<Vec<_>>();
        self.switch(value, outcomes, &taken, span)
    }

    /// A choice among `outcomes` by the enum `value`: option `k` takes
    /// outcome `taken[k]`. An arm that skips its block takes any other's
    /// value, which only its validity reads.
    fn switch(
        &mut self,
        value: Node,
        outcomes: Vec<Outcome>,
        taken: &[usize],
        span: TextSpan,
    ) -> Checked<Outcome> {
        let valid = taken.iter().map(|&arm| outcomes[arm].valid).collect();
        let valid = self.graph.switch(value, valid);
        let Some(any) = outcomes.iter().find_map(|outcome| outcome.value.clone()) else {
            return Some(Outcome { valid, value: None });
        };
        let mut values = outcomes
            .into_iter()
            .map(|outcome| outcome.value.unwrap_or_else(|| any.clone()))
            .collect::<Vec<_>>();
        // Every arm widens to the widest, so a second pass meets it.
        for _ in 0..2 {
            for arm in 1..values.len() {
                let (first, other) =
                    self.unify_val(values[0].clone(), values[arm].clone(), span)?;
                values[0] = first;
                values[arm] = other;
            }
        }
        let arms = taken.iter().map(|&arm| &values[arm]).collect::<Vec<_>>();
        let value = self.switch_val(value, &arms);
        Some(Outcome {
            valid,
            value: Some(value),
        })
    }

    /// Bring field `field` of option `option` (the `index`th) of the matched
    /// parameter, if the match names one, into scope.
    fn bind_field(
        &mut self,
        param: Option<usize>,
        option: &Identifier,
        index: usize,
        field: &Name,
    ) -> bool {
        let Some(param) = param else {
            self.error(
                field.span,
                "only a match on an enum parameter itself binds its fields",
            );
            return false;
        };
        let declared = &self.params[param].value;
        let Some(declaration) = declared.option_fields[index]
            .iter()
            .find(|declaration| declaration.name == field.name)
        else {
            let message = format!(
                "`{}` has no field `{}`",
                option.as_str(),
                field.name.as_str()
            );
            self.error(field.span, message);
            return false;
        };
        let slot = program_params(self.params.iter().map(|param| &param.value))
            .position(|candidate| std::ptr::eq(candidate, declaration))
            .unwrap_or_else(|| unreachable!("every field is a program parameter"));
        let name = FieldName {
            param: declared.name.clone(),
            option: option.clone(),
            field: field.name.clone(),
        };
        let symbol = self
            .fields
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, symbol)| *symbol);
        self.refer_symbol(field.span, symbol);
        let node = self.graph.add(Op::Param(slot as u32));
        self.scopes
            .push((field.name.clone(), Some(Val::One(node)), symbol));
        true
    }

    /// An enum option named in a comparison with a value of that enum.
    fn option(&mut self, node: Node, name: Identifier, span: TextSpan) -> Checked<Node> {
        match self.ty(node).clone() {
            Type::Enum(options) if options.contains(&name) => {
                let symbol = self
                    .options
                    .iter()
                    .find(|(option, _)| option == &name)
                    .map(|(_, symbol)| *symbol);
                self.refer_symbol(span, symbol);
                Some(
                    self.graph
                        .typed_constant(Value::Enum(name), Type::Enum(options)),
                )
            }
            Type::Enum(_) => {
                self.error(
                    span,
                    format!("`{}` is not an option of this enum", name.as_str()),
                );
                None
            }
            _ => {
                self.error(span, format!("unknown name `{}`", name.as_str()));
                None
            }
        }
    }

    /// A reduction, or, of a body producing a tuple, the reduction of one of
    /// its items. Each item reduces in its own loop over the body checked
    /// again; `max` and `min` compare the first item and take the others
    /// from the first index where it is reached.
    fn reduction(
        &mut self,
        reduction: &Reduction,
        span: TextSpan,
        projection: Projection,
    ) -> Checked<Val> {
        let Reduction {
            reducer,
            index,
            start,
            end,
            inclusive,
            body,
            otherwise,
            around,
        } = reduction;
        let (reducer, otherwise, around) = (*reducer, otherwise.as_ref(), around.as_ref());
        let reducer_name = reducer.name();
        self.refer(
            TextSpan {
                start: span.start,
                end: span.start + reducer_name.len(),
            },
            ScriptTarget::Reducer(reducer),
        );
        let start = self.bound_value(start);
        let end = self.bound_value(end);
        let (start, end) = (start?, end?);
        let end = if *inclusive {
            let one = self.graph.int(1);
            self.graph.binary(Binary::Add, end, one)
        } else {
            end
        };
        self.bound(start, end, span)?;
        if reducer.tabulates() && around.is_some() {
            self.error(
                span,
                format!("a `{reducer_name}` cannot read `around` an input"),
            );
            return None;
        }
        let Ok((id, index_node)) = self.graph.begin_loop(start, end, false) else {
            self.error(
                span,
                format!("a definition has at most {} reductions", LoopSet::LIMIT),
            );
            return None;
        };
        self.diagnostics
            .extend(name_diagnostic(NameKind::Value, index));
        let depth = self.scopes.len();
        let neighbor = match around {
            Some(around) => Some(self.neighbor(around, index_node)?),
            None => None,
        };
        if let (Some(sample), Some(name)) = (neighbor, around.and_then(|a| a.neighbor.as_ref())) {
            self.diagnostics
                .extend(name_diagnostic(NameKind::Value, name));
            self.bind(name, SymbolKind::Let, Val::One(sample));
        }
        self.bind(index, SymbolKind::Index, Val::One(index_node));
        let result_span = body.result.span;
        let outcome = self.tail_block(body, Mode::Tail);
        self.scopes.truncate(depth);
        let outcome = outcome?;
        let whole = outcome.value.clone()?;
        let leaves = whole.leaves();
        if let Val::Tuple(_) = whole {
            let one = match reducer {
                _ if around.is_some() => Some("a reduction `around` an input"),
                Reducer::Any | Reducer::All => Some("`any` and `all`"),
                _ => None,
            };
            if let Some(one) = one {
                self.error(result_span, format!("{one} produce one value, not a tuple"));
                return None;
            }
        }
        let (value, key) = match projection {
            Projection::Whole => (leaves[0], None),
            Projection::Leaf(position) => (leaves[position], None),
            Projection::Arg { leaf, best } => (leaves[leaf], Some((leaves[0], best))),
        };
        let ty = self.ty(value).clone();
        let mut valid = outcome.valid;
        // Skipping an edge restricts the domain even when the body ignores the sample.
        if let Some(around) = around
            && around.edges == Edges::Skip
        {
            let present = self.graph.present(index_node);
            valid = self.graph.and(present, valid);
        }
        // An item other than the compared one comes from the first index
        // where the comparison reaches its best.
        if let Some((compared, best)) = key {
            let reached = self.graph.binary(Binary::Equal, compared, best);
            valid = self.graph.and(valid, reached);
        }
        let outcome = Outcome { valid, ..outcome };
        let filter = (self.graph.constant_value(outcome.valid) != Some(&Value::Bool(true)))
            .then_some(outcome.valid);
        let reducer = match (reducer, key) {
            (Reducer::Max | Reducer::Min, Some(_)) => Reducer::First,
            _ => reducer,
        };
        let (reducer, body, filter, default) = match reducer {
            Reducer::First if key.is_some() => {
                let default = self.graph.typed_constant(ty.default_value(), ty.clone());
                (reducer, value, filter, Some(default))
            }
            Reducer::Max | Reducer::Min | Reducer::Sum => {
                let colors = reducer != Reducer::Min && ty == Type::Color;
                if !(matches!(ty, Type::Int | Type::Float) || colors) {
                    let message = format!("`{reducer_name}` cannot combine {}", describe(&ty));
                    self.error(body.result.span, message);
                    return None;
                }
                (reducer, value, filter, None)
            }
            Reducer::Any | Reducer::All => {
                let value = self.require(value, &Type::Bool, body.result.span)?;
                let body = if reducer == Reducer::Any {
                    self.graph.and(outcome.valid, value)
                } else {
                    let skipped = self.graph.unary(Unary::Not, outcome.valid);
                    self.graph.or(skipped, value)
                };
                (reducer, body, None, None)
            }
            Reducer::Table | Reducer::RunningSum => {
                let table = self.table(reducer, id, value, filter, body.result.span)?;
                return self.reduce_items(reduction, span, projection, &whole, table);
            }
            Reducer::First | Reducer::Last => {
                if matches!(ty, Type::Array(_)) {
                    self.error(
                        body.result.span,
                        format!("`{reducer_name}` cannot produce an array"),
                    );
                    return None;
                }
                let default = match otherwise {
                    Some(block) => {
                        let value = self.tail_block(block, Mode::Value)?.value?;
                        let leaves = value.leaves();
                        let position = match projection {
                            Projection::Whole => 0,
                            Projection::Leaf(position) | Projection::Arg { leaf: position, .. } => {
                                position
                            }
                        };
                        if leaves.len() != whole.leaves().len() {
                            let message = format!(
                                "the body produces {} and the `else` value {}",
                                self.shape(&whole).describe(),
                                self.shape(&value).describe()
                            );
                            self.error(block.result.span, message);
                            return None;
                        }
                        self.require(leaves[position], &ty, block.result.span)?
                    }
                    None if ty == Type::Color => self.graph.color(Color::BLACK),
                    None => {
                        let message = format!(
                            "`{reducer_name}` of {} needs an `else` value",
                            describe(&ty)
                        );
                        self.error(span, message);
                        return None;
                    }
                };
                (reducer, value, filter, Some(default))
            }
        };
        let reduced = self.graph.finish_loop(id, reducer, body, filter, default);
        self.reduce_items(reduction, span, projection, &whole, reduced)
    }

    /// The reduction's value: `first`, the reduction of the first item, and,
    /// when the body produces a tuple, the others reduced again.
    fn reduce_items(
        &mut self,
        reduction: &Reduction,
        span: TextSpan,
        projection: Projection,
        whole: &Val,
        first: Node,
    ) -> Checked<Val> {
        let (Projection::Whole, Val::Tuple(_)) = (projection, whole) else {
            return Some(Val::One(first));
        };
        let count = whole.leaves().len();
        let recording = std::mem::replace(&mut self.recording, false);
        let mut items = vec![first];
        for leaf in 1..count {
            let projection = match reduction.reducer {
                Reducer::Max | Reducer::Min => Projection::Arg { leaf, best: first },
                _ => Projection::Leaf(leaf),
            };
            match self.reduction(reduction, span, projection) {
                Some(Val::One(item)) => items.push(item),
                _ => {
                    self.recording = recording;
                    return None;
                }
            }
        }
        self.recording = recording;
        Some(whole.rebuilt(&mut items.into_iter()))
    }

    /// A table of `value` at each index of loop `id`, computed once per
    /// frame.
    fn table(
        &mut self,
        reducer: Reducer,
        id: LoopId,
        value: Node,
        filter: Option<Node>,
        result_span: TextSpan,
    ) -> Checked<Node> {
        let name = reducer.name();
        if filter.is_some() {
            let message =
                format!("a `{name}` has an entry at every index, so its body cannot skip one");
            self.error(result_span, message);
            return None;
        }
        let ty = self.ty(value).clone();
        let holds = match reducer {
            Reducer::Table => matches!(ty, Type::Int | Type::Float | Type::Bool | Type::Color),
            _ => matches!(ty, Type::Int | Type::Float | Type::Color),
        };
        if !holds {
            let message = format!("a `{name}` cannot hold {}", describe(&ty));
            self.error(result_span, message);
            return None;
        }
        let table = self.graph.finish_loop(id, reducer, value, None, None);
        let per_frame = self.graph.loops_of(table).is_empty()
            && !self
                .graph
                .domain(table)
                .intersects(Domain::PIXEL.union(Domain::SIGNAL))
            && !reduces(&self.graph, value);
        if !per_frame {
            let message = format!(
                "a `{name}` is computed once per frame: its body may read parameters, time, the target, its index and other tables, not the pixel, an input, another reduction or an enclosing index"
            );
            self.error(result_span, message);
            return None;
        }
        Some(table)
    }

    /// A scan: the trail so far times `decay`, which is fixed for the frame,
    /// plus the light the body adds: the input's sample scaled by numbers that
    /// read only it and values fixed for the frame.
    fn scan(&mut self, scan: &Scan) -> Checked<Node> {
        let Scan {
            direction,
            input,
            decay,
            light,
        } = scan;
        let Some(index) = self.signal(input) else {
            let message = format!(
                "`scan` reads an operator input; `{}` is not one",
                input.name.as_str()
            );
            self.error(input.span, message);
            return None;
        };
        let decay_span = decay.span;
        let decay = self.float(decay)?;
        let fixed = self.graph.loops_of(decay).is_empty()
            && !self
                .graph
                .domain(decay)
                .intersects(Domain::PIXEL.union(Domain::SIGNAL).union(Domain::TARGET));
        if !fixed {
            self.error(
                decay_span,
                "a scan's decay is fixed for the frame: it may depend on parameters and time, not on the pixel, a signal or a reduction",
            );
            return None;
        }
        let sample = self.graph.add(Op::Neighbor);
        let contribution = match light {
            None => sample,
            Some((name, body)) => {
                let depth = self.scopes.len();
                self.diagnostics
                    .extend(name_diagnostic(NameKind::Value, name));
                self.bind(name, SymbolKind::Let, Val::One(sample));
                let value = self.tail_block(body, Mode::Value);
                self.scopes.truncate(depth);
                let value = self.one(value?.value?, body.result.span)?;
                self.require(value, &Type::Color, body.result.span)?
            }
        };
        if !scan_term(&self.graph, contribution) {
            self.error(input.span,"a scan adds its sample scaled by numbers that depend on it, parameters and time alone");
            return None;
        }
        Some(self.graph.add(Op::Scan {
            direction: *direction,
            input: index,
            decay,
            contribution,
        }))
    }

    /// The input `around` names, read `offset` pixels along the fixture.
    fn neighbor(&mut self, around: &Around, offset: Node) -> Checked<Node> {
        let name = &around.input;
        let Some(input) = self.signal(name) else {
            let message = format!(
                "`around` reads an operator input; `{}` is not one",
                name.name.as_str()
            );
            self.error(name.span, message);
            return None;
        };
        Some(self.graph.add(Op::Read {
            input,
            pixel: SignalPixel::Shifted(offset, around.edges),
        }))
    }

    /// A reduction bound, which counts whole iterations; a float rounds down.
    fn bound_value(&mut self, expr: &Expr) -> Checked<Node> {
        self.int(expr)
    }

    /// Prove that `start..end` stays within the iteration limit, or defer the proof
    /// to binding when it depends on parameter lengths.
    fn bound(&mut self, start: Node, end: Node, span: TextSpan) -> Checked<()> {
        if self.standalone {
            return Some(());
        }
        let range = self
            .graph
            .interval(start)
            .iterations_to(self.graph.interval(end));
        if range.max <= MAX_ITERATIONS as f64 {
            return Some(());
        }
        if depends_on_length(&self.graph, start) || depends_on_length(&self.graph, end) {
            self.length_bounds.push((start, end));
            return Some(());
        }
        self.error(
            span,
            format!(
                "cannot prove this reduction runs at most {MAX_ITERATIONS} times; bound it with literals, parameter ranges or `len()`"
            ),
        );
        None
    }

    fn call(&mut self, name: &Name, args: &[Expr], span: TextSpan) -> Checked<Val> {
        let Some(builtin) = builtin(name.name.as_str()) else {
            return match self
                .functions
                .iter()
                .position(|function| function.name.name == name.name)
            {
                Some(index) => {
                    self.refer_symbol(name.span, self.function_symbols[index]);
                    self.inline(index, args, span)
                }
                None => {
                    let message = format!("unknown function `{}`", name.name.as_str());
                    self.error(name.span, message);
                    None
                }
            };
        };
        self.refer(name.span, ScriptTarget::Builtin(builtin));
        self.call_span = span;
        if let [signature] = builtin.signatures
            && let Lowering::Integral = signature.lowering
        {
            if args.len() != 1 {
                self.arity_error(builtin, args.len());
                return None;
            }
            return self.integral(&args[0]).map(Val::One);
        }
        let values = args.iter().map(|arg| self.item(arg)).collect::<Vec<_>>();
        let values = values.into_iter().collect::<Option<Vec<_>>>()?;
        let spans = args.iter().map(|arg| arg.span).collect::<Vec<_>>();
        if let [signature] = builtin.signatures
            && let Lowering::Points(points) = signature.lowering
        {
            if args.len() != signature.args.len() {
                self.arity_error(builtin, args.len());
                return None;
            }
            return points(self, &values, &spans);
        }
        // Given tuples, a builtin applies item by item.
        self.zip_with(&values, span, &mut |checker, nodes| {
            checker.call_nodes(builtin, nodes, &spans)
        })
    }

    /// A call of `builtin` with arguments that are no tuples.
    fn call_nodes(
        &mut self,
        builtin: &Builtin,
        nodes: &[Node],
        spans: &[TextSpan],
    ) -> Checked<Node> {
        let longest = builtin.longest();
        if !builtin.repeats || nodes.len() <= longest {
            return self.apply(builtin, nodes, spans);
        }
        // Repeated arguments fold left: `min(a, b, c)` is `min(min(a, b), c)`.
        let mut folded = self.apply(builtin, &nodes[..longest], &spans[..longest])?;
        let mut position = longest;
        while position < nodes.len() {
            let next = (position + longest - 1).min(nodes.len());
            let mut group = vec![folded];
            group.extend_from_slice(&nodes[position..next]);
            let mut group_spans = vec![spans[0].to(spans[position - 1])];
            group_spans.extend_from_slice(&spans[position..next]);
            folded = self.apply(builtin, &group, &group_spans)?;
            position = next;
        }
        Some(folded)
    }

    fn arity_error(&mut self, builtin: &Builtin, found: usize) {
        let message = format!(
            "`{}` takes {}, found {found}",
            builtin.name,
            builtin.arity_text()
        );
        self.error(self.call_span, message);
    }

    /// A call of `builtin` with checked arguments, through the signature they
    /// fit best: fewest floats rounded down to ints, then fewest ints widened.
    pub(crate) fn apply(
        &mut self,
        builtin: &Builtin,
        nodes: &[Node],
        spans: &[TextSpan],
    ) -> Checked<Node> {
        let mut candidates = builtin
            .signatures
            .iter()
            .filter(|signature| signature.args.len() == nodes.len())
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            self.arity_error(builtin, nodes.len());
            return None;
        }
        for (position, &node) in nodes.iter().enumerate() {
            let ty = self.ty(node).clone();
            let fitting = candidates
                .iter()
                .copied()
                .filter(|signature| signature.args[position].1.fit(&ty).is_some())
                .collect::<Vec<_>>();
            if fitting.is_empty() {
                let mut expected = Vec::new();
                for signature in &candidates {
                    let described = signature.args[position].1.describe();
                    if !expected.contains(&described) {
                        expected.push(described);
                    }
                }
                let expected = match expected.split_last() {
                    Some((last, [])) => last.clone(),
                    Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
                    None => unreachable!("a builtin has a signature"),
                };
                self.error(
                    spans[position],
                    format!("expected {expected}, found {}", describe(&ty)),
                );
                return None;
            }
            candidates = fitting;
        }
        let fits = |signature: &Signature, graph: &Graph| {
            nodes
                .iter()
                .zip(signature.args)
                .map(|(&node, (_, ty))| ty.fit(graph.ty(node)).unwrap_or(Fit::Floored))
                .collect::<Vec<_>>()
        };
        let signature = candidates
            .iter()
            .copied()
            .min_by_key(|signature| {
                let fits = fits(signature, &self.graph);
                let count = |fit| fits.iter().filter(|&&candidate| candidate == fit).count();
                (count(Fit::Floored), count(Fit::Widened))
            })
            .unwrap_or_else(|| unreachable!("a signature fits"));
        let fits = fits(signature, &self.graph);
        for ((&node, &span), fit) in nodes.iter().zip(spans).zip(&fits) {
            if *fit == Fit::Floored {
                self.require_present(node, span)?;
            }
        }
        let nodes = nodes
            .iter()
            .zip(fits)
            .map(|(&node, fit)| match fit {
                Fit::Exact => node,
                Fit::Widened => self.graph.unary(Unary::IntToFloat, node),
                Fit::Floored => self.floored(node),
            })
            .collect::<Vec<_>>();
        Some(match signature.lowering {
            Lowering::Unary(op) => self.graph.unary(op, nodes[0]),
            Lowering::Binary(op) => self.graph.binary(op, nodes[0], nodes[1]),
            Lowering::Ternary(op) => self.graph.ternary(op, nodes[0], nodes[1], nodes[2]),
            Lowering::Expand(expand) => expand(self, &nodes),
            Lowering::Integral => unreachable!("`integral` takes a parameter name"),
            Lowering::Points(_) => unreachable!("points are called with their values"),
            Lowering::Audio(kind) => return self.audio(kind, &nodes, spans),
        })
    }

    /// A float rounded down to an int.
    fn floored(&mut self, node: Node) -> Node {
        let floor = self.graph.unary(Unary::Floor, node);
        self.graph.unary(Unary::FloatToInt, floor)
    }

    /// A read of an analysis of the sequence's audio. Its settings are
    /// numbers or parameters, so each clip fixes them; in a function checked
    /// on its own they are unknown, and the call is checked where it is
    /// inlined.
    fn audio(&mut self, kind: AudioKind, nodes: &[Node], spans: &[TextSpan]) -> Checked<Node> {
        let mut settings = Vec::new();
        let positions: &[usize] = match kind {
            AudioKind::Level => &[1, 2, 3, 4],
            AudioKind::Band => &[1, 3, 4],
            AudioKind::Wave => &[],
        };
        for &position in positions {
            let mut node = nodes[position];
            if let Op::Unary(Unary::IntToFloat, inner) = *self.graph.op(node) {
                node = inner;
            }
            let setting = match self.graph.op(node) {
                Op::Param(index) => Setting::Param(*index as usize),
                _ if self.standalone => Setting::Number(0.0),
                _ => match crate::ir::evaluate(&self.graph, node, &[]) {
                    Some(Value::Float(n)) => Setting::Number(n),
                    Some(Value::Int(n)) => Setting::Number(n as f32),
                    _ => {
                        self.error(
                            spans[position],
                            "an audio analysis is fixed per clip, so this setting is a number or a parameter",
                        );
                        return None;
                    }
                },
            };
            settings.push(setting);
        }
        let zero = self.graph.int(0);
        let (spec, channel, time) = match kind {
            AudioKind::Level => (
                AudioSpec::Level {
                    low: settings[0],
                    high: settings[1],
                    attack: settings[2],
                    decay: settings[3],
                },
                zero,
                nodes[0],
            ),
            AudioKind::Band => (
                AudioSpec::Spectrum {
                    bands: settings[0],
                    attack: settings[1],
                    decay: settings[2],
                },
                nodes[0],
                nodes[2],
            ),
            AudioKind::Wave => (AudioSpec::Wave, zero, nodes[0]),
        };
        let samples = if self.standalone {
            self.graph
                .typed_constant(Type::Track.default_value(), Type::Track)
        } else {
            let index = match self.audio.iter().position(|(known, _)| *known == spec) {
                Some(index) => self.audio[index].1,
                None => {
                    let index = self.graph.add_param(Param {
                        ty: Type::Track,
                        domain: crate::ir::Domain::PARAM,
                        range: None,
                    });
                    self.audio.push((spec, index));
                    index
                }
            };
            self.graph.add(Op::Param(index))
        };
        Some(self.graph.ternary(Ternary::TrackAt, samples, channel, time))
    }

    /// `integral(parameter)`: the argument names a float parameter.
    fn integral(&mut self, arg: &Expr) -> Checked<Node> {
        let parameter = match &arg.kind {
            ExprKind::Name(name)
                if self.frames.is_empty()
                    && !self.scopes.iter().any(|(bound, ..)| bound == name) =>
            {
                self.params
                    .iter()
                    .position(|param| &param.value.name == name && param.value.ty == Type::Float)
            }
            _ => None,
        };
        let Some(index) = parameter else {
            self.error(arg.span, "`integral` needs the name of a float parameter");
            return None;
        };
        self.refer_symbol(arg.span, self.params[index].symbol);
        Some(self.graph.add(Op::ParamIntegral(index as u32)))
    }

    /// -1, 0 or 1 by sign; zeros and NaN pass through.
    pub(crate) fn float_sign(&mut self, value: Node) -> Node {
        let zero = self.graph.float(0.0);
        let positive = self.graph.binary(Binary::Greater, value, zero);
        let negative = self.graph.binary(Binary::Less, value, zero);
        let (one, minus_one) = (self.graph.float(1.0), self.graph.float(-1.0));
        let low = self.graph.select(negative, minus_one, value);
        self.graph.select(positive, one, low)
    }

    /// Inline a call of a user function: its arguments are checked in the
    /// caller, its body sees only them and the context values.
    fn inline(&mut self, index: usize, args: &[Expr], span: TextSpan) -> Checked<Val> {
        let functions = self.functions.clone();
        let function = &functions[index];
        let name = function.name.name.as_str();
        if self.frames.contains(&index) {
            self.error(
                span,
                format!("`{name}` calls itself; functions cannot recurse"),
            );
            return None;
        }
        if args.len() != function.args.len() {
            let arity = function.args.len();
            let message = format!(
                "`{name}` takes {arity} argument{}, found {}",
                if arity == 1 { "" } else { "s" },
                args.len()
            );
            self.error(span, message);
            return None;
        }
        let mut bound = Vec::new();
        for ((arg, ty), expr) in function.args.iter().zip(args) {
            let ty = resolve_shape(ty, &self.enums).ok()?;
            bound.push((arg.name.clone(), self.typed(expr, &ty)));
        }
        let bound = bound
            .into_iter()
            .map(|(name, value)| Some((name, Some(value?), None)))
            .collect::<Option<Vec<_>>>()?;
        let result = resolve_shape(&function.result, &self.enums).ok()?;
        let caller = core::mem::replace(&mut self.scopes, bound);
        self.frames.push(index);
        let value = self
            .tail_block(&function.body, Mode::Value)
            .and_then(|outcome| outcome.value);
        self.frames.pop();
        self.scopes = caller;
        self.require_val(value?, &result, function.body.result.span)
    }
}

/// The range a numeric parameter's declaration promises.
/// Whether `node` reads a reduction other than a table.
fn reduces(graph: &Graph, node: Node) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        if !seen.insert(node) {
            continue;
        }
        match graph.op(node) {
            Op::Reduce(id) if graph.loop_(*id).reducer.tabulates() => {}
            Op::Reduce(_) => return true,
            op => pending.extend(op.operands()),
        }
    }
    false
}

/// Why a string cannot be a text.
const TEXT_ERROR: &str = "a text holds at most 64 characters";

/// `text` as a text value: its character codes.
pub(crate) fn text_value(text: &str) -> Option<Value> {
    let codes: Vec<Value> = text
        .chars()
        .map(|character| Value::Int(character as i32))
        .collect();
    (codes.len() <= donder_runtime_types::TEXT_LENGTH)
        .then(|| Value::Array(std::sync::Arc::from(codes)))
}

fn param_range(param: &ParamDecl) -> Option<(f64, f64)> {
    match (&param.ty, param.range) {
        (Type::Int, Some(ParamRange::Int { min, max })) => Some((f64::from(min), f64::from(max))),
        (Type::Float, Some(ParamRange::Float { min, max })) => {
            Some((f64::from(min), f64::from(max)))
        }
        _ => None,
    }
}

/// Whether `node` reads the length of an array or marks parameter.
fn depends_on_length(graph: &Graph, node: Node) -> bool {
    let mut pending = vec![node];
    let mut seen = std::collections::HashSet::new();
    while let Some(node) = pending.pop() {
        if !seen.insert(node) {
            continue;
        }
        match graph.op(node) {
            Op::Unary(Unary::Len, operand) | Op::Binary(Binary::MarkLastIndex, operand, _)
                if matches!(graph.op(*operand), Op::Param(_)) =>
            {
                return true;
            }
            Op::LoopIndex(id) => {
                let data = graph.loop_(*id);
                pending.extend([data.start, data.end]);
            }
            op => pending.extend(op.operands()),
        }
    }
    false
}

/// Check one parameter declaration: its type, range and default.
fn check_param(
    param: &super::syntax::ast::Param,
    enums: &[DeclaredEnum],
) -> Result<ParamDecl, Diagnostic> {
    let ty = resolve_param_type(&param.ty, enums)?;
    let span = param.name.span;
    let name = param.name.name.as_str();
    let ranged = match &ty {
        Type::Int | Type::Float | Type::Curve => true,
        Type::Array(item) => **item == Type::Curve,
        _ => false,
    };
    let range = match (&param.range, ranged) {
        (None, true) => {
            return Err(Diagnostic::new(
                span,
                format!("`{name}` must declare its range, like `in 0.0..1.0`"),
            ));
        }
        (Some((min, _)), false) => {
            return Err(Diagnostic::new(
                min.span,
                "only int, float, curve and array<curve> parameters take a range",
            ));
        }
        (None, false) => None,
        (Some((min, max)), true) => {
            let range = match (&ty, &min.kind, &max.kind) {
                (Type::Int, min, max) => whole(min)
                    .zip(whole(max))
                    .map(|(min, max)| ParamRange::Int { min, max }),
                (Type::Float | Type::Curve | Type::Array(_), min, max) => number(min)
                    .zip(number(max))
                    .map(|(min, max)| ParamRange::Float { min, max }),
                _ => None,
            };
            match range {
                Some(range) if range.fits(&ty) => Some(range),
                _ => {
                    return Err(Diagnostic::new(
                        min.span.to(max.span),
                        "a range is two finite literals of the parameter's type, minimum first",
                    ));
                }
            }
        }
    };
    let default = match &param.default {
        None => None,
        Some(literal) => {
            let value = match (&ty, &literal.kind) {
                (Type::Int, kind) => whole(kind).map(Value::Int),
                (Type::Float, kind) => number(kind).map(Value::Float),
                (Type::Bool, LiteralKind::Bool(value)) => Some(Value::Bool(*value)),
                (Type::Color, LiteralKind::Color(value)) => Some(Value::Color(*value)),
                (Type::Text, LiteralKind::String(text)) => text_value(text),
                (Type::Enum(options), LiteralKind::Name(value)) if options.contains(value) => {
                    Some(Value::Enum(value.clone()))
                }
                _ => None,
            };
            let Some(value) = value else {
                let message = match ty {
                    Type::Int | Type::Float | Type::Bool | Type::Color | Type::Enum(_) => {
                        format!("the default of `{name}` must be {}", describe(&ty))
                    }
                    _ => format!(
                        "{} has no literal, so `{name}` has no default",
                        describe(&ty)
                    ),
                };
                return Err(Diagnostic::new(literal.span, message));
            };
            Some(value)
        }
    };
    let option_fields = match enum_options(&param.ty, enums) {
        Some(options) => options
            .iter()
            .map(|option| check_fields(option, enums))
            .collect::<Result<_, _>>()?,
        None => Vec::new(),
    };
    let declaration = ParamDecl {
        name: param.name.name.clone(),
        ty,
        range,
        default,
        description: param.description.clone(),
        option_fields,
    };
    if let Some(default) = &declaration.default
        && !declaration.accepts_value(default)
    {
        return Err(Diagnostic::new(
            span,
            format!("the default of `{name}` is outside its range"),
        ));
    }
    Ok(declaration)
}

/// Check an enum option's fields: each a plain value with a default, so an
/// option chosen anew starts from its fields' defaults.
fn check_fields(option: &EnumOption, enums: &[DeclaredEnum]) -> Result<Vec<ParamDecl>, Diagnostic> {
    let mut fields: Vec<ParamDecl> = Vec::new();
    for field in &option.fields {
        if let Some(diagnostic) = name_diagnostic(NameKind::Member, &field.name) {
            return Err(diagnostic);
        }
        let name = field.name.name.as_str();
        if fields.iter().any(|other| other.name == field.name.name) {
            return Err(Diagnostic::new(
                field.name.span,
                format!("`{name}` is declared twice"),
            ));
        }
        let nested = enum_options(&field.ty, enums)
            .is_some_and(|options| options.iter().any(|option| !option.fields.is_empty()));
        let declaration = if nested {
            None
        } else {
            Some(check_param(field, enums)?)
        };
        let Some(declaration) = declaration.filter(|declaration| {
            matches!(
                declaration.ty,
                Type::Int | Type::Float | Type::Bool | Type::Color | Type::Enum(_)
            )
        }) else {
            return Err(Diagnostic::new(
                field.ty.span,
                "a field is an int, float, bool, color or enum without fields",
            ));
        };
        if declaration.default.is_none() {
            return Err(Diagnostic::new(
                field.name.span,
                format!(
                    "the field `{name}` needs a default, like `{name}: float in 0.0..1.0 = 0.5`"
                ),
            ));
        }
        fields.push(declaration);
    }
    Ok(fields)
}

/// An int literal, or a float literal of a whole number, as an int.
fn whole(kind: &LiteralKind) -> Option<i32> {
    match *kind {
        LiteralKind::Int(value) => i32::try_from(value).ok(),
        LiteralKind::Float(value) if value.fract() == 0.0 && value.abs() < 2_147_483_648.0 => {
            Some(value as i32)
        }
        _ => None,
    }
}

fn number(kind: &LiteralKind) -> Option<f32> {
    match *kind {
        LiteralKind::Int(value) => i32::try_from(value).ok().map(|value| value as f32),
        LiteralKind::Float(value) => Some(value),
        _ => None,
    }
}

fn resolve_type(ty: &TypeExpr, enums: &[DeclaredEnum]) -> Result<Type, Diagnostic> {
    if let Some(options) = enum_options(ty, enums)
        && let Some(option) = options.iter().find(|option| !option.fields.is_empty())
    {
        let span = match ty.kind {
            TypeKind::Enum(_) => option.name.span,
            _ => ty.span,
        };
        return Err(Diagnostic::new(
            span,
            "only the options of a parameter's enum carry fields",
        ));
    }
    resolve_param_type(ty, enums)
}

/// The options of an enum type, listed in place or named.
fn enum_options<'a>(ty: &'a TypeExpr, enums: &'a [DeclaredEnum]) -> Option<&'a [EnumOption]> {
    match &ty.kind {
        TypeKind::Enum(options) => Some(options),
        TypeKind::Named(name) => enums
            .iter()
            .find(|declared| &declared.declaration.name.name == name)
            .map(|declared| declared.declaration.options.as_slice()),
        TypeKind::Array(_) | TypeKind::Tuple(_) => None,
    }
}

/// The reference a type naming a declared enum makes.
fn type_reference(ty: &TypeExpr, enums: &[DeclaredEnum]) -> Option<ScriptReference> {
    match &ty.kind {
        TypeKind::Named(name) => {
            let declared = enums
                .iter()
                .find(|declared| &declared.declaration.name.name == name)?;
            Some(ScriptReference {
                span: ty.span,
                target: ScriptTarget::Symbol(declared.symbol?),
            })
        }
        TypeKind::Array(item) => type_reference(item, enums),
        TypeKind::Tuple(items) => items.iter().find_map(|item| type_reference(item, enums)),
        TypeKind::Enum(_) => None,
    }
}

/// The type of an enum's options.
fn enum_type(options: &[EnumOption]) -> Result<Type, Diagnostic> {
    let mut names = Vec::new();
    for EnumOption { name: option, .. } in options {
        if let Some(diagnostic) = name_diagnostic(NameKind::EnumOption, option) {
            return Err(diagnostic);
        }
        if names.contains(&option.name) {
            return Err(Diagnostic::new(
                option.span,
                format!("option `{}` is listed twice", option.name.as_str()),
            ));
        }
        names.push(option.name.clone());
    }
    Ok(Type::Enum(names))
}

/// A parameter's type, whose enum options may carry fields.
fn resolve_param_type(ty: &TypeExpr, enums: &[DeclaredEnum]) -> Result<Type, Diagnostic> {
    Ok(match &ty.kind {
        TypeKind::Named(name) => match NAMED_TYPES
            .iter()
            .find(|(candidate, _)| *candidate == name.as_str())
        {
            Some((_, ty)) => ty.clone(),
            None => match enum_options(ty, enums) {
                Some(options) => enum_type(options)?,
                None => {
                    return Err(Diagnostic::new(
                        ty.span,
                        format!("unknown type `{}`", name.as_str()),
                    ));
                }
            },
        },
        TypeKind::Enum(options) => enum_type(options)?,
        TypeKind::Tuple(_) => {
            return Err(Diagnostic::new(
                ty.span,
                "a tuple is a value of a function or `let`, not of a parameter or array",
            ));
        }
        TypeKind::Array(item) => match resolve_type(item, enums)? {
            Type::Array(_) | Type::Text | Type::Font | Type::Image => {
                return Err(Diagnostic::new(
                    item.span,
                    "an array's items cannot be arrays, texts, fonts or images",
                ));
            }
            item => Type::array(item),
        },
    })
}

fn operator_text(op: BinaryOp) -> &'static str {
    match op {
        BinaryOp::Add => "+",
        BinaryOp::Subtract => "-",
        BinaryOp::Multiply => "*",
        BinaryOp::Power => "**",
        BinaryOp::Divide => "/",
        BinaryOp::FloorDivide => "//",
        BinaryOp::Remainder => "%",
        BinaryOp::Less => "<",
        BinaryOp::LessEqual => "<=",
        BinaryOp::Greater => ">",
        BinaryOp::GreaterEqual => ">=",
        BinaryOp::Equal => "==",
        BinaryOp::NotEqual => "!=",
        BinaryOp::And => "&&",
        BinaryOp::Or => "||",
    }
}

/// The scan binder ranges over one signal sample. A light expression
/// preserves black (possibly missing in a channel), even on an absent port.
/// This is a typing rule, independent of how a target realizes the prefix.
fn scan_term(g: &Graph, node: Node) -> bool {
    fn local(g: &Graph, n: Node) -> bool {
        let domain = g.domain(n);
        if !g.loops_of(n).is_empty() || domain.intersects(Domain::PIXEL.union(Domain::TARGET)) {
            return false;
        }
        if !domain.intersects(Domain::SIGNAL) {
            return true;
        }
        match g.op(n) {
            Op::Neighbor => true,
            op @ (Op::Unary(..)
            | Op::Binary(..)
            | Op::Ternary(..)
            | Op::Quaternary(..)
            | Op::Select(..)
            | Op::Switch { .. }) => op.operands().into_iter().all(|x| local(g, x)),
            _ => false,
        }
    }
    match *g.op(node) {
        Op::Neighbor => true,
        Op::Binary(Binary::Multiply, c, w) if *g.ty(w) == Type::Float => {
            scan_term(g, c) && local(g, w)
        }
        Op::Select(test, yes, no) => local(g, test) && scan_term(g, yes) && scan_term(g, no),
        Op::Switch { index, ref arms } => local(g, index) && arms.iter().all(|&n| scan_term(g, n)),
        _ => g.constant_value(node) == Some(&Value::Color(Color::BLACK)),
    }
}
