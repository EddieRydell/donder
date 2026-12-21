//! A source address belongs to one buffer revision. Replacing any buffer
//! invalidates the cross-document links, while unchanged syntax stays cached.
use crate::document::{Buffer, Role, Symbol};
use donder_frontend::syntax::{Diagnostic, Name, Span};
use donder_model::data::Target;
use donder_project_io::{
    ROOT,
    analysis::{Reference, Scope},
};
use lsp_types::Range;
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

#[derive(Default)]
pub(crate) struct Workspace {
    pub root: Option<Url>,
    pub docs: BTreeMap<Url, Buffer>,
    links: BTreeMap<Url, Links>,
}
#[derive(PartialEq, Eq, Clone, Debug)]
pub(crate) struct Site(pub Url, pub Span);
#[derive(Default)]
struct Links {
    resolved: BTreeMap<Span, Site>,
    issues: Vec<Diagnostic>,
}
impl Links {
    fn put(&mut self, name: &Name, site: Option<Site>) {
        if let Some(site) = site {
            self.resolved.insert(name.span, site);
        } else {
            self.issues.push(Diagnostic {
                span: name.span,
                message: format!("Unresolved reference '{}'", name.text),
                fix: None,
            });
        }
    }
}

impl Workspace {
    pub(crate) fn replace(&mut self, uri: Url, version: i32, text: String) {
        self.links.clear();
        let buffer = Buffer::new(
            text,
            Some(version),
            uri.path().ends_with(".data.donder"),
            false,
        );
        self.docs.insert(uri, buffer);
    }
    pub(crate) fn close(&mut self, uri: &Url) {
        self.docs.remove(uri);
        self.links.clear()
    }
    pub(crate) fn reload(&mut self) {
        self.docs.retain(|_, b| b.version.is_some());
        self.links.clear()
    }
    pub(crate) fn path(&self, name: &str) -> Option<Url> {
        let mut path = self.root.clone()?;
        if !name.ends_with(".donder")
            || name.contains(['\\', ':'])
            || name.split('/').any(|x| matches!(x, "" | "." | ".."))
        {
            return None;
        }
        path.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(name.split('/'));
        Some(path)
    }
    fn read(&self, uri: &Url) -> Option<String> {
        let base = self.root.as_ref()?.to_file_path().ok()?;
        let file = uri.to_file_path().ok()?;
        if !file.starts_with(&base) {
            return None;
        }
        let file = fs_err::canonicalize(file).ok()?;
        if !file.starts_with(fs_err::canonicalize(base).ok()?) {
            return None;
        }
        fs_err::read_to_string(file).ok()
    }
    pub(crate) fn fetch(&mut self, uri: &Url, full: bool) -> bool {
        if let Some(d) = self.docs.get(uri)
            && (!full || !d.deferred)
        {
            return true;
        }
        let source = if let Some(old) = self.docs.remove(uri) {
            old.text
        } else if let Some(text) = self.read(uri) {
            text
        } else {
            return false;
        };
        let doc = Buffer::new(source, None, uri.path().ends_with(".data.donder"), !full);
        self.docs.insert(uri.clone(), doc);
        self.links.remove(uri);
        true
    }
    fn imports(&self, uri: &Url) -> Vec<Url> {
        self.docs[uri]
            .data
            .iter()
            .flat_map(|s| &s.imports)
            .flat_map(|i| &i.paths)
            .filter_map(|n| self.path(&n.text))
            .collect()
    }
    pub(crate) fn prepare(&mut self, uri: &Url) {
        if !self.fetch(uri, true) || self.links.contains_key(uri) {
            return;
        }
        if self.docs[uri].data.is_some() {
            for other in self.imports(uri) {
                self.fetch(&other, false);
            }
            if let Some(root) = self.path(ROOT)
                && self.fetch(&root, false)
            {
                // Layout is in project scope even when not imported locally.
                let path = self.layout_path(&root);
                for u in path {
                    self.fetch(&u, false);
                }
            }
        }
        self.links.insert(uri.clone(), self.bind(uri));
    }
    fn layout_path(&self, root: &Url) -> Vec<Url> {
        self.docs[root]
            .data
            .iter()
            .flat_map(|d| &d.references)
            .find(|r| r.scope == Scope::Object(Target::Layout))
            .map_or_else(Vec::new, |r| self.candidates(root, &r.parts))
    }
    pub(crate) fn qualified(&self, uri: &Url, prefix: &str) -> Vec<Url> {
        self.docs[uri]
            .data
            .iter()
            .flat_map(|d| &d.imports)
            .filter(|i| i.alias.text == prefix)
            .flat_map(|i| &i.paths)
            .filter_map(|p| self.path(&p.text))
            .collect()
    }
    fn candidates(&self, uri: &Url, parts: &[Name]) -> Vec<Url> {
        match parts {
            [_] => vec![uri.clone()],
            [alias, _] => self.qualified(uri, &alias.text),
            _ => vec![],
        }
    }
    fn unique(&self, uri: &Url, name: &str, role: Role, owner: Option<Span>) -> Option<Site> {
        let doc = self.docs.get(uri)?;
        let mut matches = doc
            .names
            .get(name)?
            .iter()
            .map(|s| &doc.symbols[s])
            .filter(|s| s.owner == owner && s.role == role);
        let hit = matches.next()?;
        matches
            .next()
            .is_none()
            .then(|| Site(uri.clone(), hit.name.span))
    }
    fn object(&self, uri: &Url, parts: &[Name], target: Target) -> Option<Site> {
        let last = parts.last()?;
        let mut sites = self
            .candidates(uri, parts)
            .into_iter()
            .filter_map(|u| self.unique(&u, &last.text, Role::Declaration(target), None));
        let first = sites.next()?;
        sites.next().is_none().then_some(first)
    }
    fn layout(&self, uri: &Url, owner: Span) -> Option<Site> {
        if self.docs[uri].symbols.get(&owner)?.role == Role::Declaration(Target::Layout) {
            return Some(Site(uri.clone(), owner));
        }
        let root = self.path(ROOT)?;
        let r = self
            .docs
            .get(&root)?
            .data
            .as_ref()?
            .references
            .iter()
            .find(|r| r.scope == Scope::Object(Target::Layout))?;
        self.object(&root, &r.parts, Target::Layout)
    }
    fn bind(&self, uri: &Url) -> Links {
        let doc = &self.docs[uri];
        let mut links = Links::default();
        for (&from, &to) in &doc.local {
            links.resolved.insert(from, Site(uri.clone(), to));
        }
        let Some(data) = &doc.data else { return links };
        for i in &data.imports {
            for path in &i.paths {
                if let Some(file) = self.path(&path.text)
                    && self.docs.contains_key(&file)
                {
                    links
                        .resolved
                        .insert(path.span, Site(file, Span::default()));
                } else {
                    links.issues.push(Diagnostic {
                        span: path.span,
                        message: format!("Cannot read <{}>", path.text),
                        fix: None,
                    });
                }
            }
        }
        for Reference {
            parts,
            scope,
            owner,
        } in &data.references
        {
            let Some(last) = parts.last() else { continue };
            let local =
                |name: &Name, t| self.unique(uri, &name.text, Role::Member(t), Some(*owner));
            let object = |links: &mut Links, parts: &[Name], target| {
                if let [alias, _] = parts {
                    links.put(alias, self.unique(uri, &alias.text, Role::Alias, None))
                }
                self.object(uri, parts, target)
            };
            let target = match *scope {
                Scope::Object(t) => object(&mut links, parts, t),
                Scope::Control => {
                    let prefix = &parts[..parts.len() - 1];
                    let device = object(&mut links, prefix, Target::InputDevice);
                    links.put(&prefix[prefix.len() - 1], device.clone());
                    device.and_then(|Site(path, s)| {
                        self.unique(&path, &last.text, Role::Member(Target::Control), Some(s))
                    })
                }
                Scope::Layout => self.layout(uri, *owner).and_then(|Site(path, s)| {
                    self.unique(&path, &last.text, Role::Member(Target::Fixture), Some(s))
                }),
                Scope::Local(t) => local(last, t),
                Scope::Layer => local(last, Target::Layer),
                Scope::Port => {
                    links.put(&parts[0], local(&parts[0], Target::Node));
                    continue;
                }
                Scope::Root => continue,
            };
            links.put(last, target)
        }
        let signature = |links: &Links, span: Span| {
            let within = |value: Span| {
                links
                    .resolved
                    .range(
                        Span {
                            start: value.start,
                            end: value.start,
                        }..,
                    )
                    .take_while(|(s, _)| s.end <= value.end)
                    .last()
                    .map(|(_, site)| site.clone())
            };
            let site = within(span)?;
            if site.0 == *uri
                && let Some(function) = data.functions.get(&site.1)
            {
                within(*function)
            } else {
                Some(site)
            }
        };
        for r in data.references.iter().filter(|r| r.scope == Scope::Port) {
            if let Some(Site(path, decl)) = signature(&links, r.parts[0].span) {
                let input = &r.parts[1];
                links.put(
                    input,
                    self.unique(&path, &input.text, Role::Input, Some(decl)),
                );
            }
        }
        for arg in &data.parameters {
            let Some(Site(path, decl)) = signature(&links, arg.function) else {
                continue;
            };
            let param = self.unique(&path, &arg.name.text, Role::Parameter, Some(decl));
            if let Some(symbol) = param.as_ref().and_then(|p| self.symbol(p)) {
                for resource in &arg.resources {
                    let Some(last) = resource.last() else {
                        continue;
                    };
                    let Some(kind) = symbol.resource else {
                        continue;
                    };
                    let target = if kind == Target::Marks {
                        self.unique(
                            uri,
                            &last.text,
                            Role::Member(Target::Marks),
                            Some(arg.owner),
                        )
                    } else {
                        if let [alias, _] = resource.as_slice() {
                            links.put(alias, self.unique(uri, &alias.text, Role::Alias, None))
                        }
                        self.object(uri, resource, kind)
                    };
                    links.put(last, target);
                }
            }
            links.put(&arg.name, param)
        }
        links
    }
    pub(crate) fn diagnostics(&self, uri: &Url) -> impl Iterator<Item = &Diagnostic> {
        self.docs[uri]
            .diagnostics
            .iter()
            .chain(self.links.get(uri).into_iter().flat_map(|l| &l.issues))
    }
    pub(crate) fn site(&self, uri: &Url, span: Span) -> Option<Site> {
        if self.docs[uri].symbols.contains_key(&span) {
            return Some(Site(uri.clone(), span));
        }
        self.links.get(uri)?.resolved.get(&span).cloned()
    }
    pub(crate) fn symbol(&self, site: &Site) -> Option<&Symbol> {
        self.docs.get(&site.0)?.symbols.get(&site.1)
    }
    pub(crate) fn references(&mut self, site: &Site, include: bool) -> BTreeMap<Url, Vec<Range>> {
        let Some(symbol) = self.symbol(site) else {
            return BTreeMap::new();
        };
        let name = symbol.name.text.clone();
        let external = matches!(
            symbol.role,
            Role::Declaration(_)
                | Role::Member(Target::Fixture | Target::Control)
                | Role::Parameter
                | Role::Input
        );
        let mut queue = vec![site.0.clone()];
        if external {
            queue.extend(self.docs.keys().cloned());
            queue.extend(self.path(ROOT));
        }
        let mut seen = BTreeSet::new();
        let mut result = BTreeMap::new();
        while let Some(uri) = queue.pop() {
            if !seen.insert(uri.clone()) || !self.fetch(&uri, false) {
                continue;
            }
            if external {
                queue.extend(self.imports(&uri))
            }
            if !self.docs[&uri].text.contains(&name) {
                continue;
            }
            let release = self.docs[&uri].deferred;
            self.prepare(&uri);
            let doc = &self.docs[&uri];
            let mut hits = vec![];
            if include && uri == site.0 {
                hits.push(doc.range(site.1))
            }
            for (span, target) in &self.links[&uri].resolved {
                if target == site && (uri != site.0 || span != &site.1) {
                    hits.push(doc.range(*span))
                }
            }
            if !hits.is_empty() {
                result.insert(uri.clone(), hits);
            }
            if release {
                self.links.remove(&uri);
                let old = self.docs.remove(&uri).unwrap();
                self.docs
                    .insert(uri, Buffer::new(old.text, None, true, true));
            }
        }
        result
    }
}
