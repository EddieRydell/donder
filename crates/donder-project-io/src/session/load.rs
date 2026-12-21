use super::*;
use donder_frontend::{DefaultValue, Requirement, Script};
use donder_model::{
    Constraint, Definition, Library, Parameter, Type, Variant,
    data::{Name, Value},
};
use donder_values::Scalar;

type Parsed = BTreeMap<Id, data::Value>;
struct Loader<'a> {
    session: ProjectSession,
    values: Parsed,
    previous: Option<&'a ProjectSession>,
    reused: BTreeSet<DocumentId>,
    read: &'a dyn Fn(&str) -> std::io::Result<String>,
}

fn parameter(script: &Script, p: &donder_frontend::Parameter) -> Parameter {
    let default = p.default.as_ref().map(|d| match d {
        DefaultValue::Text(s) => Value::Text(s.clone()),
        DefaultValue::Scalar(s) => match *s {
            Scalar::Int(n) => Value::Integer(n),
            Scalar::Float(n) => Value::Float(n.get().expect("finite default")),
            Scalar::Bool(v) => Value::Bool(v),
            Scalar::Color(c) => Value::Color(c.0.map(|v| (v.get().unwrap() * 255.).round() as u8)),
        },
        DefaultValue::Option(i) => {
            let Type::Enum(id) = p.ty else { unreachable!() };
            let option = &script.variants[&id][*i];
            Value::Option(
                option.name.text.clone(),
                option
                    .fields
                    .iter()
                    .map(|x| {
                        let field = parameter(script, x);
                        (field.name, field.default.expect("admitted option field"))
                    })
                    .collect(),
            )
        }
    });
    Parameter {
        name: Name(p.name.text.clone()),
        description: p.description.clone(),
        ty: p.ty.clone(),
        default,
        range: p.range,
        constraints: vec![],
    }
}
impl Loader<'_> {
    fn visit(&mut self, path: &str) -> Result<DocumentId, Diagnostics> {
        if let Some(&id) = self.session.paths.get(path) {
            return Ok(id);
        }
        let source: Arc<str> = (self.read)(path)
            .map_err(|e| {
                vec![diagnostic(
                    path,
                    "",
                    Code::Read,
                    local(Span::default(), e.to_string()),
                )]
            })?
            .into();
        let id = self
            .previous
            .and_then(|s| s.document_id(path))
            .unwrap_or_else(|| {
                let next = DocumentId(self.session.documents.len());
                self.session.documents.push(Document::vacant());
                next
            });
        self.session.paths.insert(path.into(), id);

        let mut doc = Document {
            path: path.into(),
            source: source.clone(),
            source_current: true,
            imports: vec![],
            declarations: vec![],
            state: State::Data,
            dirty: false,
            revision: fresh_revision(),
        };
        let fail = |code, span, msg| vec![diagnostic(path, &source, code, local(span, msg))];
        let errors = |ds: Vec<Local>| {
            ds.into_iter()
                .map(|e| diagnostic(path, &source, Code::Syntax, e))
                .collect::<Vec<_>>()
        };
        let mut names = BTreeSet::new();
        let mut reserve =
            |name: String, kind: Target, span: Span, single: bool| -> Result<Id, Diagnostics> {
                if !names.insert(name.clone()) {
                    return Err(fail(
                        Code::Duplicate,
                        span,
                        format!("Duplicate declaration '{name}'"),
                    ));
                }
                if !matches!(kind, Target::Effect | Target::Operator) && !valid_name(&name) {
                    return Err(fail(
                        Code::Name,
                        span,
                        format!("Invalid declaration name '{name}'"),
                    ));
                }
                let address = Address {
                    doc: id,
                    span,
                    kind,
                };
                let prior = self.previous.and_then(|s| {
                    let d = s.document(id)?;
                    d.declarations.iter().copied().find(|key| {
                        s.owners[key.0].kind == kind
                            && (s.project.names[key] == name
                                || (single && d.declarations.len() == 1))
                    })
                });
                let item = if let Some(item) = prior {
                    self.session.owners[item.0] = address;
                    item
                } else {
                    let item = Id(self.session.owners.len());
                    self.session.owners.push(address);
                    item
                };
                self.session.project.names.insert(item, name);
                doc.declarations.push(item);
                Ok(item)
            };
        // Reuse only clean captures. Keep unchanged declaration identities,
        // then check their complete dependency closure before sharing typed values.
        let cached = self.previous.and_then(|old| {
            let prior = old.document(id)?;
            let indexed = prior.state != State::Data
                || prior
                    .declarations
                    .iter()
                    .all(|d| old.assets.contains_key(d));
            (indexed && !prior.dirty && prior.path == path && prior.source == source)
                .then_some((old, prior))
        });
        let imports = if let Some((old, prior)) = cached {
            self.reused.insert(id);
            doc.state = prior.state;
            doc.source = prior.source.clone();
            for &previous in &prior.declarations {
                let a = &old.owners[previous.0];
                let current = reserve(old.project.names[&previous].clone(), a.kind, a.span, false)?;
                if prior.state == State::Script {
                    self.session
                        .project
                        .scripts
                        .insert(current, old.project.scripts[&previous].clone());
                }
            }
            prior
                .imports
                .iter()
                .map(|i| data::Import {
                    alias: i.alias.clone(),
                    span: Span::default(),
                    paths: i
                        .documents
                        .iter()
                        .map(|d| old.documents[d.0].path.clone())
                        .collect(),
                })
                .collect()
        } else if !path.ends_with(".data.donder") {
            doc.state = State::Script;
            let script = donder_frontend::check(&source).map_err(errors)?;
            let variants = script
                .variants
                .iter()
                .map(|(&tag, options)| {
                    (
                        tag,
                        options
                            .iter()
                            .map(|v| Variant {
                                name: v.name.text.clone(),
                                fields: v.fields.iter().map(|p| parameter(&script, p)).collect(),
                            })
                            .collect(),
                    )
                })
                .collect();
            let mut defs = vec![];
            for d in &script.definitions {
                let key = reserve(
                    d.name.text.clone(),
                    if d.operator {
                        Target::Operator
                    } else {
                        Target::Effect
                    },
                    d.name.span,
                    script.definitions.len() == 1,
                )?;
                let mut params: Vec<_> =
                    d.parameters.iter().map(|p| parameter(&script, p)).collect();
                for o in &d.obligations {
                    let constraint = match o.requirement {
                        Requirement::FixedAudioSetting => Constraint::Fixed,
                        Requirement::Bands => Constraint::Bands,
                        Requirement::NonNegative => Constraint::NonNegative,
                        Requirement::Present | Requirement::Uniform | Requirement::TableInput => {
                            continue;
                        }
                    };
                    params[o.parameter].constraints.push(constraint);
                }
                defs.push((key, params))
            }
            let library = Arc::new(Library {
                ir: script.ir,
                variants,
            });
            for ((key, parameters), d) in defs.into_iter().zip(script.definitions) {
                self.session.project.scripts.insert(
                    key,
                    Definition {
                        library: library.clone(),
                        root: d.root,
                        operator: d.operator,
                        description: d.description,
                        parameters,
                        inputs: d.inputs.into_iter().map(|n| Name(n.text)).collect(),
                        integrals: d.integrals,
                    },
                );
            }
            vec![]
        } else if let Some(index) = data::deferred(&source) {
            doc.state = State::Deferred;
            reserve(index.name, Target::Sequence, index.span, true)?;
            index.imports
        } else {
            let parsed = data::parse(&source).map_err(errors)?;
            if path == ROOT {
                codec::check_format(&parsed.declarations)
                    .map_err(|e| vec![diagnostic(path, &source, Code::Type, e)])?;
            }
            let single = parsed.declarations.len() == 1;
            for decl in parsed.declarations {
                let data::Kind::Record(k, _) = &decl.value.kind else {
                    unreachable!()
                };
                let kind = codec::declaration(k).ok_or_else(|| {
                    fail(Code::Type, decl.span, format!("Unknown declaration '{k}'"))
                })?;
                let key = reserve(decl.name, kind, decl.span, single)?;
                self.values.insert(key, decl.value);
            }
            parsed.imports
        };
        self.session.saved.insert(path.into(), doc.capture(false));
        self.session.documents[id.0] = doc;
        let mut seen = BTreeSet::new();
        let mut aliases = BTreeSet::new();
        for imp in imports {
            if !valid_name(&imp.alias) || !aliases.insert(imp.alias.clone()) {
                return Err(fail(
                    Code::Import,
                    imp.span,
                    format!("Invalid or repeated alias '{}'", imp.alias),
                ));
            }
            let mut documents = vec![];
            let mut exposed = BTreeSet::new();
            for target in imp.paths {
                if !valid_path(&target)
                    || !target.ends_with(".donder")
                    || !seen.insert(target.clone())
                {
                    return Err(fail(
                        Code::Import,
                        imp.span,
                        format!("Invalid or repeated import <{target}>"),
                    ));
                }
                let target_id = self.visit(&target)?;
                for key in &self.session.documents[target_id.0].declarations {
                    let n = &self.session.project.names[key];
                    if !exposed.insert(n.clone()) {
                        return Err(fail(
                            Code::Import,
                            imp.span,
                            format!("Ambiguous name '{}.{n}'", imp.alias),
                        ));
                    }
                }
                documents.push(target_id)
            }
            self.session.documents[id.0].imports.push(Import {
                alias: imp.alias,
                documents,
            });
        }
        Ok(id)
    }
}

impl ProjectSession {
    fn admit(&mut self, id: Id, value: &data::Value) -> Result<(), Diagnostics> {
        let mut context = binding::Binding::new(self, id);
        let doc = &self.documents[self.owners[id.0].doc.0];
        let object = codec::decode(&mut context, value)
            .map_err(|e| vec![diagnostic(&doc.path, &doc.source, Code::Type, e)])?;
        if object.target() != self.owners[id.0].kind {
            return Err(vec![diagnostic(
                &doc.path,
                &doc.source,
                Code::Type,
                local(value.span, "Declaration changed kind"),
            )]);
        }
        let assets = context.assets;
        self.install(id, Arc::new(object), assets)
    }
    fn install(
        &mut self,
        id: Id,
        object: Arc<donder_model::data::Declaration>,
        assets: Vec<(String, Span)>,
    ) -> Result<(), Diagnostics> {
        let doc = &self.documents[self.owners[id.0].doc.0];
        self.warnings.extend(resources::inspect(
            &self.root,
            &doc.path,
            &doc.source,
            &assets,
        )?);
        self.assets.insert(id, assets);
        self.project.objects.insert(id, object);
        Ok(())
    }
    pub fn demand(&mut self, id: Id) -> Result<(), Diagnostics> {
        let Some(owner) = self.owner(id) else {
            return Err(vec![diagnostic(
                ROOT,
                "",
                Code::Name,
                local(Span::default(), "Unknown declaration"),
            )]);
        };
        let d = &self.documents[owner.0];
        if d.state != State::Deferred {
            return Ok(());
        }
        let mut values = data::parse(&d.source).map_err(|errors| {
            errors
                .into_iter()
                .map(|e| diagnostic(&d.path, &d.source, Code::Syntax, e))
                .collect::<Vec<_>>()
        })?;
        if values.declarations.len() != 1 || values.declarations[0].name != self.project.names[&id]
        {
            return Err(vec![diagnostic(
                &d.path,
                &d.source,
                Code::Type,
                local(Span::default(), "Deferred header disagrees with body"),
            )]);
        }
        let old = self.warnings.len();
        let value = values.declarations.pop().unwrap().value;
        let result = self.admit(id, &value).and_then(|()| {
            self.project
                .validate_object(id)
                .map_err(|p| self.validation(p))
        });
        if let Err(errors) = result {
            self.project.objects.remove(&id);
            self.assets.remove(&id);
            self.warnings.truncate(old);
            return Err(errors);
        }
        self.documents[owner.0].state = State::Data;
        Ok(())
    }
    pub fn check_all(&mut self) -> Result<(), Diagnostics> {
        let ids = self
            .documents
            .iter()
            .filter(|d| d.state == State::Deferred)
            .map(|d| d.declarations[0])
            .collect::<Vec<_>>();
        let mut errors = vec![];
        for id in ids {
            if let Err(mut diagnostics) = self.demand(id) {
                errors.append(&mut diagnostics)
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        self.project.validate().map_err(|p| self.validation(p))
    }
}
pub(super) fn read(
    root: PathBuf,
    previous: Option<&ProjectSession>,
    source: &dyn Fn(&str) -> std::io::Result<String>,
) -> Result<ProjectSession, Diagnostics> {
    let mut loader = Loader {
        session: ProjectSession {
            root,
            project: Project::new(Id(0)),
            documents: vec![Document::vacant(); previous.map_or(0, |s| s.documents.len())],
            owners: previous.map(|s| s.owners.clone()).unwrap_or_default(),
            paths: BTreeMap::new(),
            saved: BTreeMap::new(),
            retired: BTreeMap::new(),
            together: vec![],
            warnings: vec![],
            assets: BTreeMap::new(),
        },
        values: BTreeMap::new(),
        previous,
        reused: BTreeSet::new(),
        read: source,
    };
    loader.visit(ROOT)?;
    let mut s = loader.session;
    let projects = s
        .owners
        .iter()
        .enumerate()
        .filter(|(i, a)| a.kind == Target::Project && s.project.names.contains_key(&Id(*i)))
        .collect::<Vec<_>>();
    let [(i, a)] = projects.as_slice() else {
        return Err(vec![diagnostic(
            ROOT,
            "",
            Code::Type,
            local(Span::default(), "Expected exactly one Project"),
        )]);
    };
    if a.doc != DocumentId(0) {
        return Err(vec![diagnostic(
            ROOT,
            "",
            Code::Type,
            local(Span::default(), "Project must be in the root document"),
        )]);
    }
    let root = Id(*i);
    s.project.root = root;
    if let Some(old) = previous {
        let mut reusable = loader.reused.clone();
        reusable.retain(|id| s.documents[id.0].declarations == old.documents[id.0].declarations);
        // Fixture names are implicit dependencies of all clips and routes.
        let layout = old
            .owner(
                old.project
                    .settings()
                    .map_err(|e| old.validation(e))?
                    .layout
                    .id,
            )
            .unwrap();
        loop {
            let invalid: Vec<_> = reusable
                .iter()
                .copied()
                .filter(|id| {
                    let doc = &s.documents[id.0];
                    doc.imports
                        .iter()
                        .flat_map(|i| &i.documents)
                        .any(|d| !reusable.contains(d))
                        || (doc.declarations.iter().any(|key| {
                            matches!(
                                s.owners[key.0].kind,
                                Target::Sequence | Target::Console | Target::Project
                            )
                        }) && (!reusable.contains(&layout)
                            || !loader.reused.contains(&DocumentId(0))))
                })
                .collect();
            if invalid.is_empty() {
                break;
            }
            for d in invalid {
                reusable.remove(&d);
            }
        }
        for id in loader.reused {
            let doc = &s.documents[id.0];
            if doc.state != State::Data {
                continue;
            }
            if reusable.contains(&id) {
                for key in doc.declarations.clone() {
                    s.install(
                        key,
                        old.project.objects[&key].clone(),
                        old.assets[&key].clone(),
                    )?;
                }
            } else {
                let parsed = data::parse(&doc.source).map_err(|ds| {
                    ds.into_iter()
                        .map(|d| diagnostic(&doc.path, &doc.source, Code::Syntax, d))
                        .collect::<Vec<_>>()
                })?;
                for (&key, decl) in doc.declarations.iter().zip(parsed.declarations) {
                    loader.values.insert(key, decl.value);
                }
            }
        }
    }
    if let Some(value) = loader.values.remove(&root) {
        s.admit(root, &value)?
    }
    for (id, value) in loader.values {
        s.admit(id, &value)?
    }
    s.project.validate().map_err(|p| s.validation(p))?;
    Ok(s)
}
/// Capture reachable sources in stable import order. A large standalone
/// sequence can be checked later without reopening its file.
pub fn load(root: impl AsRef<Path>) -> Result<ProjectSession, Diagnostics> {
    let input = root.as_ref();
    let dir = if input.file_name() == Some(ROOT.as_ref()) {
        input.parent().unwrap_or(Path::new("."))
    } else {
        input
    };
    let dir = fs_err::canonicalize(dir).map_err(|e| {
        vec![diagnostic(
            ROOT,
            "",
            Code::Read,
            local(Span::default(), e.to_string()),
        )]
    })?;
    let mut s = read(dir.clone(), None, &|p| {
        let file = fs_err::canonicalize(dir.join(p))?;
        if !file.starts_with(&dir) {
            return Err(std::io::Error::other("Import escapes the project"));
        }
        fs_err::read_to_string(file)
    })?;
    orphans::warn(&mut s);
    Ok(s)
}
pub fn load_documents(files: &BTreeMap<String, String>) -> Result<ProjectSession, Diagnostics> {
    read_buffers(None, files)
}
impl ProjectSession {
    /// Recheck a complete buffer snapshot. The current session stays usable
    /// when a changed declaration or any dependent fails admission.
    pub fn recheck(&self, files: &BTreeMap<String, String>) -> Result<Self, Diagnostics> {
        read_buffers(Some(self), files)
    }
}
fn read_buffers(
    previous: Option<&ProjectSession>,
    files: &BTreeMap<String, String>,
) -> Result<ProjectSession, Diagnostics> {
    read(
        previous.map_or_else(PathBuf::new, |p| p.root.clone()),
        previous,
        &|p| {
            files.get(p).cloned().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("Missing document <{p}>"),
                )
            })
        },
    )
}

impl ProjectSession {
    /// Index the selected file and its newly reachable imports alongside the
    /// admitted graph. Existing objects and verbatim scripts stay untouched.
    pub fn including(&self, path: &str) -> Result<Self, Diagnostics> {
        let fail = |message: String| {
            vec![diagnostic(
                path,
                "",
                Code::Import,
                local(Span::default(), message),
            )]
        };
        if !valid_path(path)
            || !path.ends_with(".donder")
            || self.paths.contains_key(path)
            || self.retired.contains_key(path)
        {
            return Err(fail("Invalid or already included document".into()));
        }
        let mut loader = Loader {
            session: self.clone(),
            values: BTreeMap::new(),
            previous: None,
            reused: BTreeSet::new(),
            read: &|path| self.read_path(path),
        };
        loader
            .session
            .load_deferred()
            .map_err(|e| fail(e.to_string()))?;
        let id = loader.visit(path)?;
        let mut s = loader.session;
        let first = s.documents[id.0].declarations.first();
        let alias = first.map_or("documents", |key| orphans::group(s.owners[key.0].kind));
        s.ensure_import(DocumentId(0), id, alias)
            .map_err(|e| fail(e.to_string()))?;
        for (key, value) in loader.values {
            if s.owners[key.0].kind == Target::Project {
                return Err(fail("A project cannot include another project".into()));
            }
            s.admit(key, &value)?;
        }
        s.check_all()?;
        s.warnings.retain(|w| {
            w.code != Code::UnreachableDocument
                || !w.related.iter().any(|(p, _)| s.paths.contains_key(p))
        });
        Ok(s)
    }
}

/// Re-admit an initially invalid project using the editor's captured disk
/// baseline for every repair. A new external write invalidates the repair.
pub fn recover(
    root: &Path,
    edits: &BTreeMap<String, (Option<String>, String)>,
) -> Result<ProjectSession, Diagnostics> {
    let fail = |path: &str, msg: String| {
        vec![diagnostic(
            path,
            "",
            Code::Read,
            local(Span::default(), msg),
        )]
    };
    let dir = fs_err::canonicalize(root).map_err(|e| fail(ROOT, e.to_string()))?;
    let mut s = read(dir.clone(), None, &|path| {
        if let Some((_, text)) = edits.get(path) {
            return Ok(text.clone());
        }
        let file = fs_err::canonicalize(dir.join(path))?;
        if !file.starts_with(&dir) {
            return Err(std::io::Error::other("Import escapes the project"));
        }
        fs_err::read_to_string(file)
    })?;
    let mut changed = Vec::new();
    for (path, (before, text)) in edits {
        let Some(id) = s.document_id(path) else {
            continue;
        };
        let disk = s.disk_text(path).map_err(|e| fail(path, e.to_string()))?;
        if &disk != before {
            return Err(fail(
                path,
                "Changed on disk while repairing the document".into(),
            ));
        }
        if before.as_deref() == Some(text.as_str()) {
            continue;
        }
        if s.documents[id.0].state == State::Deferred {
            s.demand(s.documents[id.0].declarations[0])?
        }
        if let Some(bytes) = before {
            s.saved.insert(
                path.clone(),
                Capture {
                    created: false,
                    bytes: Arc::from(bytes.as_str()),
                    revision: fresh_revision(),
                },
            );
        } else {
            s.saved.remove(path);
        }
        s.documents[id.0].mark_dirty();
        changed.push(id);
    }
    s.couple(changed);
    orphans::warn(&mut s);
    Ok(s)
}
