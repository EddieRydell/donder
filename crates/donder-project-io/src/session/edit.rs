//! Typed operations mutate one unpublished candidate. The caller discards it
//! on rejection, or when a proposed repair is declined.
use super::*;
use donder_model::{
    data::Declaration,
    edit::{Changes, Edit, Item, Member, Site},
};

fn invalid(msg: impl Into<String>) -> SaveError {
    SaveError::Invalid(msg.into())
}

pub(super) fn problems(ds: Diagnostics) -> SaveError {
    invalid(
        ds.into_iter()
            .map(|d| format!("{}: {}", d.path, d.message))
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

impl ProjectSession {
    pub fn find_address(&self, path: &str, name: &str) -> Option<Id> {
        let d = self.document(self.document_id(path)?)?;
        d.declarations
            .iter()
            .copied()
            .find(|k| self.project.names[k] == name)
    }

    pub fn search(&self, query: &str) -> Vec<Id> {
        let q = query.to_lowercase();
        self.documents()
            .flat_map(|(_, d)| {
                let path = d.path.to_lowercase().contains(&q);
                d.declarations.iter().copied().filter({
                    let q = &q;
                    move |k| path || self.project.names[k].to_lowercase().contains(q)
                })
            })
            .collect()
    }

    pub(super) fn available(&self, path: &str) -> Result<(), SaveError> {
        if !valid_path(path)
            || !path.ends_with(".donder")
            || self.paths.contains_key(path)
            || self.retired.contains_key(path)
            || (!self.root.as_os_str().is_empty()
                && self
                    .root
                    .join(path)
                    .try_exists()
                    .map_err(|e| SaveError::Write(self.root.join(path), e))?)
        {
            return Err(invalid(format!("Invalid or occupied destination <{path}>")));
        }
        Ok(())
    }

    /// Reserve a document in the candidate. Data is populated through reserve
    /// and apply, scripts through working text. Root imports make it reachable.
    pub fn create_document(&mut self, path: String) -> Result<DocumentId, SaveError> {
        self.available(&path)?;
        self.load_deferred()?;
        let id = DocumentId(self.documents.len());
        let script = !path.ends_with(".data.donder");
        let base = if script {
            "scripts"
        } else {
            path.split('/')
                .next()
                .filter(|s| valid_name(s))
                .unwrap_or("documents")
        };
        self.documents.push(Document {
            path: path.clone(),
            dirty: true,
            state: if script { State::Script } else { State::Data },
            ..Document::vacant()
        });
        self.paths.insert(path.clone(), id);
        self.ensure_import(DocumentId(0), id, base)?;
        self.couple([DocumentId(0), id]);
        Ok(id)
    }

    pub(super) fn load_deferred(&mut self) -> Result<(), SaveError> {
        let pending = self
            .documents()
            .filter(|(_, d)| d.state == State::Deferred)
            .map(|(_, d)| d.declarations[0])
            .collect::<Vec<_>>();
        for id in pending {
            self.demand(id).map_err(problems)?;
        }
        Ok(())
    }

    /// Reserve an owner for a declaration with self references (e.g. layer
    /// references in a sequence). The matching insertion must follow.
    pub fn reserve(
        &mut self,
        doc: DocumentId,
        name: String,
        kind: Target,
    ) -> Result<Id, SaveError> {
        self.load_deferred()?;
        let d = self
            .document(doc)
            .ok_or_else(|| invalid("Unknown document"))?;
        if d.state != State::Data
            || !valid_name(&name)
            || self.find_address(&d.path, &name).is_some()
            || !matches!(
                kind,
                Target::FixtureDefinition
                    | Target::Sequence
                    | Target::Console
                    | Target::InputDevice
                    | Target::Controller
                    | Target::Curve
                    | Target::Gradient
            )
        {
            return Err(invalid(format!(
                "Invalid {kind:?} declaration '{name}' in <{}>",
                d.path
            )));
        }
        let id = Id(self.owners.len());
        self.owners.push(Address {
            doc,
            kind,
            span: Span::default(),
        });
        self.documents[doc.0].declarations.push(id);
        self.documents[doc.0].changed();
        self.project.names.insert(id, name);
        Ok(id)
    }

    pub fn insert(
        &mut self,
        doc: DocumentId,
        name: String,
        value: Declaration,
    ) -> Result<Id, SaveError> {
        let id = self.reserve(doc, name, value.target())?;
        self.apply(&[Edit::Insert {
            owner: id,
            index: None,
            item: Item::Object(value),
        }])?;
        Ok(id)
    }

    pub fn rename(&mut self, id: Id, name: String) -> Result<(), SaveError> {
        self.apply(&[Edit::Rename(Site::object(id), name)])?;
        Ok(())
    }

    pub fn remove(&mut self, id: Id) -> Result<(), SaveError> {
        if self
            .apply(&[Edit::Remove(Site::object(id))])?
            .needs_approval()
        {
            return Err(invalid("Removal needs approval of dependent changes"));
        }
        Ok(())
    }

    /// Apply one batch to this candidate, then update the source inventory for
    /// exactly the declarations whose own value or reference spelling changed.
    pub fn apply(&mut self, batch: &[Edit]) -> Result<Changes, SaveError> {
        if batch.iter().any(Edit::structural) {
            self.load_deferred()?;
        }
        let mut renamed = BTreeSet::new();
        for e in batch {
            let id = e.owner();
            self.demand(id).map_err(problems)?;
            if self.project.scripts.contains_key(&id) {
                return Err(invalid("Edit script definitions in their source document"));
            }
            if let Edit::Rename(
                Site {
                    member: Member::Object,
                    ..
                },
                name,
            ) = e
            {
                if !valid_name(name) {
                    return Err(invalid("Invalid declaration name"));
                }
                if self.project.names[&id] != *name {
                    renamed.insert(id);
                }
            }
        }
        let mut changes = self
            .project
            .apply(batch)
            .map_err(|e| SaveError::Rejected(Box::new(e)))?;
        let mut dirty = BTreeSet::new();
        for id in &renamed {
            if let Some(doc) = self.owner(*id) {
                let d = &self.documents[doc.0];
                if d.declarations.len() == 1 && doc != DocumentId(0) {
                    let dir = d
                        .path
                        .rsplit_once('/')
                        .map_or("", |(dir, _)| &d.path[..=dir.len()]);
                    let dest = format!("{dir}{}.data.donder", self.project.names[id]);
                    if d.path != dest {
                        self.move_document(doc, dest)?;
                    }
                }
                self.touch_referrers(*id, &mut changes.touched);
            }
        }
        for &id in &changes.touched {
            let doc = self
                .owners
                .get(id.0)
                .ok_or_else(|| invalid("Unknown declaration"))?
                .doc;
            dirty.insert(doc);
            if !self.project.names.contains_key(&id) {
                self.assets.remove(&id);
                let d = &mut self.documents[doc.0];
                d.declarations.retain(|&k| k != id);
                d.changed();
                if d.declarations.is_empty() && doc != DocumentId(0) {
                    self.unregister(doc)?;
                } else {
                    self.refresh_media(doc)?;
                }
            } else {
                self.sync_imports(id)?;
                self.mark_dirty(id)?;
            }
        }
        for &doc in &dirty {
            if let Some(d) = self.document(doc) {
                let names = d
                    .declarations
                    .iter()
                    .map(|k| &self.project.names[k])
                    .collect::<BTreeSet<_>>();
                if names.len() != d.declarations.len() {
                    return Err(invalid(format!("Name clash in <{}>", d.path)));
                }
            }
        }
        self.couple(dirty);
        Ok(changes)
    }

    fn touch_referrers(&self, id: Id, touched: &mut BTreeSet<Id>) {
        for &owner in self.project.objects.keys() {
            if self
                .project
                .references(owner)
                .iter()
                .any(|r| r.link.id == id)
            {
                touched.insert(owner);
            }
        }
    }

    pub fn relocate(&mut self, id: Id, dest: DocumentId) -> Result<(), SaveError> {
        self.load_deferred()?;
        let src = self
            .owner(id)
            .ok_or_else(|| invalid("Unknown declaration"))?;
        if src == dest {
            return Ok(());
        }
        let d = self
            .document(dest)
            .ok_or_else(|| invalid("Unknown destination"))?;
        if id == self.project.root
            || self.project.scripts.contains_key(&id)
            || d.state != State::Data
            || self
                .find_address(&d.path, &self.project.names[&id])
                .is_some()
        {
            return Err(invalid("Declaration cannot move to this document"));
        }
        self.documents[src.0].declarations.retain(|&k| k != id);
        self.documents[src.0].changed();
        self.refresh_media(src)?;
        self.assets.remove(&id);
        self.owners[id.0].span = Span::default();
        self.documents[dest.0].declarations.push(id);
        self.owners[id.0].doc = dest;
        let mut touched = BTreeSet::from([id]);
        self.touch_referrers(id, &mut touched);
        let mut dirty = BTreeSet::from([src, dest]);
        for key in touched {
            self.sync_imports(key)?;
            self.mark_dirty(key)?;
            dirty.insert(self.owners[key.0].doc);
        }
        self.couple(dirty);
        Ok(())
    }

    /// Direct document deletion refuses live dependents. Apply explicit model
    /// edits first when a relationship needs a user-approved repair.
    pub fn remove_document(&mut self, doc: DocumentId) -> Result<(), SaveError> {
        self.load_deferred()?;
        let d = self
            .document(doc)
            .ok_or_else(|| invalid("Unknown document"))?;
        if doc == DocumentId(0) {
            return Err(invalid("Cannot remove the project root"));
        }
        let removed = d.declarations.clone();
        if self.project.objects.keys().any(|&id| {
            self.owner(id) != Some(doc)
                && self
                    .project
                    .references(id)
                    .iter()
                    .any(|r| removed.contains(&r.link.id))
        }) {
            return Err(invalid("A declaration in the document is still referenced"));
        }
        for id in removed {
            self.assets.remove(&id);
            self.project.names.remove(&id);
            self.project.objects.remove(&id);
            self.project.scripts.remove(&id);
        }
        self.unregister(doc)
    }

    fn unregister(&mut self, id: DocumentId) -> Result<(), SaveError> {
        if id == DocumentId(0) {
            return Err(invalid("Cannot remove the project root"));
        }
        let path = std::mem::replace(&mut self.documents[id.0], Document::vacant()).path;
        self.paths.remove(&path);
        self.warnings.retain(|w| w.path != path);
        if self.saved.contains_key(&path) {
            self.retired.insert(path, id);
        }
        let mut dirty = BTreeSet::from([id]);
        for (i, d) in self.documents.iter_mut().enumerate() {
            if let Some(import) = d
                .imports
                .iter_mut()
                .find(|item| item.documents.contains(&id))
            {
                import.documents.retain(|&k| k != id);
                d.changed();
                dirty.insert(DocumentId(i));
            }
            d.imports.retain(|i| !i.documents.is_empty());
        }
        self.couple(dirty);
        Ok(())
    }

    pub(super) fn sync_imports(&mut self, id: Id) -> Result<(), SaveError> {
        let doc = self
            .owner(id)
            .ok_or_else(|| invalid("Unknown declaration"))?;
        self.demand(id).map_err(problems)?;
        for r in self.project.references(id) {
            if r.link.member.is_some() && r.kind != Target::Control {
                continue;
            }
            let src = self
                .owner(r.link.id)
                .ok_or_else(|| invalid("Reference to an unknown declaration"))?;
            self.ensure_import(doc, src, orphans::group(self.owners[r.link.id.0].kind))?;
        }
        Ok(())
    }

    pub(super) fn ensure_import(
        &mut self,
        doc: DocumentId,
        src: DocumentId,
        base: &str,
    ) -> Result<(), SaveError> {
        let d = &self.documents[doc.0];
        if doc == src || d.imports.iter().any(|i| i.documents.contains(&src)) {
            return Ok(());
        }
        if d.state != State::Data {
            return Err(invalid("Only loaded data documents have imports"));
        }
        let mut alias = base.to_owned();
        let mut k = 1;
        while d.imports.iter().any(|i| i.alias == alias) {
            k += 1;
            alias = format!("{base}_{k}");
        }
        self.documents[doc.0].imports.push(Import {
            alias,
            documents: vec![src],
        });
        self.documents[doc.0].changed();
        if !self.saved.contains_key(&self.documents[src.0].path) {
            self.couple([doc, src]);
        }
        Ok(())
    }

    pub(super) fn couple(&mut self, ids: impl IntoIterator<Item = DocumentId>) {
        let mut group = ids.into_iter().collect::<BTreeSet<_>>();
        if group.len() > 1 {
            self.together.retain(|existing| {
                if group.is_disjoint(existing) {
                    true
                } else {
                    group.extend(existing);
                    false
                }
            });
            self.together.push(group);
        }
    }
}
