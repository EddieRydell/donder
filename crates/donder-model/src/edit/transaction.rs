use super::*;

pub(super) struct Batch<'a> {
    pub p: &'a mut Project,
    pub changes: Changes,
    sites: BTreeSet<Site>,
    pub structural: bool,
}

pub(super) fn apply(p: &mut Project, edits: &[Edit]) -> Result<Changes, Rejection> {
    let mut tx = Batch {
        p,
        changes: Changes::default(),
        sites: BTreeSet::new(),
        structural: edits.iter().any(Edit::structural),
    };
    if edits.is_empty() {
        return Ok(tx.changes);
    }
    for e in edits {
        tx.edit(e)?;
    }
    repair::resolve(&mut tx)?;
    let geo = tx.p.geometry().map_err(|e| tx.problem(e))?;
    if tx.structural {
        repair::routes(&mut tx, &geo)?;
    }
    let mut check = tx.changes.touched.clone();
    if tx.structural {
        check.insert(tx.p.root);
        for &id in tx.p.objects.keys() {
            if tx
                .p
                .references(id)
                .iter()
                .any(|r| tx.changes.touched.contains(&r.link.id))
            {
                check.insert(id);
            }
        }
    }
    for id in check {
        if tx.p.objects.contains_key(&id) {
            tx.p.check_object(id, &geo).map_err(|e| tx.problem(e))?;
        }
    }
    Ok(tx.changes)
}

impl Batch<'_> {
    pub(super) fn problem(&self, e: crate::Problem) -> Rejection {
        if let Some(site) = e.site {
            return site.reject(e.message);
        }
        // A single edit site identifies a particular field. With several
        // possible causes report the owner instead of blaming one arbitrarily.
        let mut candidates = self.sites.iter().filter(|s| s.owner == e.owner);
        match (candidates.next(), candidates.next()) {
            (Some(site), None) => site.reject(e.message),
            _ => Site::object(e.owner).reject(e.message),
        }
    }
    pub(super) fn explicit(&self, s: &Site) -> bool {
        fn contains(parent: &Site, child: &Site) -> bool {
            parent.field == Field::Whole
                && match (&parent.member, &child.member) {
                    (Member::Clip(a), Member::Binding(b, _))
                    | (Member::Marks(a), Member::Mark(b, _)) => a == b,
                    (Member::Event(a), Member::Action(b, _)) => a == b,
                    _ => false,
                }
        }
        self.sites.iter().any(|old| {
            old.owner == s.owner
                && (old.member == Member::Object && old.field == Field::Whole
                    || old.member == s.member
                        && (old.field == Field::Whole
                            || s.field == Field::Whole
                            || old.field == s.field)
                    || contains(old, s)
                    || contains(s, old))
        })
    }

    // Edits address the current candidate. Keep explicit claims attached to
    // the same rows as intervening operations change their list positions.
    // Removing a row retires its claim, so the next occupant can be repaired.
    fn reindex(&mut self, row: &Site, change: impl Fn(usize, usize) -> Option<usize>) {
        use Member::*;
        if !matches!(
            row.member,
            Route(_) | Edge(_) | Always(_) | Event(_) | Action(..) | Mark(..) | Binding(..)
        ) {
            return;
        }
        self.sites = std::mem::take(&mut self.sites)
            .into_iter()
            .filter_map(|mut site| {
                if site.owner == row.owner {
                    let (at, current) = match (&row.member, &mut site.member) {
                        (Route(a), Route(i))
                        | (Edge(a), Edge(i))
                        | (Always(a), Always(i))
                        | (Event(a), Event(i) | Action(i, _)) => (*a, i),
                        (Action(a, j), Action(b, i)) if a == b => (*j, i),
                        (Mark(a, j), Mark(b, i)) | (Binding(a, j), Binding(b, i)) if a == b => {
                            (*j, i)
                        }
                        _ => return Some(site),
                    };
                    *current = change(at, *current)?;
                }
                Some(site)
            })
            .collect();
    }

    fn claim(&mut self, s: Site) -> Result<(), Rejection> {
        if self.explicit(&s) {
            return Err(s.reject("Conflicting edits to the same site"));
        }
        self.changes.touched.insert(s.owner);
        self.sites.insert(s);
        Ok(())
    }
    pub(super) fn remove(&mut self, s: &Site) -> Result<(), Rejection> {
        if s.member == Member::Object {
            if s.owner == self.p.root
                || self
                    .p
                    .settings()
                    .is_ok_and(|settings| settings.layout.id == s.owner)
            {
                return Err(s.reject("The root and active layout are required"));
            }
            if self.p.objects.remove(&s.owner).is_none()
                && self.p.scripts.remove(&s.owner).is_none()
            {
                return Err(s.reject("Unknown or unloaded declaration"));
            }
            self.p.names.remove(&s.owner);
        } else {
            members::extract(self.p, s, true)?;
            self.reindex(s, |at, i| (i != at).then_some(i - usize::from(i > at)));
        }
        self.changes.touched.insert(s.owner);
        Ok(())
    }
    pub(super) fn replace(&mut self, s: &Site, item: Item) -> Result<(), Rejection> {
        if let Item::Object(d) = item {
            let current = members::object(self.p, s)?;
            if s.member != Member::Object || current.target() != d.target() {
                return Err(s.reject("Wrong declaration kind"));
            }
            *current = d;
        } else if let Item::Clip(c) = item {
            let d = members::object(self.p, s)?;
            let (Declaration::Sequence(Sequence { clips, .. })
            | Declaration::Console(Console { clips, .. })) = d
            else {
                return Err(s.reject("Expected show"));
            };
            let Member::Clip(name) = &s.member else {
                return Err(s.reject("Expected clip"));
            };
            let old = clips
                .iter_mut()
                .find(|v| v.name.0 == *name)
                .ok_or_else(|| s.reject("Unknown clip"))?;
            *Arc::make_mut(old) = c;
        } else {
            let (i, _) = members::extract(self.p, s, true)?;
            members::insert(self.p, s.owner, Some(i), item)?;
        }
        self.changes.touched.insert(s.owner);
        Ok(())
    }

    fn edit(&mut self, e: &Edit) -> Result<(), Rejection> {
        match e {
            Edit::Remove(s) => {
                if let Member::Layer(n) = &s.member {
                    let d = self.p.get(s.owner).map_err(|e| s.reject(e.message))?;
                    let (Declaration::Sequence(Sequence { layers, .. })
                    | Declaration::Console(Console { layers, .. })) = d
                    else {
                        return Err(s.reject("Expected show"));
                    };
                    if layers.first().is_some_and(|l| l.name.0 == *n) {
                        return Err(s.reject("The first layer is required"));
                    }
                }
                if s.member == Member::Node(MemberRef::Root) {
                    return Err(s.reject("The output is required"));
                }
                self.claim(s.at(Field::Whole))?;
                self.remove(s)
            }
            Edit::RemoveLayer { site, move_to } => {
                let Member::Layer(n) = &site.member else {
                    return Err(site.reject("Expected layer"));
                };
                let d = members::object(self.p, site)?;
                let (Declaration::Sequence(Sequence { layers, .. })
                | Declaration::Console(Console { layers, .. })) = &*d
                else {
                    return Err(site.reject("Expected show"));
                };
                if move_to == n || !layers.iter().any(|l| l.name.0 == *move_to) {
                    return Err(site.reject("Invalid destination layer"));
                }
                remap(site.owner, d, |r| {
                    (matches!(r.site.member, Member::Clip(_))
                        && r.kind == Target::Layer
                        && r.link.name() == Some(n))
                    .then(|| Link {
                        id: site.owner,
                        member: Some(MemberRef::Name(move_to.clone())),
                    })
                });
                self.edit(&Edit::Remove(site.clone()))
            }
            Edit::Insert { owner, index, item } => {
                let site = members::insert(self.p, *owner, *index, item.clone())?;
                if index.is_some() {
                    self.reindex(&site, |at, i| Some(i + usize::from(i >= at)));
                }
                self.claim(site)
            }
            Edit::Put(s, item) => {
                self.claim(s.at(Field::Whole))?;
                let i = members::extract(self.p, s, false)?.0;
                if item.member(i) != s.member {
                    return Err(s.reject("Use rename to change a member's identity"));
                }
                self.replace(s, item.clone())
            }
            Edit::Move(s, index) => {
                self.claim(s.at(Field::Order))?;
                if s.member == Member::Object {
                    return Err(s.reject("Document order belongs to the session"));
                }
                members::reorder(self.p, s, *index)?;
                self.reindex(s, |from, i| {
                    Some(if i == from {
                        *index
                    } else if from < i && i <= *index {
                        i - 1
                    } else if *index <= i && i < from {
                        i + 1
                    } else {
                        i
                    })
                });
                Ok(())
            }
            Edit::Copy(s, n) => {
                let (i, mut item) = members::extract(self.p, s, false)?;
                item.rename(s, n)?;
                let site = members::insert(self.p, s.owner, Some(i + 1), item)?;
                self.claim(site)
            }
            Edit::Rename(s, n) => self.rename(s, n),
            Edit::Describe(s, text) => {
                self.claim(s.at(Field::Description))?;
                let mut item = members::extract(self.p, s, false)?.1;
                item.describe(s, text.clone())?;
                self.replace(s, item)
            }
            Edit::Parameter(s, name, value) => {
                self.claim(s.at(Field::Parameter(name.clone(), vec![])))?;
                let mut item = members::extract(self.p, s, false)?.1;
                let (script, params) = match &mut item {
                    Item::Clip(Clip {
                        content: ClipContent::Effect { effect, params, .. },
                        ..
                    }) => (effect, params),
                    Item::Node(Node::OperatorNode {
                        operator, params, ..
                    }) => (operator, params),
                    _ => return Err(s.reject("Expected effect or operator parameters")),
                };
                let def = self
                    .p
                    .scripts
                    .get(&script.id)
                    .ok_or_else(|| s.reject("Unknown script"))?;
                if def.parameter(&name.0).is_none() {
                    return Err(s.reject("Unknown parameter"));
                }
                params.retain(|(n, _)| n != name);
                if let Some(v) = value {
                    params.push((name.clone(), v.clone()));
                    params.sort_by_key(|(n, _)| def.parameters.iter().position(|p| p.name == *n));
                }
                self.replace(s, item)
            }
            Edit::Retime {
                site,
                start,
                duration,
                stretch,
            } => {
                self.claim(site.at(Field::Time))?;
                let Item::Clip(mut c) = members::extract(self.p, site, false)?.1 else {
                    return Err(site.reject("Expected clip"));
                };
                time::retime(site, &mut c, *start, *duration, *stretch)?;
                self.replace(site, Item::Clip(c))
            }
            Edit::Split { site, at, name } => {
                self.claim(site.at(Field::Time))?;
                time::split(self, site, *at, name)
            }
        }
    }

    fn rename(&mut self, s: &Site, new: &str) -> Result<(), Rejection> {
        let to = s.at(Field::Name);
        if !matches!(s.member, Member::Port(_)) {
            crate::validate::unique([&Name(new.into())]).map_err(|e| to.reject(e))?;
        }
        if s.member == Member::Object {
            self.claim(to)?;
            if self.p.scripts.contains_key(&s.owner) {
                return Err(s.reject("Edit script declarations in their source"));
            }
            *self
                .p
                .names
                .get_mut(&s.owner)
                .ok_or_else(|| s.reject("Unknown declaration"))? = new.into();
        } else {
            let (i, mut item) = members::extract(self.p, s, false)?;
            item.rename(s, new)?;
            let renamed = item.member(i);
            self.claim(Site::member(s.owner, renamed.clone()).at(Field::Name))?;
            self.replace(s, item)?;
            let prior = std::mem::take(&mut self.sites);
            self.sites = prior
                .into_iter()
                .map(|mut site| {
                    if site.owner == s.owner {
                        match (&s.member, &renamed, &mut site.member) {
                            (Member::Clip(old), Member::Clip(new), Member::Binding(name, _))
                            | (Member::Marks(old), Member::Marks(new), Member::Mark(name, _))
                                if old == name =>
                            {
                                *name = new.clone()
                            }
                            (old, new, current) if old == current => *current = new.clone(),
                            _ => {}
                        }
                    }
                    site
                })
                .collect();
        }
        for (&id, d) in &mut self.p.objects {
            if !self.structural && id != s.owner {
                continue;
            }
            let refs = references(id, d);
            if s.member == Member::Object {
                if refs.iter().any(|r| r.link.id == s.owner) {
                    self.changes.touched.insert(id);
                }
            } else if refs.iter().any(|r| renamed_link(s, r, new).is_some()) {
                remap(id, Arc::make_mut(d), |r| renamed_link(s, r, new));
                self.changes.touched.insert(id);
            }
        }
        Ok(())
    }
}

fn renamed_link(s: &Site, r: &Reference, new: &str) -> Option<Link> {
    if r.link.id != s.owner {
        return None;
    }
    let matches = match (&s.member, r.kind, r.link.member.as_ref()?) {
        (Member::Layer(old), Target::Node, MemberRef::Layer(n)) if old == n => {
            MemberRef::Layer(new.into())
        }
        (Member::Node(MemberRef::Name(old)), Target::NodeInput, MemberRef::Port(n, input))
            if n == old =>
        {
            MemberRef::Port(new.into(), input.clone())
        }
        (Member::Layer(old), Target::Layer, MemberRef::Name(n))
        | (Member::Node(MemberRef::Name(old)), Target::Node, MemberRef::Name(n))
        | (Member::Port(old), Target::Controller, MemberRef::Name(n))
        | (Member::Control(old), Target::Control, MemberRef::Name(n))
        | (Member::Fixture(old), Target::Fixture, MemberRef::Name(n))
        | (Member::Clip(old), Target::Clip, MemberRef::Name(n))
        | (Member::Marks(old), Target::Marks, MemberRef::Name(n))
            if n == old =>
        {
            MemberRef::Name(new.into())
        }
        _ => return None,
    };
    Some(Link {
        id: s.owner,
        member: Some(matches),
    })
}

mod time;
