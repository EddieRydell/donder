//! Clipboard text is an external Sequence with its own import scope.
//! Never register it in the project, or resolve its private IDs by number.
use super::*;
use donder_model::{
    data::{
        Binding, ClipContent, Declaration, Duration, Link, MemberRef, Name, Node, Placement,
        Sequence,
    },
    edit::{references, remap},
};

fn invalid(message: impl Into<String>) -> SaveError {
    SaveError::Invalid(message.into())
}

fn place(placement: &Placement) -> Result<(Duration, Duration), SaveError> {
    match placement {
        Placement::Timed { start, duration } => Ok((*start, *duration)),
        _ => Err(invalid("Clipboard clips require timed placements")),
    }
}

impl ProjectSession {
    fn sequence(&self, id: Id) -> Result<&Sequence, SaveError> {
        match self.project.get(id) {
            Ok(Declaration::Sequence(s)) => Ok(s),
            _ => Err(invalid("Expected a loaded sequence")),
        }
    }

    pub fn export_clipboard(
        &self,
        id: Id,
        clips: &[String],
        marks: &[(String, usize)],
    ) -> Result<String, SaveError> {
        if clips.is_empty() && marks.is_empty() {
            return Err(invalid("Empty clipboard selection"));
        }
        let mut seq = self.sequence(id)?.clone();
        let keep = clips.iter().map(String::as_str).collect::<BTreeSet<_>>();
        seq.clips.retain(|c| keep.contains(c.name.0.as_str()));
        if seq.clips.len() != clips.len() {
            return Err(invalid("Unknown or repeated clip"));
        }
        let selected = |b: &donder_model::data::Bound| match &b.binding {
            Binding::ClipParam { clip, .. } => clip.name().is_some_and(|n| keep.contains(n)),
            Binding::NodeParam { .. } => true,
        };
        for clip in &mut seq.clips {
            if let ClipContent::Automation { bindings, .. } = &clip.content
                && !bindings.iter().all(selected)
                && let ClipContent::Automation { bindings, .. } = &mut Arc::make_mut(clip).content
            {
                bindings.retain(selected);
            }
        }
        let mut selection = marks
            .iter()
            .map(|(n, i)| (n.as_str(), *i))
            .collect::<BTreeSet<_>>();
        if selection.len() != marks.len() {
            return Err(invalid("Repeated mark"));
        }
        for group in &mut seq.marks {
            let mut index = 0;
            group.times.retain(|_| {
                index += 1;
                selection.remove(&(group.name.0.as_str(), index - 1))
            });
        }
        if !selection.is_empty() {
            return Err(invalid("Unknown mark"));
        }
        let declaration = Declaration::Sequence(seq);
        let mut imports = Vec::new();
        let mut docs = BTreeSet::new();
        for r in references(id, &declaration) {
            if r.link.member.is_some() {
                continue;
            }
            let doc = self
                .owner(r.link.id)
                .ok_or_else(|| invalid("Missing clipboard declaration"))?;
            if docs.insert(doc) {
                let alias = format!("source_{}", imports.len() + 1);
                imports.push(Import {
                    alias,
                    documents: vec![doc],
                });
            }
        }
        let cx = binding::Binding::clipboard(self, id, &imports);
        let value = codec::encode(&cx, &declaration).map_err(invalid)?;
        let imports = imports
            .into_iter()
            .map(|i| data::Import {
                alias: i.alias,
                paths: i
                    .documents
                    .into_iter()
                    .map(|d| self.documents[d.0].path.clone())
                    .collect(),
                span: Span::default(),
            })
            .collect();
        Ok(data::print(&data::Document {
            imports,
            declarations: vec![data::Declaration {
                name: "clipboard".into(),
                value,
                span: Span::default(),
            }],
        }))
    }

    fn read_clipboard(&self, id: Id, text: &str) -> Result<Declaration, SaveError> {
        let doc = data::parse(text).map_err(|errors| {
            invalid(
                errors
                    .into_iter()
                    .map(|e| e.message)
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        })?;
        let [entry] = doc.declarations.as_slice() else {
            return Err(invalid("Expected one Sequence clipboard"));
        };
        if entry.name != "clipboard" {
            return Err(invalid("Expected Sequence clipboard"));
        }
        let mut imports = Vec::new();
        let mut aliases = BTreeSet::new();
        let mut seen = BTreeSet::new();
        for imp in doc.imports {
            if !valid_name(&imp.alias) || !aliases.insert(imp.alias.clone()) {
                return Err(invalid("Invalid or repeated clipboard alias"));
            }
            let mut documents = Vec::new();
            let mut exposed = BTreeSet::new();
            for path in imp.paths {
                let key = self.document_id(&path).ok_or_else(|| {
                    invalid(format!("No imported document <{path}> in this project"))
                })?;
                if !seen.insert(key) {
                    return Err(invalid("Repeated clipboard import"));
                }
                for k in &self.documents[key.0].declarations {
                    if !exposed.insert(&self.project.names[k]) {
                        return Err(invalid("Ambiguous clipboard alias"));
                    }
                }
                documents.push(key);
            }
            imports.push(Import {
                alias: imp.alias,
                documents,
            });
        }
        let mut cx = binding::Binding::clipboard(self, id, &imports);
        let d = codec::decode(&mut cx, &entry.value).map_err(|e| invalid(e.message))?;
        if !matches!(d, Declaration::Sequence(_)) || cx.assets.iter().any(|(p, _)| !valid_path(p)) {
            return Err(invalid(
                "Expected a Sequence clipboard with project-relative assets",
            ));
        }
        Ok(d)
    }

    /// Source lane order for placing copied clips onto a destination layout.
    pub fn clipboard_targets(&self, id: Id, text: &str) -> Result<Vec<String>, SaveError> {
        let Declaration::Sequence(src) = self.read_clipboard(id, text)? else {
            return Err(invalid("Expected a sequence clipboard"));
        };
        let mut names = Vec::new();
        for clip in src.clips {
            let name = clip
                .target
                .name()
                .ok_or_else(|| invalid("Missing clipboard target"))?;
            if !names.iter().any(|n| n == name) {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    /// Paste at the earliest selected time, preserving all other offsets.
    /// Target pairs map source names onto the destination layout. Supplying
    /// no pairs keeps each target by its original name.
    pub fn paste_clipboard(
        &mut self,
        id: Id,
        text: &str,
        at: Duration,
        targets: &[(String, String)],
    ) -> Result<Vec<String>, SaveError> {
        self.demand(id).map_err(edit::problems)?;
        let mut value = self.read_clipboard(id, text)?;
        let mut dst = self.sequence(id)?.clone();
        let mut names = BTreeMap::new();
        let mut used = dst
            .clips
            .iter()
            .map(|c| c.name.0.clone())
            .collect::<BTreeSet<_>>();
        let Declaration::Sequence(src) = &value else {
            unreachable!()
        };
        for c in &src.clips {
            let from = &c.name.0;
            let mut name = from.clone();
            let mut n = 1;
            while !used.insert(name.clone()) {
                n += 1;
                name = format!("{from}_{n}");
            }
            if names.insert(from.clone(), name).is_some() {
                return Err(invalid("Duplicate clipboard clip"));
            }
        }
        let mapping = targets
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<BTreeMap<_, _>>();
        if mapping.len() != targets.len() {
            return Err(invalid("Repeated source target"));
        }
        remap(id, &mut value, |r| {
            let name = r.link.name()?;
            let dest = match r.kind {
                Target::Fixture => mapping.get(name)?.to_string(),
                Target::Clip => names.get(name)?.clone(),
                _ => return None,
            };
            Some(Link {
                id: r.link.id,
                member: Some(MemberRef::Name(dest)),
            })
        });
        let Declaration::Sequence(mut src) = value else {
            unreachable!()
        };
        let mut origin = src
            .marks
            .iter()
            .flat_map(|g| g.times.iter().map(|t| t.0))
            .min();
        for c in &mut src.clips {
            let c = Arc::make_mut(c);
            let start = place(&c.placement)?.0;
            origin = Some(origin.map_or(start, |x| x.min(start)));
            c.name = Name(names[&c.name.0].clone());
        }
        let origin = origin.ok_or_else(|| invalid("No clips or marks in clipboard"))?;
        let shift = |t: Duration| {
            at.0.checked_add(t.0 - origin.0)
                .map(Duration)
                .ok_or_else(|| invalid("Clipboard time overflow"))
        };
        // Validate the copied sequence and its imports in isolation. Local
        // links already use the destination ID; the original Arc is restored
        // after checking, including on a rejected clipboard.
        self.validate_paste(id, &src)?;
        let mut pasted = Vec::new();
        for mut clip in src.clips {
            let c = Arc::make_mut(&mut clip);
            let (start, duration) = place(&c.placement)?;
            let start = shift(start)?;
            if start
                .0
                .checked_add(duration.0)
                .is_none_or(|end| end > dst.duration.0)
            {
                return Err(invalid("Pasted clip exceeds sequence duration"));
            }
            c.placement = Placement::Timed { start, duration };
            if let ClipContent::Automation { bindings, .. } = &mut c.content {
                bindings.retain(|bound|{
                    let Binding::NodeParam{node,..}=&bound.binding else {return true;};
                    dst.graph.nodes.iter().any(|n|matches!(n, Node::OperatorNode{name,..} if node.name()==Some(name.0.as_str()))) &&
                    !dst.clips.iter().any(|existing|{
                        let ClipContent::Automation{bindings,..}=&existing.content else{return false;};
                        let Placement::Timed{start:t,duration:len}=existing.placement else{return false;};
                        t.0<start.0+duration.0 && start.0<t.0.saturating_add(len.0) &&
                            bindings.iter().any(|b|b.binding==bound.binding)
                    })
                });
            }
            pasted.push(c.name.0.clone());
            dst.clips.push(clip);
        }
        for g in src.marks.into_iter().filter(|g| !g.times.is_empty()) {
            let group = dst
                .marks
                .iter_mut()
                .find(|m| m.name == g.name)
                .ok_or_else(|| invalid(format!("Missing mark collection '{}'", g.name.0)))?;
            for mut time in g.times {
                time.0 = shift(time.0)?;
                if time
                    .0
                    .0
                    .checked_add(time.1.0)
                    .is_none_or(|end| end > dst.duration.0)
                {
                    return Err(invalid("Pasted mark exceeds sequence duration"));
                }
                group.times.push(time);
            }
        }
        self.validate_paste(id, &dst)?;
        self.project
            .objects
            .insert(id, Arc::new(Declaration::Sequence(dst)));
        self.sync_imports(id)?;
        self.mark_dirty(id)?;
        Ok(pasted)
    }

    fn validate_paste(&mut self, id: Id, s: &Sequence) -> Result<(), SaveError> {
        let original = self
            .project
            .objects
            .insert(id, Arc::new(Declaration::Sequence(s.clone())))
            .expect("loaded sequence");
        let checked = self.project.validate_object(id);
        self.project.objects.insert(id, original);
        checked.map_err(|p| invalid(p.message))
    }
}
