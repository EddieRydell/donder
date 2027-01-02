//! Data document features: hover, completion, outline and formatting, read
//! from the syntax tree, the schema and the project index.
use donder_frontend::TextSpan;
use donder_frontend::data::{DESCRIPTION_FIELD, LAYERS_SCOPE, NAME_FIELD, ROOT_NODE};
use donder_frontend::data::{DataField, DataValue, Spanned, is_pascal_case};
use donder_frontend::data::{Definition, Fields, Refers, Schema, Shape};
use donder_frontend::symbols::{
    Completion, CompletionKind, DataToken, DataTokenKind, SymbolKind, contains,
};
use donder_language::values::Type;
use donder_project_io::{
    DECLARATION_TYPE_NAMES, LinkTarget, ScriptMember, document_schema, param_refers,
    reference_targets,
};

use crate::document::Document;
use crate::navigation::script_member;
use crate::workspace::{Kind, Workspace, kind};

/// The canonical text, when the document parses without errors.
pub(crate) fn format(document: &Document) -> Option<String> {
    let (tree, diagnostics) = document.parsed();
    diagnostics
        .is_empty()
        .then(|| donder_frontend::data::print(tree))
}

fn description(fields: &[DataField]) -> Option<&str> {
    fields.iter().find_map(|field| match &field.value.value {
        DataValue::String(text) if field.name.value.as_str() == DESCRIPTION_FIELD => {
            Some(text.as_str())
        }
        _ => None,
    })
}

fn named(ty: &str, name: &str, description: Option<&str>) -> String {
    let mut text = format!("```donder\n{ty} {name}\n```");
    if let Some(description) = description {
        text.push_str("\n\n");
        text.push_str(description);
    }
    text
}

/// Markdown for the object whose name is at `span`.
pub(crate) fn describe(document: &Document, span: TextSpan) -> Option<String> {
    fn search(value: &Spanned<DataValue>, span: TextSpan) -> Option<String> {
        match &value.value {
            DataValue::Record(ty, fields) => {
                let own = fields
                    .value
                    .iter()
                    .find_map(|field| match &field.value.value {
                        DataValue::Reference(segments)
                            if field.name.value.as_str() == NAME_FIELD
                                && segments.len() == 1
                                && segments[0].span == span =>
                        {
                            Some(named(
                                ty.value.as_str(),
                                segments[0].value.as_str(),
                                description(&fields.value),
                            ))
                        }
                        _ => None,
                    });
                own.or_else(|| {
                    fields
                        .value
                        .iter()
                        .find_map(|field| search(&field.value, span))
                })
            }
            DataValue::Named(ty, name, fields) => {
                if name.span == span {
                    Some(named(
                        ty.value.as_str(),
                        name.value.as_str(),
                        description(&fields.value),
                    ))
                } else {
                    fields
                        .value
                        .iter()
                        .find_map(|field| search(&field.value, span))
                }
            }
            DataValue::List(items) | DataValue::Tuple(items) => {
                items.iter().find_map(|item| search(item, span))
            }
            DataValue::TypedList(_, items) => {
                items.value.iter().find_map(|item| search(item, span))
            }
            DataValue::Map(fields) => fields.iter().find_map(|field| search(&field.value, span)),
            _ => None,
        }
    }
    let document = document.tree();
    if let Some(import) = document
        .imports
        .iter()
        .find(|import| import.alias.span == span)
    {
        return Some(format!(
            "```donder\nimport {} from {};\n```",
            import.alias.value.as_str(),
            import
                .paths
                .iter()
                .map(|path| format!("<{}>", path.value))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    document.declarations.iter().find_map(|declaration| {
        if declaration.name.span == span {
            Some(named(
                declaration.ty.value.as_str(),
                declaration.name.value.as_str(),
                description(&declaration.fields.value),
            ))
        } else {
            declaration
                .fields
                .value
                .iter()
                .find_map(|field| search(&field.value, span))
        }
    })
}

fn shape_text(shape: &Shape) -> String {
    match shape {
        Shape::Integer => "integer".into(),
        Shape::Float => "float, like `1.0`".into(),
        Shape::Duration => "duration, like `1.5s`".into(),
        Shape::Distance => "distance, like `0.35m`".into(),
        Shape::Color => "color, like `#ff8800`".into(),
        Shape::String => "string".into(),
        Shape::Path => "path, like `<audio/song.mp3>`".into(),
        Shape::Bool => "`true` or `false`".into(),
        Shape::Name => "name".into(),
        Shape::Reference(_) => "reference".into(),
        Shape::Params => "parameter values, `{ name: value }`".into(),
        Shape::Option(inner) => format!("{} or `none`", shape_text(inner)),
        Shape::List(item) => format!("list of {}", shape_text(item)),
        Shape::TypedList(ty, item) => format!("`{ty}[...]` list of {}", shape_text(item)),
        Shape::Tuple(items) => format!(
            "({})",
            items.iter().map(shape_text).collect::<Vec<_>>().join(", ")
        ),
        Shape::OneOf(shapes) => shapes
            .iter()
            .map(shape_text)
            .collect::<Vec<_>>()
            .join(" or "),
        Shape::Named(name) => format!("`{name}`"),
    }
}

/// The fields of a record type or a variant.
fn fields<'a>(schema: &'a Schema, ty: &str) -> Option<&'a Fields> {
    if let Some(Some(Definition::Record(fields))) = schema.types.get(ty) {
        return Some(fields);
    }
    schema
        .types
        .values()
        .flatten()
        .find_map(|definition| match definition {
            Definition::Variants(variants) => variants
                .iter()
                .find_map(|(name, fields)| (*name == ty).then_some(fields.as_ref()).flatten()),
            Definition::Record(_) => None,
        })
}

/// The shape of field `field` of a record type or a variant.
fn field_shape<'a>(schema: &'a Schema, ty: &str, field: &str) -> Option<&'a Shape> {
    fields(schema, ty)?
        .iter()
        .find(|(name, _)| *name == field)
        .map(|(_, shape)| shape)
}

fn definition_text(schema: &Schema, ty: &str) -> Option<String> {
    let field_lines = |fields: &Fields| {
        fields
            .iter()
            .map(|(name, shape)| format!("  {name}: {}", shape_text(shape)))
            .collect::<Vec<_>>()
            .join("\n")
    };
    if let Some(fields) = fields(schema, ty) {
        return Some(format!(
            "```donder\n{ty} {{\n{}\n}}\n```",
            field_lines(fields)
        ));
    }
    if let Some(Some(Definition::Variants(variants))) = schema.types.get(ty) {
        let variants = variants
            .iter()
            .map(|(name, fields)| match fields {
                Some(fields) if !fields.is_empty() => format!("{name} {{ ... }}"),
                _ => name.to_string(),
            })
            .collect::<Vec<_>>()
            .join(" | ");
        return Some(format!("```donder\n{ty} = {variants}\n```"));
    }
    None
}

/// Hover on a field name or a type name.
pub(crate) fn schema_hover(document: &Document, offset: usize) -> Option<String> {
    let schema = document_schema();
    let text = document.text();
    let tokens = document.stream();
    let index = tokens
        .iter()
        .position(|token| contains(token.span, offset))?;
    let token = tokens[index];
    let word = &text[token.span.start..token.span.end];
    if token.kind != DataTokenKind::Name {
        return None;
    }
    if is_pascal_case(word) {
        // A type, or a variant of one.
        return definition_text(&schema, word).or_else(|| {
            schema
                .types
                .iter()
                .find_map(|(ty, definition)| match definition {
                    Some(Definition::Variants(variants))
                        if variants.iter().any(|(name, _)| *name == word) =>
                    {
                        definition_text(&schema, ty)
                    }
                    _ => None,
                })
        });
    }
    if tokens
        .get(index + 1)
        .is_some_and(|next| next.kind == DataTokenKind::Colon)
    {
        let frames = frames(&schema, text, &tokens[..index]);
        if let Some(Frame::Record { ty, .. }) = frames.last()
            && let Some(shape) = field_shape(&schema, ty, word)
        {
            return Some(format!(
                "```donder\n{ty}.{word}\n```\n\n{}",
                shape_text(shape)
            ));
        }
    }
    None
}

/// An open container the cursor is in, from the tokens before it.
#[derive(Clone, Debug)]
enum Frame {
    Record {
        ty: String,
        seen: Vec<String>,
        field: Option<String>,
        /// The last segment of this record's `effect` or `operator` field.
        definition: Option<TextSpan>,
    },
    /// A list, and the record field holding it.
    List {
        owner: Option<(String, String)>,
    },
    /// Parameter values, and the record field holding them.
    Map {
        definition: Option<TextSpan>,
        seen: Vec<String>,
        field: Option<String>,
    },
    Other,
}

fn frames(schema: &Schema, text: &str, tokens: &[DataToken]) -> Vec<Frame> {
    let word = |token: &DataToken| &text[token.span.start..token.span.end];
    let mut stack = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        let next = tokens.get(index + 1);
        match token.kind {
            DataTokenKind::Open('{') => {
                // `Type {` or `Type name {`.
                let ty = tokens[..index]
                    .iter()
                    .rev()
                    .take(2)
                    .find(|previous| {
                        previous.kind == DataTokenKind::Name && is_pascal_case(word(previous))
                    })
                    .filter(|previous| {
                        tokens[..index].last().is_some_and(|last| {
                            last.span == previous.span
                                || last.kind == DataTokenKind::Name && !is_pascal_case(word(last))
                        })
                    })
                    .map(|previous| word(previous).to_string());
                let frame = match (ty, stack.last()) {
                    (Some(ty), _) => Frame::Record {
                        ty,
                        seen: Vec::new(),
                        field: None,
                        definition: None,
                    },
                    (
                        None,
                        Some(Frame::Record {
                            ty,
                            field: Some(field),
                            definition,
                            ..
                        }),
                    ) if field_shape(schema, ty, field) == Some(&Shape::Params) => Frame::Map {
                        definition: *definition,
                        seen: Vec::new(),
                        field: None,
                    },
                    _ => Frame::Other,
                };
                stack.push(frame);
            }
            DataTokenKind::Open('[') => {
                let owner = match stack.last() {
                    Some(Frame::Record {
                        ty,
                        field: Some(field),
                        ..
                    }) => Some((ty.clone(), field.clone())),
                    Some(Frame::List { owner }) => owner.clone(),
                    _ => None,
                };
                stack.push(Frame::List { owner });
            }
            DataTokenKind::Open(_) => stack.push(Frame::Other),
            DataTokenKind::Close(_) => {
                stack.pop();
            }
            DataTokenKind::Name | DataTokenKind::Keyword
                if next.is_some_and(|next| next.kind == DataTokenKind::Colon) =>
            {
                match stack.last_mut() {
                    Some(Frame::Record { seen, field, .. }) => {
                        seen.push(word(token).to_string());
                        *field = Some(word(token).to_string());
                    }
                    Some(Frame::Map { field, seen, .. }) => {
                        seen.push(word(token).to_string());
                        *field = Some(word(token).to_string());
                    }
                    _ => {}
                }
            }
            DataTokenKind::Name => {
                if let Some(Frame::Record {
                    ty,
                    field: Some(field),
                    definition,
                    ..
                }) = stack.last_mut()
                    && matches!(
                        wanted(schema, ty, field),
                        Some(Refers::Effect | Refers::Operator)
                    )
                {
                    *definition = Some(token.span);
                }
            }
            DataTokenKind::Comma => match stack.last_mut() {
                Some(Frame::Record { field, .. }) | Some(Frame::Map { field, .. }) => *field = None,
                _ => {}
            },
            _ => {}
        }
    }
    stack
}

/// What field `field` of record `ty` references, as the schema declares it.
fn wanted(schema: &Schema, ty: &str, field: &str) -> Option<Refers> {
    fn refers(shape: &Shape) -> Option<Refers> {
        match shape {
            Shape::Reference(refers) => Some(*refers),
            Shape::Option(inner) | Shape::List(inner) => refers(inner),
            _ => None,
        }
    }
    refers(field_shape(schema, ty, field)?)
}

/// A declaration a document can name, as `name` or `alias.name`.
struct Visible {
    name: String,
    /// A data declaration's type, or a script declaration's summary.
    detail: String,
    named: Named,
}

/// What a visible name names.
#[derive(Clone, Debug, Eq, PartialEq)]
enum Named {
    /// A data declaration of this type.
    Declaration(String),
    /// A script declaration of this kind.
    Script(SymbolKind),
}

/// The declarations a document can name.
fn visible(workspace: &Workspace, document: &Document) -> Vec<Visible> {
    let declared = |name: String, ty: &str| Visible {
        name,
        detail: ty.to_string(),
        named: Named::Declaration(ty.to_string()),
    };
    let mut names = Vec::new();
    let local = document.tree();
    for declaration in &local.declarations {
        names.push(declared(
            declaration.name.value.as_str().to_string(),
            declaration.ty.value.as_str(),
        ));
    }
    for import in &local.imports {
        for path in &import.paths {
            let Some(path_uri) = workspace.uri(camino::Utf8Path::new(&path.value)) else {
                continue;
            };
            let Some(source) = workspace.document(&path_uri) else {
                continue;
            };
            let alias = import.alias.value.as_str();
            match kind(&path_uri) {
                Kind::Data => {
                    for declaration in &source.tree().declarations {
                        names.push(declared(
                            format!("{alias}.{}", declaration.name.value.as_str()),
                            declaration.ty.value.as_str(),
                        ));
                    }
                }
                Kind::Script => {
                    for symbol in &source.script().symbols {
                        if matches!(symbol.kind, SymbolKind::Effect | SymbolKind::Operator) {
                            names.push(Visible {
                                name: format!("{alias}.{}", symbol.name),
                                detail: symbol.detail.clone(),
                                named: Named::Script(symbol.kind),
                            });
                        }
                    }
                }
                Kind::Other => {}
            }
        }
    }
    names
}

/// The record or variant types an object of type `ty` is written as, with
/// their fields.
fn object_types<'a>(schema: &'a Schema, ty: &str) -> Vec<(&'static str, &'a Fields)> {
    match schema.types.get_key_value(ty) {
        Some((ty, Some(Definition::Record(fields)))) => vec![(*ty, fields)],
        Some((_, Some(Definition::Variants(variants)))) => variants
            .iter()
            .filter_map(|(name, fields)| Some((*name, fields.as_ref()?)))
            .collect(),
        _ => Vec::new(),
    }
}

/// The fixtures and groups of the project's layout, which a fixture reference
/// names alone: the layout the root's `layout` names or writes in place.
fn layout_fixtures(workspace: &Workspace, schema: &Schema) -> Vec<String> {
    let Some(owner) = reference_targets(Refers::Fixture).into_iter().next() else {
        return Vec::new();
    };
    let Some(root) = workspace
        .uri(camino::Utf8Path::new(donder_project_io::PROJECT_ROOT_FILE))
        .and_then(|uri| workspace.document(&uri))
    else {
        return Vec::new();
    };
    let layout = root
        .tree()
        .declarations
        .iter()
        .flat_map(|declaration| &declaration.fields.value)
        .find(|field| field.name.value.as_str() == "layout")
        .map(|field| &field.value.value);
    match layout {
        Some(DataValue::Reference(segments)) => {
            let prefix = segments
                .iter()
                .map(|segment| segment.value.as_str())
                .collect::<Vec<_>>();
            declaration_members(workspace, &root, schema, &prefix, owner)
        }
        Some(DataValue::Record(_, fields)) => record_members(schema, owner, &fields.value),
        _ => Vec::new(),
    }
}

/// The field that names an object.
fn name_field(fields: &Fields) -> Option<&'static str> {
    fields
        .iter()
        .find(|(name, shape)| *name == NAME_FIELD && *shape == Shape::Name)
        .map(|(name, _)| *name)
}

/// Names of the objects of types `types` in this document, written either
/// `Type { name: X` or `Type X {`.
fn local_names(schema: &Schema, document: &Document, types: &[&str]) -> Vec<String> {
    let text = document.text();
    let tokens = document.stream();
    let word = |token: &DataToken| &text[token.span.start..token.span.end];
    let objects = types
        .iter()
        .flat_map(|ty| object_types(schema, ty))
        .filter_map(|(ty, fields)| Some((ty, name_field(fields)?)))
        .collect::<Vec<_>>();
    let mut names = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if let [open, name, colon, value, ..] = &tokens[index + 1..]
            && objects
                .iter()
                .any(|(ty, field)| word(token) == *ty && word(name) == *field)
            && open.kind == DataTokenKind::Open('{')
            && colon.kind == DataTokenKind::Colon
            && value.kind == DataTokenKind::Name
        {
            names.push(word(value).to_string());
        } else if let [name, open, ..] = &tokens[index + 1..]
            && types.contains(&word(token))
            && name.kind == DataTokenKind::Name
            && open.kind == DataTokenKind::Open('{')
        {
            names.push(word(name).to_string());
        }
    }
    names
}

/// The named members of a declaration of type `ty`: each of its list fields
/// whose items have their own names, with the types the items are written as.
fn members(schema: &Schema, ty: &str) -> Vec<(&'static str, Vec<&'static str>)> {
    fields(schema, ty)
        .into_iter()
        .flatten()
        .filter_map(|(field, shape)| {
            let Shape::List(item) = shape else {
                return None;
            };
            let Shape::Named(item) = item.as_ref() else {
                return None;
            };
            let types = object_types(schema, item)
                .into_iter()
                .filter(|(_, fields)| name_field(fields) == Some(NAME_FIELD))
                .map(|(ty, _)| ty)
                .collect::<Vec<_>>();
            (!types.is_empty()).then_some((*field, types))
        })
        .collect()
}

/// The names of the members `fields` of an object of type `owner` hold.
fn record_members(schema: &Schema, owner: &str, fields: &[DataField]) -> Vec<String> {
    fn collect(value: &Spanned<DataValue>, types: &[&str], names: &mut Vec<String>) {
        match &value.value {
            DataValue::Named(ty, name, _) if types.contains(&ty.value.as_str()) => {
                names.push(name.value.as_str().to_string());
            }
            DataValue::Record(ty, fields) if types.contains(&ty.value.as_str()) => {
                for field in &fields.value {
                    if let DataValue::Reference(segments) = &field.value.value
                        && field.name.value.as_str() == NAME_FIELD
                        && segments.len() == 1
                    {
                        names.push(segments[0].value.as_str().to_string());
                    }
                }
            }
            DataValue::List(items) => items.iter().for_each(|item| collect(item, types, names)),
            _ => {}
        }
    }
    let mut names = Vec::new();
    for (member, types) in members(schema, owner) {
        for field in fields
            .iter()
            .filter(|field| field.name.value.as_str() == member)
        {
            collect(&field.value, &types, &mut names);
        }
    }
    names
}

/// The names of the members of the declaration of type `owner` a reference
/// names.
fn declaration_members(
    workspace: &Workspace,
    document: &Document,
    schema: &Schema,
    prefix: &[&str],
    owner: &str,
) -> Vec<String> {
    let declared = |source: &Document, name: &str| {
        source
            .tree()
            .declarations
            .iter()
            .filter(|declaration| {
                declaration.ty.value.as_str() == owner && declaration.name.value.as_str() == name
            })
            .flat_map(|declaration| record_members(schema, owner, &declaration.fields.value))
            .collect::<Vec<_>>()
    };
    match prefix {
        [name] => declared(document, name),
        [alias, name] => {
            let Some(import) = document
                .tree()
                .imports
                .iter()
                .find(|import| import.alias.value.as_str() == *alias)
            else {
                return Vec::new();
            };
            import
                .paths
                .iter()
                .filter_map(|path| workspace.uri(camino::Utf8Path::new(&path.value)))
                .filter_map(|path| workspace.document(&path))
                .flat_map(|source| declared(&source, name))
                .collect()
        }
        _ => Vec::new(),
    }
}

fn snippet_fields(fields: &Fields) -> String {
    fields
        .iter()
        .enumerate()
        .map(|(index, (name, shape))| {
            let placeholder = match shape {
                Shape::Option(_) => "none".to_string(),
                Shape::List(_) => "[]".to_string(),
                Shape::Params => "{}".to_string(),
                _ => String::new(),
            };
            format!("{name}: ${{{}:{placeholder}}}", index + 1)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn record_completions(schema: &Schema, ty: &str, named: bool) -> Vec<Completion> {
    let Some(fields) = fields(schema, ty) else {
        return Vec::new();
    };
    let name = if named { " ${0:name}" } else { "" };
    vec![
        Completion::new(ty, CompletionKind::Snippet)
            .detail(format!("{ty} {{ ... }}"))
            .insert(format!("{ty}{name} {{ {} }}", snippet_fields(fields))),
    ]
}

fn bools() -> Vec<Completion> {
    ["true", "false"]
        .iter()
        .map(|word| Completion::new(*word, CompletionKind::Keyword))
        .collect()
}

fn shape_completions(schema: &Schema, shape: &Shape, references: &[String]) -> Vec<Completion> {
    let reference_items = || {
        references
            .iter()
            .map(|name| Completion::new(name.as_str(), CompletionKind::Reference))
            .collect::<Vec<_>>()
    };
    match shape {
        Shape::Bool => bools(),
        Shape::Option(inner) => std::iter::once(Completion::new("none", CompletionKind::Keyword))
            .chain(shape_completions(schema, inner, references))
            .collect(),
        Shape::List(item) => shape_completions(schema, item, references),
        Shape::TypedList(ty, _) => vec![
            Completion::new(*ty, CompletionKind::Snippet)
                .detail(format!("{ty}[...]"))
                .insert(format!("{ty}[$0]")),
        ],
        Shape::OneOf(shapes) => shapes
            .iter()
            .flat_map(|shape| shape_completions(schema, shape, references))
            .collect(),
        Shape::Named(ty) => match schema.types.get(ty) {
            Some(Some(Definition::Variants(variants))) => variants
                .iter()
                .map(|(name, fields)| match fields {
                    Some(fields) if !fields.is_empty() => {
                        Completion::new(*name, CompletionKind::EnumMember)
                            .detail(format!("{name} {{ ... }}"))
                            .insert(format!("{name} {{ {} }}", snippet_fields(fields)))
                    }
                    _ => Completion::new(*name, CompletionKind::EnumMember),
                })
                .collect(),
            _ => record_completions(schema, ty, false),
        },
        Shape::Reference(_) | Shape::Name => reference_items(),
        _ => Vec::new(),
    }
}

/// The script declaration a record's `effect` or `operator` names, by its
/// link in the project index.
fn definition_params(
    workspace: &Workspace,
    uri: &str,
    span: Option<TextSpan>,
) -> Option<(std::sync::Arc<Document>, usize)> {
    let document = workspace.document_id(uri)?;
    let check = workspace.current_check()?;
    let link = check.index_for(&document).link_at(&document, span?.start)?;
    let LinkTarget::Script {
        document,
        declaration,
        ..
    } = &link.target
    else {
        return None;
    };
    let script = workspace.project_document(document)?;
    let symbol = script_member(script.script(), declaration, &ScriptMember::Declaration)?;
    Some((script, symbol))
}

pub(crate) fn completions(
    workspace: &Workspace,
    uri: &str,
    document: &Document,
    offset: usize,
) -> Vec<Completion> {
    let schema = document_schema();
    let text = document.text();
    let tokens = document.stream();
    // Tokens before the cursor, without a partly typed name.
    let before = tokens
        .iter()
        .position(|token| {
            token.span.start >= offset
                || token.span.end >= offset && token.kind == DataTokenKind::Name
        })
        .unwrap_or(tokens.len());
    let tokens = &tokens[..before];
    let word = |token: &DataToken| &text[token.span.start..token.span.end];
    // A dotted prefix being completed: `layouts.main.`.
    let mut prefix = Vec::new();
    let mut index = tokens.len();
    while index >= 2
        && tokens[index - 1].kind == DataTokenKind::Dot
        && tokens[index - 2].kind == DataTokenKind::Name
    {
        prefix.insert(0, word(&tokens[index - 2]));
        index -= 2;
    }
    let stack = frames(&schema, text, &tokens[..index]);
    let names_for = |wanted: Refers| -> Vec<String> {
        let targets = reference_targets(wanted);
        let declared = |script: Option<SymbolKind>| {
            visible(workspace, document)
                .into_iter()
                .filter(|visible| match (&visible.named, script) {
                    (Named::Declaration(ty), None) => targets.contains(&ty.as_str()),
                    (Named::Script(kind), Some(wanted)) => *kind == wanted,
                    _ => false,
                })
                .map(|visible| visible.name)
                .collect::<Vec<_>>()
        };
        match wanted {
            Refers::Declaration(_) => declared(None),
            Refers::Effect => declared(Some(SymbolKind::Effect)),
            Refers::Operator => declared(Some(SymbolKind::Operator)),
            Refers::Fixture => layout_fixtures(workspace, &schema),
            // A member, written `declaration.member`.
            Refers::Control => declared(None)
                .into_iter()
                .map(|name| format!("{name}."))
                .collect(),
            Refers::Layer | Refers::Clip | Refers::Marks => {
                local_names(&schema, document, &targets)
            }
            // An operator node, the root, or a layer's node: `layers.layer`.
            Refers::Node => {
                let mut names = local_names(&schema, document, &targets);
                names.push(ROOT_NODE.into());
                names.extend(
                    local_names(&schema, document, &reference_targets(Refers::Layer))
                        .into_iter()
                        .map(|layer| format!("{LAYERS_SCOPE}.{layer}")),
                );
                names
            }
        }
    };
    let field_owner = match stack.last() {
        Some(Frame::Record {
            ty,
            field: Some(field),
            ..
        }) => Some((ty.clone(), field.clone())),
        Some(Frame::List { owner }) => owner.clone(),
        _ => None,
    };
    if !prefix.is_empty() {
        // After a dot: a device's controls, or an alias's declarations.
        let owner = field_owner
            .as_ref()
            .and_then(|(ty, field)| match wanted(&schema, ty, field) {
                Some(Refers::Control) => reference_targets(Refers::Control).into_iter().next(),
                _ => None,
            });
        if let Some(owner) = owner
            && !(prefix.len() == 1
                && document
                    .tree()
                    .imports
                    .iter()
                    .any(|import| import.alias.value.as_str() == prefix[0]))
        {
            return declaration_members(workspace, document, &schema, &prefix, owner)
                .into_iter()
                .map(|name| Completion::new(name, CompletionKind::Reference))
                .collect();
        }
        let qualified = format!("{}.", prefix.join("."));
        let mut names = visible(workspace, document);
        if let Some((ty, field)) = &field_owner
            && let Some(wanted) = wanted(&schema, ty, field)
        {
            let wanted_names = names_for(wanted);
            names.retain(|visible| {
                wanted_names
                    .iter()
                    .any(|wanted| wanted.trim_end_matches('.') == visible.name)
            });
        }
        return names
            .into_iter()
            .filter_map(|visible| {
                visible.name.strip_prefix(&qualified).map(|rest| {
                    Completion::new(rest, CompletionKind::Reference).detail(visible.detail)
                })
            })
            .collect();
    }
    match stack.last() {
        None => {
            let mut completions = vec![
                Completion::new("import", CompletionKind::Keyword)
                    .insert("import ${1:alias} from <${2:path}>;"),
            ];
            for ty in DECLARATION_TYPE_NAMES {
                completions.extend(record_completions(&schema, ty, true));
            }
            completions
        }
        Some(Frame::Record {
            ty,
            field: None,
            seen,
            ..
        }) => fields(&schema, ty)
            .map(|fields| {
                fields
                    .iter()
                    .filter(|(name, _)| !seen.iter().any(|seen| seen == name))
                    .enumerate()
                    .map(|(order, (name, shape))| {
                        let mut completion = Completion::new(*name, CompletionKind::Field)
                            .detail(shape_text(shape))
                            .insert(format!("{name}: "));
                        // The next field in schema order first.
                        completion.documentation =
                            (order == 0).then(|| format!("The next field of `{ty}`."));
                        completion
                    })
                    .collect()
            })
            .unwrap_or_default(),
        Some(Frame::Record { .. } | Frame::List { .. }) => {
            let Some((ty, field)) = &field_owner else {
                return Vec::new();
            };
            let Some(shape) = field_shape(&schema, ty, field) else {
                return Vec::new();
            };
            let references = wanted(&schema, ty, field)
                .map(names_for)
                .unwrap_or_default();
            shape_completions(&schema, shape, &references)
        }
        Some(Frame::Map {
            definition,
            field,
            seen,
        }) => {
            let Some((script, declaration)) = definition_params(workspace, uri, *definition) else {
                return Vec::new();
            };
            let analysis = script.script();
            let params = analysis.symbols.iter().enumerate().filter(|(_, symbol)| {
                symbol.kind == SymbolKind::Param && symbol.parent == Some(declaration)
            });
            match field {
                None => params
                    .filter(|(_, symbol)| !seen.contains(&symbol.name))
                    .map(|(_, symbol)| {
                        let mut completion = Completion::new(&symbol.name, CompletionKind::Field)
                            .detail(symbol.detail.clone())
                            .insert(format!("{}: ", symbol.name));
                        completion.documentation = symbol.description.clone();
                        completion
                    })
                    .collect(),
                Some(param) => {
                    let Some((index, symbol)) =
                        params.into_iter().find(|(_, symbol)| &symbol.name == param)
                    else {
                        return Vec::new();
                    };
                    let options = analysis
                        .symbols
                        .iter()
                        .filter(|option| {
                            option.kind == SymbolKind::EnumOption && option.parent == Some(index)
                        })
                        .map(|option| Completion::new(&option.name, CompletionKind::EnumMember))
                        .collect::<Vec<_>>();
                    if !options.is_empty() {
                        return options;
                    }
                    match &symbol.ty {
                        Some(Type::Bool) => bools(),
                        Some(ty) => param_refers(ty)
                            .map(names_for)
                            .unwrap_or_default()
                            .into_iter()
                            .map(|name| Completion::new(name, CompletionKind::Reference))
                            .collect(),
                        None => Vec::new(),
                    }
                }
            }
        }
        Some(Frame::Other) => Vec::new(),
    }
}

/// An outline entry: a name, its type, its name span, its whole span and
/// its children.
pub(crate) struct Outline {
    pub name: String,
    pub ty: String,
    pub span: TextSpan,
    pub extent: TextSpan,
    pub children: Vec<Outline>,
}

pub(crate) fn outline(document: &Document) -> Vec<Outline> {
    fn items(value: &Spanned<DataValue>) -> Vec<Outline> {
        match &value.value {
            DataValue::Record(ty, fields) => {
                let children = fields
                    .value
                    .iter()
                    .flat_map(|field| items(&field.value))
                    .collect();
                match fields
                    .value
                    .iter()
                    .find_map(|field| match &field.value.value {
                        DataValue::Reference(segments)
                            if field.name.value.as_str() == NAME_FIELD && segments.len() == 1 =>
                        {
                            Some(&segments[0])
                        }
                        _ => None,
                    }) {
                    Some(name) => vec![Outline {
                        name: name.value.as_str().to_string(),
                        ty: ty.value.as_str().to_string(),
                        span: name.span,
                        extent: ty.span.to(fields.span),
                        children,
                    }],
                    None => children,
                }
            }
            DataValue::Named(ty, name, fields) => vec![Outline {
                name: name.value.as_str().to_string(),
                ty: ty.value.as_str().to_string(),
                span: name.span,
                extent: ty.span.to(fields.span),
                children: fields
                    .value
                    .iter()
                    .flat_map(|field| items(&field.value))
                    .collect(),
            }],
            DataValue::List(values) | DataValue::Tuple(values) => {
                values.iter().flat_map(items).collect()
            }
            _ => Vec::new(),
        }
    }
    document
        .tree()
        .declarations
        .iter()
        .map(|declaration| Outline {
            name: declaration.name.value.as_str().to_string(),
            ty: declaration.ty.value.as_str().to_string(),
            span: declaration.name.span,
            extent: declaration.ty.span.to(declaration.fields.span),
            children: declaration
                .fields
                .value
                .iter()
                .flat_map(|field| items(&field.value))
                .collect(),
        })
        .collect()
}
