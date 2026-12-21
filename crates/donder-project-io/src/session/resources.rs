//! Project-relative resource paths are values, including nested options
//! and arrays. Rewriting an address never copies unrelated clip bodies.
use super::*;
use donder_model::data as d;

fn under(path: &str, from: &str) -> bool {
    path == from || path.strip_prefix(from).is_some_and(|s| s.starts_with('/'))
}

fn map_values(
    params: &d::Params,
    apply: &mut impl FnMut(&d::Path) -> Option<d::Path>,
) -> Option<d::Params> {
    let mut out = None;
    for (i, (_, value)) in params.iter().enumerate() {
        if let Some(mapped) = map_value(value, apply) {
            out.get_or_insert_with(|| params.clone())[i].1 = mapped;
        }
    }
    out
}
fn map_value(
    value: &d::Value,
    apply: &mut impl FnMut(&d::Path) -> Option<d::Path>,
) -> Option<d::Value> {
    use d::Value::*;
    match value {
        Font(f) => Some(Font(d::Font {
            file: apply(&f.file)?,
            height: f.height,
        })),
        Image(i) => Some(Image(d::Image {
            file: apply(&i.file)?,
            size: i.size,
        })),
        Option(name, args) => map_values(args, apply).map(|p| Option(name.clone(), p)),
        Array(items) => {
            let mut out = std::option::Option::None;
            for (i, item) in items.iter().enumerate() {
                if let Some(new) = map_value(item, apply) {
                    out.get_or_insert_with(|| items.clone())[i] = new;
                }
            }
            out.map(Array)
        }
        _ => std::option::Option::None,
    }
}

struct Replacement {
    audio: Option<d::Path>,
    clip_values: Vec<(usize, d::Params)>,
    node_values: Vec<(usize, d::Params)>,
}

// A read-only visit returns no changes, keeping all accepted objects shared.
fn visit(
    object: &d::Declaration,
    mut replace: impl FnMut(&d::Path) -> Option<d::Path>,
) -> Option<Replacement> {
    let (audio, clips, graph) = match object {
        d::Declaration::Sequence(s) => {
            (s.audio.as_ref().and_then(&mut replace), &s.clips, &s.graph)
        }
        d::Declaration::Console(c) => (None, &c.clips, &c.graph),
        _ => return None,
    };
    let clip_values = clips
        .iter()
        .enumerate()
        .filter_map(|(i, c)| {
            let d::ClipContent::Effect { params, .. } = &c.content else {
                return None;
            };
            Some((i, map_values(params, &mut replace)?))
        })
        .collect::<Vec<_>>();
    let node_values = graph
        .nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            let d::Node::OperatorNode { params, .. } = n else {
                return None;
            };
            Some((i, map_values(params, &mut replace)?))
        })
        .collect::<Vec<_>>();
    if audio.is_none() && clip_values.is_empty() && node_values.is_empty() {
        return None;
    }
    Some(Replacement {
        audio,
        clip_values,
        node_values,
    })
}
impl Replacement {
    fn apply(self, object: &mut d::Declaration) {
        let Self {
            audio,
            clip_values,
            node_values,
        } = self;
        let (clips, graph) = match object {
            d::Declaration::Sequence(s) => {
                if let Some(audio) = audio {
                    s.audio = Some(audio)
                }
                (&mut s.clips, &mut s.graph)
            }
            d::Declaration::Console(c) => (&mut c.clips, &mut c.graph),
            _ => unreachable!(),
        };
        for (i, p) in clip_values {
            if let d::ClipContent::Effect { params, .. } = &mut Arc::make_mut(&mut clips[i]).content
            {
                *params = p
            }
        }
        for (i, p) in node_values {
            if let d::Node::OperatorNode { params, .. } = &mut graph.nodes[i] {
                *params = p
            }
        }
    }
}

fn check_path(root: &Path, path: &str) -> Result<bool, String> {
    if !valid_path(path) {
        return Err("Expected a project-relative asset path".into());
    }
    if root.as_os_str().is_empty() {
        return Ok(true);
    }
    match fs_err::canonicalize(root.join(path)) {
        Ok(file) if file.starts_with(root) => Ok(file.is_file()),
        Ok(_) => Err(format!("Asset <{path}> escapes project")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

pub(super) fn inspect<'a>(
    root: &Path,
    document: &str,
    source: &str,
    entries: impl IntoIterator<Item = &'a (String, Span)>,
) -> Result<Diagnostics, Diagnostics> {
    let mut warnings = Vec::new();
    let mut known = BTreeMap::new();
    for (path, span) in entries {
        let exists = known.entry(path).or_insert_with(|| check_path(root, path));
        if !*exists.as_ref().map_err(|message| {
            vec![diagnostic(
                document,
                source,
                Code::Type,
                local(*span, message),
            )]
        })? {
            let mut issue = diagnostic(
                document,
                source,
                Code::MissingAsset,
                local(*span, format!("Missing asset <{path}>")),
            );
            issue.severity = Severity::Warning;
            warnings.push(issue);
        }
    }
    Ok(warnings)
}

impl ProjectSession {
    pub(super) fn media_warnings(&mut self, doc: DocumentId, warnings: Diagnostics) {
        let path = &self.documents[doc.0].path;
        self.warnings
            .retain(|d| d.code != Code::MissingAsset || d.path != *path);
        self.warnings.extend(warnings);
    }
    // GUI changes have no source span until serialized. Reuse an existing
    // field location if possible, otherwise report against its declaration.
    pub(super) fn refresh_media(&mut self, doc: DocumentId) -> Result<(), SaveError> {
        let document = &self.documents[doc.0];
        if document.state != State::Data {
            return Ok(());
        }
        let mut pending = Vec::new();
        for &id in &document.declarations {
            let Some(object) = self.project.objects.get(&id) else {
                continue;
            };
            let mut prior = BTreeMap::<_, Vec<_>>::new();
            for (path, span) in self
                .assets
                .remove(&id)
                .unwrap_or_default()
                .into_iter()
                .rev()
            {
                prior.entry(path).or_default().push(span);
            }
            let mut entries = Vec::new();
            visit(object, |p| {
                let span = prior
                    .get_mut(&p.0)
                    .and_then(Vec::pop)
                    .unwrap_or(self.owners[id.0].span);
                entries.push((p.0.clone(), span));
                None
            });
            pending.extend(
                inspect(&self.root, &document.path, &document.source, &entries)
                    .map_err(edit::problems)?,
            );
            self.assets.insert(id, entries);
        }
        self.media_warnings(doc, pending);
        Ok(())
    }
    pub fn remap_assets(&mut self, from: &str, to: &str) -> Result<Vec<String>, SaveError> {
        if !valid_path(from) || !valid_path(to) {
            return Err(SaveError::Invalid("Invalid resource path".into()));
        }
        self.load_deferred()?;
        let mut paths = BTreeSet::new();
        let mut replace = |path: &d::Path| {
            if !under(&path.0, from) {
                return None;
            }
            paths.insert(path.0.clone());
            Some(d::Path(format!("{}{}", to, &path.0[from.len()..])))
        };
        let mut changed = vec![];
        for (&id, object) in &mut self.project.objects {
            if let Some(replacements) = visit(object, &mut replace) {
                replacements.apply(Arc::make_mut(object));
                changed.push(id);
            }
        }
        for id in changed {
            self.mark_dirty(id)?;
        }
        Ok(paths.into_iter().collect())
    }
}
