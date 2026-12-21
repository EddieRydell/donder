//! Unreachable files are never admitted or saved. A warning carries a
//! single insertion into the captured root source and points at the file.
use super::*;
use donder_frontend::syntax::{self, Decl};

fn files(s: &ProjectSession) -> std::io::Result<Vec<String>> {
    let mut pending = vec![s.root.clone()];
    let mut found = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in fs_err::read_dir(dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                pending.push(entry.path())
            } else if ty.is_file() {
                let full = entry.path();
                let relative = full.strip_prefix(&s.root).expect("entry under root");
                if let Some(path) = relative.to_str()
                    && path.ends_with(".donder")
                {
                    let path = path.replace(std::path::MAIN_SEPARATOR, "/");
                    if !s.paths.contains_key(&path) {
                        found.push(path)
                    }
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

pub(super) fn group(target: Target) -> &'static str {
    match target {
        Target::Effect | Target::Operator => "scripts",
        Target::FixtureDefinition => "fixtures",
        Target::Layout => "layouts",
        Target::Sequence => "sequences",
        Target::Console => "consoles",
        Target::InputDevice => "devices",
        Target::Controller => "controllers",
        Target::Curve => "curves",
        Target::Gradient => "gradients",
        _ => "documents",
    }
}

fn declarations(path: &str, source: &str) -> (&'static str, BTreeSet<String>) {
    if !path.ends_with(".data.donder") {
        let names = syntax::parse(source)
            .declarations
            .into_iter()
            .filter(|d| matches!(d.kind, Decl::Sample { .. }))
            .map(|d| d.name.text)
            .collect();
        return ("scripts", names);
    }
    if let Some(index) = data::deferred(source) {
        return ("sequences", BTreeSet::from([index.name]));
    }
    let mut groups = BTreeSet::new();
    let mut names = BTreeSet::new();
    if let Ok(doc) = data::parse(source) {
        for d in doc.declarations {
            if let data::Kind::Record(kind, _) = d.value.kind
                && let Some(target) = codec::declaration(&kind)
            {
                groups.insert(group(target));
            }
            names.insert(d.name);
        }
    }
    let alias = if groups.len() == 1 {
        *groups.first().unwrap()
    } else {
        "documents"
    };
    (alias, names)
}

fn insertion(
    s: &ProjectSession,
    imports: &[data::Import],
    path: &str,
    source: &str,
) -> (Position, String) {
    let root = &s.documents[0];
    let (base, names) = declarations(path, source);
    for i in 1.. {
        let alias = if i == 1 {
            base.to_owned()
        } else {
            format!("{base}_{i}")
        };
        let Some((j, existing)) = root
            .imports
            .iter()
            .enumerate()
            .find(|(_, imp)| imp.alias == alias)
        else {
            let (offset, edit) = if let Some(last) = imports.last() {
                (last.span.end, format!("\nimport {alias} from <{path}>;"))
            } else {
                (0, format!("import {alias} from <{path}>;\n\n"))
            };
            return (at(&root.source, offset), edit);
        };
        let collision = existing
            .documents
            .iter()
            .flat_map(|id| &s.documents[id.0].declarations)
            .any(|id| names.contains(&s.project.names[id]));
        if !collision {
            // After the last path, before any optional trailing comma.
            let end = imports[j].span.end;
            let offset = root.source[..end].rfind('>').expect("import has a path") + 1;
            return (at(&root.source, offset), format!(", <{path}>"));
        }
    }
    unreachable!()
}

impl ProjectSession {
    /// Inventory-only inclusion diagnostic. Live editors may discover new
    /// files before another load. No parsing or root text edits are needed.
    pub fn unreachable_warning(&self, path: &str) -> Option<Diagnostic> {
        if !path.ends_with(".donder")
            || self.paths.contains_key(path)
            || self.retired.contains_key(path)
        {
            return None;
        }
        Some(Diagnostic {
            path: ROOT.into(),
            start: Position::default(),
            end: Position::default(),
            code: Code::UnreachableDocument,
            severity: Severity::Warning,
            message: format!("No import reaches <{path}>"),
            fix: None,
            related: vec![(path.to_owned(), Position::default())],
        })
    }
}

pub(super) fn warn(s: &mut ProjectSession) {
    let files = match files(s) {
        Ok(found) if found.is_empty() => return,
        Ok(found) => found,
        Err(e) => {
            let mut d = diagnostic(ROOT, "", Code::Read, local(Span::default(), e.to_string()));
            d.severity = Severity::Warning;
            s.warnings.push(d);
            return;
        }
    };
    let imports = data::parse(&s.documents[0].source)
        .expect("admitted root")
        .imports;
    for path in files {
        let Some(mut issue) = s.unreachable_warning(&path) else {
            continue;
        };
        if valid_path(&path) {
            match fs_err::read_to_string(s.root.join(&path)) {
                Ok(source) => {
                    let (position, edit) = insertion(s, &imports, &path, &source);
                    issue.start = position;
                    issue.end = position;
                    issue.fix = Some(edit);
                }
                Err(e) => issue.message.push_str(&format!(". {e}")),
            }
        }
        s.warnings.push(issue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BODY: &str = "Project p { format: 10, description: none, layout: empty, routes: [] }\nLayout empty { description: none, root: [], items: [] }\n";
    #[test]
    fn import_fixes_avoid_declaration_clashes_and_do_not_admit_orphans() {
        let temp = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .unwrap();
        let dir = temp.path();
        let root = format!("import scripts from <\u{1f320}.donder>,;\n\n{BODY}");
        let effect = "effect Glow { sample { #abcdef } }";
        fs_err::write(dir.join(ROOT), &root).unwrap();
        fs_err::write(dir.join("\u{1f320}.donder"), effect).unwrap();
        fs_err::create_dir(dir.join("extra")).unwrap();
        fs_err::write(dir.join("extra/a.donder"), effect).unwrap();
        fs_err::write(dir.join("extra/b.donder"), effect.replace("Glow", "Other")).unwrap();
        fs_err::write(dir.join("extra/scratch.txt"), "ignored").unwrap();
        let s = load(dir).unwrap();
        assert_eq!(s.documents.len(), 2);
        assert_eq!(s.warnings.len(), 2);
        for w in &s.warnings {
            assert_eq!(w.severity, Severity::Warning);
            assert_eq!(w.code, Code::UnreachableDocument);
            assert_eq!(w.path, ROOT);
            assert_eq!(w.start, w.end);
            assert_eq!(w.start.line, 0);
        }
        let (a, b) = (&s.warnings[0], &s.warnings[1]);
        assert_eq!(
            a.fix.as_deref(),
            Some("\nimport scripts_2 from <extra/a.donder>;")
        );
        assert_eq!(b.fix.as_deref(), Some(", <extra/b.donder>"));
        assert_eq!(
            b.start.character,
            "import scripts from <\u{1f320}.donder>"
                .encode_utf16()
                .count()
        );
        let mut fixed = root.encode_utf16().collect::<Vec<_>>();
        for w in [a, b] {
            fixed.splice(
                w.start.character..w.end.character,
                w.fix.as_ref().unwrap().encode_utf16(),
            );
        }
        assert_eq!(fs_err::read_to_string(dir.join(ROOT)).unwrap(), root);
        fs_err::write(dir.join(ROOT), String::from_utf16(&fixed).unwrap()).unwrap();
        let fixed = load(dir).unwrap();
        assert_eq!(fixed.documents.len(), 4);
        assert!(fixed.warnings.is_empty());
    }
    #[test]
    fn first_import_uses_the_declared_kind() {
        let temp = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .unwrap();
        let dir = temp.path();
        fs_err::write(dir.join(ROOT), BODY).unwrap();
        fs_err::write(
            dir.join("foo.data.donder"),
            "Curve ramp { description: none, points: [(0, 0), (1, 1)] }",
        )
        .unwrap();
        let s = load(dir).unwrap();
        assert_eq!(
            s.warnings[0].fix.as_deref(),
            Some("import curves from <foo.data.donder>;\n\n")
        );
    }
}
