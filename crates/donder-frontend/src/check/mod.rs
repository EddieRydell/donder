//! Name resolution and type checking. A declaration is lowered straight into
//! its typed expression; diagnostics point at the syntax that produced a node.
//! A check can also record every name it declares and resolves, which is all
//! editor analysis knows of a script's names.
use super::AudioKind;
use super::Diagnostic;
use super::builtins::{
    self, Builtin, Fit, Lowering, NAMED_TYPES, Read, Signature, builtin, context_field,
    context_value, describe, is_context_scope,
};
use super::{ScriptReference, ScriptTarget};
use crate::symbols::{Symbol, SymbolKind};
use crate::syntax::ast::*;
use crate::syntax::lexer::{Keyword, TextSpan};
use donder_language::surface::expressions::Ternary;
use donder_language::surface::expressions::{
    Binary, Domain, Expressions, LoopId, Node, Op, Param, Reducer, Unary,
};
use donder_language::surface::{AudioSpec, Setting};
use donder_language::surface::{OperatorInputDecl, ParamDecl, ParamRange, program_params};
use donder_language::values::Color;
use donder_language::{Edges, SignalPixel};
use donder_language::{NameError, NameKind, name_from_text, pascal_from_snake};
use donder_language::{values::Identifier, values::Type, values::Value};
use std::rc::Rc;

mod calls;
mod expressions;
mod folds;
mod operators;
mod suggest;
mod tuples;
use tuples::resolve_shape;
pub(crate) use tuples::{Shape, Val};

use donder_language::surface::{CheckedDefinition, DefinitionBuilder};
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
    name: &'a crate::syntax::ast::Name,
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
) -> (
    Result<donder_language::surface::ScriptBuilder, Vec<Diagnostic>>,
    Names,
) {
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
    let enums: Rc<[DeclaredEnum]> = check_enums(module.enums, source, recording, &mut names).into();
    let functions: Rc<[Function]> = module.functions.into();
    let mut diagnostics = enums
        .iter()
        .flat_map(|declared| declared.diagnostics.clone())
        .collect::<Vec<_>>();
    let (functions_checked, errors) = check_functions(
        &functions,
        &function_symbols,
        &enums,
        source,
        recording,
        &mut names,
    );
    diagnostics.extend(errors);
    let mut definitions = donder_language::surface::ScriptBuilder::default();
    for helper in functions_checked {
        definitions.helper(helper);
    }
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
    source: &str,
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
                    detail: format!(
                        "{} {}",
                        crate::builtins::ENUM_WORD,
                        declaration.name.name.as_str()
                    ),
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
            .filter_map(|option| check_fields(option, &checked, source).err())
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
) -> (Vec<donder_language::surface::Helper>, Vec<Diagnostic>) {
    let mut helpers = Vec::new();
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
        let graph = Expressions::new(types.iter().flat_map(Shape::params).collect(), 0);
        let mut checker = Checker {
            source: Rc::from(source),
            graph,
            params: Vec::new(),
            inputs: Vec::new(),
            scopes: Vec::new(),
            present: Vec::new(),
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
        let mut arguments = Vec::new();
        let mut slot = 0;
        for (position, (arg, _)) in function.args.iter().enumerate() {
            let value = types[position].read(&mut checker.graph, &mut slot);
            arguments.push((arg.name.clone(), value.clone()));
            checker
                .scopes
                .push((arg.name.clone(), Some(value), arg_symbols[position]));
        }
        if let Some(value) = checker
            .tail_block(&function.body, Mode::Value)
            .and_then(|outcome| outcome.value)
            && let Some(result) = checker.require_val(value, &result, function.body.result.span)
        {
            helpers.push(donder_language::surface::Helper {
                name: function.name.name.clone(),
                arguments,
                graph: checker.graph,
                result,
            });
        }
        *names = std::mem::take(&mut checker.names);
        diagnostics.extend(checker.diagnostics);
    }
    (helpers, diagnostics)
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
    source: Rc<str>,
    pub(crate) graph: Expressions,
    params: Vec<Member<ParamDecl>>,
    inputs: Vec<Member<Identifier>>,
    /// Names in scope, innermost last, with their symbols. A name whose
    /// value failed to check has none, so its uses report nothing more.
    scopes: Vec<(Identifier, Option<Val>, Option<usize>)>,
    // Numeric facts established by enclosing conditions. They apply
    // only to the branch in which the condition holds.
    present: Vec<Node>,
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
    ) -> Result<CheckedDefinition, Vec<Diagnostic>> {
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
            match check_param(param, &enums, source) {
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
        let graph = Expressions::new(
            program_params(params.iter().map(|param: &Member<ParamDecl>| &param.value))
                .map(Param::from)
                .collect(),
            declaration.inputs.len() as u32,
        );
        let mut checker = Self {
            source: Rc::from(source),
            graph,
            params,
            inputs,
            scopes: Vec::new(),
            present: Vec::new(),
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
            Some(root) if checker.diagnostics.is_empty() => DefinitionBuilder {
                audio: checker.audio.iter().map(|(spec, _)| spec.clone()).collect(),
                kind: declaration.kind,
                description: declaration.description,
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
            }
            .finish()
            .map_err(|_| {
                vec![Diagnostic::new(
                    declaration.name.span,
                    "invalid typed declaration",
                )]
            }),
            _ => Err(checker.diagnostics),
        }
    }

    fn error(&mut self, span: TextSpan, message: impl Into<String>) {
        self.diagnostics.push(Diagnostic::new(span, message));
    }

    fn error_with_fix(&mut self, span: TextSpan, message: impl Into<String>, fix: Option<String>) {
        let mut diagnostic = Diagnostic::new(span, message);
        if let Some(replacement) = fix {
            diagnostic = diagnostic.with_fix(replacement);
        }
        self.diagnostics.push(diagnostic);
    }

    pub(super) fn text(&self, span: TextSpan) -> &str {
        let start = span.start.min(self.source.len());
        let end = span.end.min(self.source.len()).max(start);
        &self.source[start..end]
    }

    /// Suggest the unique closest in-scope identifier or unique context field.
    pub(super) fn suggest_name(&self, typed: &str) -> Option<String> {
        let mut candidates: Vec<&str> =
            self.scopes.iter().map(|(name, ..)| name.as_str()).collect();
        if self.frames.is_empty() {
            candidates.extend(self.params.iter().map(|param| param.value.name.as_str()));
            candidates.extend(self.inputs.iter().map(|input| input.value.as_str()));
        }
        candidates.extend(
            builtins::CONTEXT
                .iter()
                .filter(|value| value.field().is_none())
                .map(|value| value.name),
        );
        if let Some(found) = suggest::did_you_mean(typed, candidates) {
            return Some(found.to_string());
        }
        suggest::unique_context_field(typed).map(str::to_string)
    }

    pub(super) fn unknown_name_error(&mut self, span: TextSpan, name: &Identifier, hint: &str) {
        let fix = self.suggest_name(name.as_str());
        let message = match &fix {
            Some(suggestion) if hint.is_empty() => {
                format!(
                    "unknown name `{}`; did you mean `{suggestion}`?",
                    name.as_str()
                )
            }
            _ => format!("unknown name `{}`{hint}", name.as_str()),
        };
        self.error_with_fix(span, message, fix);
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
                self.graph.bind(name.name.clone(), value.clone());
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
        match *self.graph.result_op(condition) {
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
        if super::facts::present(graph, node, &self.present) {
            return Some(());
        }
        let fix = (span.end > span.start).then(|| format!("value_or({}, 0)", self.text(span)));
        self.error_with_fix(
            span,
            "this number may be missing where an integer is required. Guard with `is_present` or choose a default with `value_or`",
            fix,
        );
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
}

/// Whether `node` reads a reduction other than a table.
fn reduces(graph: &Expressions, node: Node) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut pending = vec![node];
    while let Some(node) = pending.pop() {
        if !seen.insert(node) {
            continue;
        }
        match graph.result_op(node) {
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
    (codes.len() <= donder_language::TEXT_LENGTH).then(|| Value::Array(std::sync::Arc::from(codes)))
}

fn slice(source: &str, span: TextSpan) -> &str {
    let start = span.start.min(source.len());
    let end = span.end.min(source.len()).max(start);
    &source[start..end]
}

fn format_float_literal(value: f32) -> String {
    if value.fract() == 0.0 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

/// Suggest a default range literal for a parameter that omitted `in min..max`,
/// widening it if an already-authored default lies outside the standard range.
fn suggested_range_for(ty: &Type, default: Option<&Literal>) -> String {
    match ty {
        Type::Int => {
            let (mut min, mut max) = (0i32, 10i32);
            if let Some(value) = default.and_then(|lit| whole(&lit.kind)) {
                if value < min {
                    min = value;
                }
                if value > max {
                    max = value;
                }
            }
            format!("{min}..{max}")
        }
        _ => {
            let (mut min, mut max) = (0.0f32, 1.0f32);
            if let Some(value) = default
                .and_then(|lit| number(&lit.kind))
                .filter(|v| v.is_finite())
            {
                if value < min {
                    min = value;
                }
                if value > max {
                    max = value;
                }
            }
            format!(
                "{}..{}",
                format_float_literal(min),
                format_float_literal(max)
            )
        }
    }
}

/// Check one parameter declaration: its type, range and default.
fn check_param(
    param: &crate::syntax::ast::Param,
    enums: &[DeclaredEnum],
    source: &str,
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
            let suggested = suggested_range_for(&ty, param.default.as_ref());
            let replacement = format!("{} in {suggested}", slice(source, param.ty.span));
            return Err(Diagnostic::new(
                param.ty.span,
                format!("`{name}` must declare its range, like `in {suggested}`"),
            )
            .with_fix(replacement));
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
                Some(ParamRange::Int { min: lo, max: hi }) if lo > hi => {
                    let swapped =
                        format!("{}..{}", slice(source, max.span), slice(source, min.span));
                    return Err(Diagnostic::new(
                        min.span.to(max.span),
                        "a range is two finite literals of the parameter's type, minimum first",
                    )
                    .with_fix(swapped));
                }
                Some(ParamRange::Float { min: lo, max: hi })
                    if lo.is_finite() && hi.is_finite() && lo > hi =>
                {
                    let swapped =
                        format!("{}..{}", slice(source, max.span), slice(source, min.span));
                    return Err(Diagnostic::new(
                        min.span.to(max.span),
                        "a range is two finite literals of the parameter's type, minimum first",
                    )
                    .with_fix(swapped));
                }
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
                let mut diagnostic = match &ty {
                    Type::Int | Type::Float | Type::Bool | Type::Color | Type::Enum(_) => {
                        Diagnostic::new(
                            literal.span,
                            format!("the default of `{name}` must be {}", describe(&ty)),
                        )
                    }
                    _ => Diagnostic::new(
                        literal.span,
                        format!(
                            "{} has no literal, so `{name}` has no default",
                            describe(&ty)
                        ),
                    ),
                };
                if let (Type::Enum(options), LiteralKind::Name(typed)) = (&ty, &literal.kind)
                    && let Some(suggestion) = suggest::did_you_mean(
                        typed.as_str(),
                        options.iter().map(Identifier::as_str),
                    )
                {
                    diagnostic = Diagnostic::new(
                        literal.span,
                        format!(
                            "the default of `{name}` must be {}; did you mean `{suggestion}`?",
                            describe(&ty)
                        ),
                    )
                    .with_fix(suggestion);
                }
                return Err(diagnostic);
            };
            Some(value)
        }
    };
    let option_fields = match enum_options(&param.ty, enums) {
        Some(options) => options
            .iter()
            .map(|option| check_fields(option, enums, source))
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
    if let (Some(default), Some(literal)) = (&declaration.default, &param.default)
        && !declaration.accepts_value(default)
    {
        let clamped = match (default, &declaration.range) {
            (Value::Int(value), Some(ParamRange::Int { min, max })) => {
                Some(value.clamp(min, max).to_string())
            }
            (Value::Float(value), Some(ParamRange::Float { min, max })) => {
                Some(format_float_literal(value.clamp(*min, *max)))
            }
            _ => None,
        };
        let mut diagnostic = Diagnostic::new(
            literal.span,
            format!("the default of `{name}` is outside its range"),
        );
        if let Some(clamped) = clamped {
            diagnostic = diagnostic.with_fix(clamped);
        }
        return Err(diagnostic);
    }
    let _ = span;
    Ok(declaration)
}

/// Check an enum option's fields: each a plain value with a default, so an
/// option chosen anew starts from its fields' defaults.
fn check_fields(
    option: &EnumOption,
    enums: &[DeclaredEnum],
    source: &str,
) -> Result<Vec<ParamDecl>, Diagnostic> {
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
            Some(check_param(field, enums, source)?)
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
                    let suggestion = suggest::type_alias(name.as_str()).or_else(|| {
                        suggest::did_you_mean(
                            name.as_str(),
                            NAMED_TYPES
                                .iter()
                                .map(|(candidate, _)| *candidate)
                                .chain(enums.iter().map(|e| e.declaration.name.name.as_str())),
                        )
                    });
                    let mut diagnostic = match suggestion {
                        Some(fixed) => Diagnostic::new(
                            ty.span,
                            format!("unknown type `{}`; did you mean `{fixed}`?", name.as_str()),
                        )
                        .with_fix(fixed),
                        None => {
                            Diagnostic::new(ty.span, format!("unknown type `{}`", name.as_str()))
                        }
                    };
                    let _ = &mut diagnostic;
                    return Err(diagnostic);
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
fn scan_term(g: &Expressions, node: Node) -> bool {
    fn local(g: &Expressions, n: Node) -> bool {
        let domain = g.domain(n);
        if !g.loops_of(n).is_empty() || domain.intersects(Domain::PIXEL.union(Domain::TARGET)) {
            return false;
        }
        if !domain.intersects(Domain::SIGNAL) {
            return true;
        }
        match g.result_op(n) {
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
    match *g.result_op(node) {
        Op::Neighbor => true,
        Op::Binary(Binary::Multiply, c, w) if *g.ty(w) == Type::Float => {
            scan_term(g, c) && local(g, w)
        }
        Op::Select(test, yes, no) => local(g, test) && scan_term(g, yes) && scan_term(g, no),
        Op::Switch { index, ref arms } => local(g, index) && arms.iter().all(|&n| scan_term(g, n)),
        _ => g.constant_value(node) == Some(&Value::Color(Color::BLACK)),
    }
}
