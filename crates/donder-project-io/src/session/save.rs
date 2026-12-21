use super::*;
#[derive(Debug)]
pub enum SaveError {
    Unloaded(String),
    Invalid(String),
    Rejected(Box<donder_model::edit::Rejection>),
    Write(PathBuf, std::io::Error),
}
impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unloaded(path) => write!(f, "Load {path} before saving it"),
            Self::Rejected(error) => f.write_str(&error.message),
            Self::Invalid(message) => f.write_str(message),
            Self::Write(path, e) => write!(f, "{} ({e})", path.display()),
        }
    }
}
impl std::error::Error for SaveError {}
impl ProjectSession {
    pub(super) fn preflight(&self) -> Result<(), SaveError> {
        let mut seen = BTreeSet::new();
        let mut pending = vec![DocumentId(0)];
        let mut reachable = BTreeSet::new();
        while let Some(doc) = pending.pop() {
            if !reachable.insert(doc) {
                continue;
            }
            let d = self
                .document(doc)
                .ok_or_else(|| SaveError::Invalid("Unknown document".into()))?;
            if self.paths.get(&d.path) != Some(&doc) || !valid_path(&d.path) {
                return Err(SaveError::Invalid(d.path.clone()));
            }
            let mut names = BTreeSet::new();
            for &id in &d.declarations {
                if self.owner(id) != Some(doc)
                    || !seen.insert(id)
                    || self
                        .project
                        .names
                        .get(&id)
                        .is_none_or(|name| !names.insert(name))
                    || (d.state != State::Deferred
                        && self.project.target(id) != Some(self.owners[id.0].kind))
                {
                    return Err(SaveError::Invalid(format!(
                        "Invalid ownership in {}",
                        d.path
                    )));
                }
            }
            for import in &d.imports {
                pending.extend_from_slice(&import.documents);
                let mut exported = BTreeSet::new();
                for id in &import.documents {
                    let target = self
                        .document(*id)
                        .ok_or_else(|| SaveError::Invalid("Unknown import".into()))?;
                    for key in &target.declarations {
                        if !exported.insert(
                            self.project
                                .names
                                .get(key)
                                .ok_or_else(|| SaveError::Invalid("Missing name".into()))?,
                        ) {
                            return Err(SaveError::Invalid(format!(
                                "Ambiguous import '{}'",
                                import.alias
                            )));
                        }
                    }
                }
            }
        }
        if seen.len() != self.project.names.len()
            || self.paths.len() != reachable.len()
            || self
                .project
                .objects
                .keys()
                .chain(self.project.scripts.keys())
                .any(|id| !seen.contains(id))
        {
            return Err(SaveError::Invalid(
                "Unowned declaration or inaccessible document".into(),
            ));
        }
        for &owner in self.project.objects.keys() {
            use codec::Context;
            let binding = binding::Binding::new(self, owner);
            for r in self.project.references(owner) {
                if r.link.member.is_none() || r.kind == Target::Control {
                    binding.spell(r.kind, &r.link).map_err(SaveError::Invalid)?;
                }
            }
        }
        self.project
            .validate()
            .map_err(|p| SaveError::Invalid(p.message))
    }
    pub(super) fn print(&self, d: &Document) -> Result<String, SaveError> {
        self.print_indexed(d, |_, _| {})
    }
    fn print_indexed(
        &self,
        d: &Document,
        mut record: impl FnMut(Id, Vec<(String, Span)>),
    ) -> Result<String, SaveError> {
        match d.state {
            State::Deferred => return Err(SaveError::Unloaded(d.path.clone())),
            State::Script => return Ok(d.source.to_string()),
            State::Data => {}
        }
        let imports = d
            .imports
            .iter()
            .map(|i| data::Import {
                alias: i.alias.clone(),
                paths: i
                    .documents
                    .iter()
                    .map(|id| self.documents[id.0].path.clone())
                    .collect(),
                span: Span::default(),
            })
            .collect();
        let declarations = d
            .declarations
            .iter()
            .map(|&id| {
                let cx = binding::Binding::new(self, id);
                let value = codec::encode(
                    &cx,
                    self.project
                        .get(id)
                        .map_err(|e| SaveError::Invalid(e.message))?,
                )
                .map_err(SaveError::Invalid)?;
                Ok(data::Declaration {
                    name: self.project.names[&id].clone(),
                    value,
                    span: Span::default(),
                })
            })
            .collect::<Result<_, SaveError>>()?;
        Ok(data::print_indexed(
            &data::Document {
                imports,
                declarations,
            },
            |index, assets| record(d.declarations[index], assets),
        ))
    }
    #[cfg(test)]
    pub(crate) fn encode_document(&self, id: DocumentId) -> Result<String, SaveError> {
        self.preflight()?;
        self.print(
            self.document(id)
                .ok_or_else(|| SaveError::Invalid("Unknown document".into()))?,
        )
    }
    pub fn mark_dirty(&mut self, id: Id) -> Result<(), SaveError> {
        let doc = self
            .owner(id)
            .ok_or_else(|| SaveError::Invalid("Unknown declaration".into()))?;
        let d = &mut self.documents[doc.0];
        if d.state == State::Deferred {
            return Err(SaveError::Unloaded(d.path.clone()));
        }
        d.changed();
        self.refresh_media(doc)
    }
    /// Move ownership in memory. References use document identities, so
    /// only the moved file and its direct importers acquire new spellings.
    pub fn move_document(&mut self, id: DocumentId, path: String) -> Result<(), SaveError> {
        let doc = self
            .document(id)
            .ok_or_else(|| SaveError::Invalid("Unknown document".into()))?;
        if id == DocumentId(0) || path.ends_with(".data.donder") == (doc.state == State::Script) {
            return Err(SaveError::Invalid(format!("Invalid destination <{path}>")));
        }
        self.available(&path)?;
        self.load_deferred()?;
        let before = std::mem::replace(&mut self.documents[id.0].path, path.clone());
        self.paths.remove(&before);
        self.paths.insert(path.clone(), id);
        for d in &mut self.warnings {
            if d.path == before {
                d.path = path.clone();
            }
        }
        if self.saved.contains_key(&before) {
            self.retired.insert(before, id);
        }
        let mut dirty = BTreeSet::from([id]);
        for (i, d) in self.documents.iter_mut().enumerate() {
            if i == id.0 || d.imports.iter().any(|i| i.documents.contains(&id)) {
                d.changed();
                dirty.insert(DocumentId(i));
            }
        }
        self.couple(dirty);
        Ok(())
    }

    /// Reconcile a historical candidate with a newer save of this project.
    /// The historical contents and declaration identities are left intact.
    pub fn rebase_saved(&mut self, latest: &Self) -> Result<(), SaveError> {
        if self.root != latest.root {
            return Err(SaveError::Invalid("Different project roots".into()));
        }
        self.retired
            .retain(|path, _| latest.saved.contains_key(path));
        let mut changed = BTreeSet::new();
        for (path, disk) in &latest.saved {
            if disk.created
                && !self.saved.contains_key(path)
                && !self.paths.contains_key(path)
                && let Some(&id) = latest.paths.get(path).or_else(|| latest.retired.get(path))
            {
                self.retired.insert(path.clone(), id);
                changed.insert(id);
            }
        }
        // Never reuse an ID still present in a newer undo/redo snapshot.
        if self.documents.len() < latest.documents.len() {
            self.documents
                .resize_with(latest.documents.len(), Document::vacant);
        }
        if self.owners.len() < latest.owners.len() {
            self.owners
                .extend_from_slice(&latest.owners[self.owners.len()..]);
        }
        for i in 0..self.documents.len() {
            let id = DocumentId(i);
            let Some(d) = self.document(id) else {
                continue;
            };
            let prior = self.saved.get(&d.path);
            let saved = latest.saved.get(&d.path);
            let dirty = saved.is_none_or(|s| d.revision != s.revision);
            if dirty
                && prior
                    .zip(saved)
                    .is_none_or(|(p, s)| p.revision != s.revision)
            {
                changed.insert(id);
            }
            let d = &mut self.documents[i];
            d.dirty = dirty;
            if !dirty && let Some(capture) = saved {
                let update = d.source != capture.bytes
                    && latest.document(id).is_some_and(|other| {
                        other.revision == capture.revision && other.declarations == d.declarations
                    });
                d.source = capture.bytes.clone();
                d.source_current = true;
                if update {
                    for key in &d.declarations {
                        if let Some(assets) = latest.assets.get(key) {
                            self.assets.insert(*key, assets.clone());
                            self.owners[key.0].span = latest.owners[key.0].span;
                        }
                    }
                    let warnings = latest
                        .warnings
                        .iter()
                        .filter(|warning| {
                            warning.path == d.path && warning.code == Code::MissingAsset
                        })
                        .cloned()
                        .collect();
                    self.media_warnings(id, warnings);
                }
            }
        }
        self.couple(changed);
        self.saved.clone_from(&latest.saved);
        Ok(())
    }

    pub fn save(&mut self) -> Result<Vec<String>, SaveError> {
        let all = (0..self.documents.len())
            .map(DocumentId)
            .collect::<Vec<_>>();
        self.save_subset(&all)
    }

    fn verify_disk(&self, path: &str) -> Result<(), SaveError> {
        if !self.unchanged(path)? {
            return Err(SaveError::Invalid(format!("External changes to <{path}>")));
        }
        Ok(())
    }

    /// Preflight before any writes. Refuse a partial structural edit instead
    /// of silently saving dirty files outside the requested set. A failed
    /// write leaves that file and any unfinished retirements pending.
    pub fn save_subset(&mut self, ids: &[DocumentId]) -> Result<Vec<String>, SaveError> {
        if self.root.as_os_str().is_empty() {
            return Err(SaveError::Invalid("No project directory".into()));
        }
        self.preflight()?;
        let selected = ids.iter().copied().collect::<BTreeSet<_>>();
        if selected.iter().any(|id| id.0 >= self.documents.len()) {
            return Err(SaveError::Invalid("Unknown document".into()));
        }
        let mut dirty = self
            .documents()
            .filter(|(_, d)| d.dirty)
            .map(|(id, _)| id)
            .collect::<BTreeSet<_>>();
        dirty.extend(self.retired.values());
        for group in &self.together {
            if group.intersection(&dirty).any(|id| selected.contains(id))
                && group.intersection(&dirty).any(|id| !selected.contains(id))
            {
                return Err(SaveError::Invalid(
                    "Save linked document changes together".into(),
                ));
            }
        }
        let mut pending = Vec::new();
        for id in &selected {
            if let Some(d) = self.document(*id)
                && d.dirty
            {
                self.verify_disk(&d.path)?;
                let mut index = BTreeMap::new();
                let text = self.print_indexed(d, |key, entries| {
                    index.insert(key, entries);
                })?;
                let warnings =
                    resources::inspect(&self.root, &d.path, &text, index.values().flatten())
                        .map_err(edit::problems)?;
                pending.push((*id, text, index, warnings));
            }
        }
        let retired = self
            .retired
            .iter()
            .filter(|(_, id)| selected.contains(id))
            .map(|(p, _)| p.clone())
            .collect::<Vec<_>>();
        for path in &retired {
            self.verify_disk(path)?;
        }
        // New paths first, then updated references, then retire old paths.
        pending.sort_by_key(|(id, ..)| {
            (
                self.saved.contains_key(&self.documents[id.0].path),
                id.0 == 0,
            )
        });
        let mut written = vec![];
        for (id, text, index, warnings) in pending {
            let path = self.documents[id.0].path.clone();
            self.verify_disk(&path)?;
            write_file(
                &self.root,
                &path,
                text.as_bytes(),
                self.saved.contains_key(&path),
            )?;
            self.media_warnings(id, warnings);
            self.assets.extend(index);
            let d = &mut self.documents[id.0];
            if d.source() != text {
                for key in &d.declarations {
                    self.owners[key.0].span = Span::default();
                }
            }
            d.source = Arc::from(text);
            d.source_current = true;
            d.dirty = false;
            let created = self.saved.get(&path).is_none_or(|prior| prior.created);
            self.saved.insert(path.clone(), d.capture(created));
            written.push(path);
        }
        for path in retired {
            self.verify_disk(&path)?;
            let old = self.root.join(&path);
            fs_err::remove_file(&old).map_err(|e| SaveError::Write(old, e))?;
            self.saved.remove(&path);
            self.retired.remove(&path);
        }
        self.together.retain(|group| group.is_disjoint(&selected));
        Ok(written)
    }
}
pub(crate) fn write_file(
    root: &Path,
    path: &str,
    bytes: &[u8],
    replace: bool,
) -> Result<(), SaveError> {
    use std::io::Write;
    let dest = root.join(path);
    let write = || -> std::io::Result<()> {
        let parent = dest
            .parent()
            .ok_or_else(|| std::io::Error::other("Missing parent directory"))?;
        let ancestor = parent
            .ancestors()
            .find(|p| p.exists())
            .ok_or_else(|| std::io::Error::other("Missing project root"))?;
        if !fs_err::canonicalize(ancestor)?.starts_with(root) {
            return Err(std::io::Error::other(
                "Invalid destination outside the project",
            ));
        }
        fs_err::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        if replace {
            tmp.persist(&dest)
        } else {
            tmp.persist_noclobber(&dest)
        }
        .map_err(|e| e.error)?;
        Ok(())
    };
    write().map_err(|e| SaveError::Write(dest, e))
}
pub fn encode(session: &ProjectSession) -> Result<BTreeMap<String, String>, SaveError> {
    session.preflight()?;
    session
        .documents()
        .map(|(_, d)| Ok((d.path.clone(), session.print(d)?)))
        .collect()
}
