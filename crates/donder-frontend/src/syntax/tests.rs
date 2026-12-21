use super::{
    Binary, Boundary, Decl, Expr, Kind, Mode, Reducer, Statement, TokenKind, Unary, lex, parse,
};
use fs_err as fs;
use std::path::Path;

#[test]
fn retained_scripts_and_project_roots() {
    fn visit(dir: &Path, scripts: &mut usize, files: &mut usize) {
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                visit(&path, scripts, files);
            } else if path.extension().is_some_and(|s| s == "donder") {
                let data = path.to_string_lossy().ends_with(".data.donder");
                if data && entry.file_name() != "project.data.donder" {
                    continue;
                }
                let source = fs::read_to_string(&path).unwrap();
                let diagnostics = if data {
                    *files += 1;
                    lex(&source, Mode::Data).diagnostics
                } else {
                    *scripts += 1;
                    parse(&source).diagnostics
                };
                if let Some(first) = diagnostics.first() {
                    let line = source[..first.span.start]
                        .bytes()
                        .filter(|b| *b == b'\n')
                        .count()
                        + 1;
                    panic!(
                        "{}:{line} {first:?} ({} diagnostics)",
                        path.display(),
                        diagnostics.len()
                    );
                }
            }
        }
    }
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    for folder in ["starter", "stanford_room", "rydell_house"] {
        let (mut scripts, mut files) = (0, 0);
        visit(&examples.join(folder), &mut scripts, &mut files);
        assert!(scripts > 0 && files > 0);
    }
}

fn value(text: &str) -> Expr {
    let doc = parse(&format!("fn value() -> float {{ {text} }}"));
    assert!(doc.diagnostics.is_empty(), "{:?}", doc.diagnostics);
    let Decl::Function { body, .. } = doc.declarations.into_iter().next().unwrap().kind else {
        panic!()
    };
    *body.result
}

#[test]
fn precedence_projection_and_minimum_integer() {
    let Kind::Binary(Binary::Add, left, right) = value("-2**3**4 + (3,(5,6)).1.0 // 2").kind else {
        panic!()
    };
    let Kind::Unary(Unary::Neg, power) = left.kind else {
        panic!()
    };
    let Kind::Binary(Binary::Pow, _, second) = power.kind else {
        panic!()
    };
    assert!(matches!(second.kind, Kind::Binary(Binary::Pow, ..)));
    let Kind::Binary(Binary::FloorDiv, item, _) = right.kind else {
        panic!()
    };
    let Kind::Project(pair, 0) = item.kind else {
        panic!()
    };
    assert!(matches!(pair.kind, Kind::Project(_, 1)));
    assert!(matches!(value("-2147483648").kind, Kind::Int(i32::MIN)));
}

#[test]
fn guard_owns_else_after_all() {
    let doc = parse(
        "operator Glow { input source; sample { guard all for i in -2..=2 around mirrored source as n { n == #000000 } else #ffffff; #000000 } }",
    );
    assert!(doc.diagnostics.is_empty(), "{:?}", doc.diagnostics);
    let Decl::Sample { body, .. } = &doc.declarations[0].kind else {
        panic!()
    };
    let Statement::Guard {
        condition,
        otherwise: Some(_),
    } = &body.statements[0]
    else {
        panic!()
    };
    let Kind::Reduce(reduction) = &condition.kind else {
        panic!()
    };
    assert_eq!(reduction.op, Reducer::All);
    assert!(reduction.inclusive && reduction.otherwise.is_none());
    assert_eq!(
        reduction.around.as_ref().unwrap().boundary,
        Boundary::Mirrored
    );
}

#[test]
fn data_literals_keep_spelling_and_utf8_ranges() {
    let source = "\"☃\\n\\t\\\"\\\\\" <a b.jpg> -0.350m 0.009s #FF0000 --no";
    let stream = lex(source, Mode::Data);
    assert_eq!(stream.diagnostics.len(), 2);
    assert_eq!(stream.diagnostics[0].fix.as_deref(), Some("#ff0000"));
    assert_eq!(stream.tokens[0].kind, TokenKind::Text("☃\n\t\"\\".into()));
    assert_eq!(stream.tokens[1].text(source), "<a b.jpg>");
    assert_eq!(stream.tokens[2].text(source), "-");
    assert_eq!(stream.tokens[3].kind, TokenKind::Meters);
    assert_eq!(stream.tokens[3].text(source), "0.350m");
    assert_eq!(stream.tokens[4].kind, TokenKind::Seconds);
    assert_eq!(stream.tokens[5].kind, TokenKind::Color([255, 0, 0]));
    assert!(
        lex("#FF0000 -- comment", Mode::Script)
            .diagnostics
            .is_empty()
    );
}

#[test]
fn recovery_keeps_later_statements_and_declarations() {
    let source = "fn bad() -> int { let a = ; let x = 1 let b = 2; 3 < x < b }\neffect Good { sample { #000000 } }";
    let doc = parse(source);
    assert_eq!(doc.diagnostics.len(), 3, "{:?}", doc.diagnostics);
    assert_eq!(doc.declarations.len(), 2);
    let fix = &doc.diagnostics[1];
    assert_eq!(fix.fix.as_deref(), Some(";"));
    assert_eq!(fix.span.start, fix.span.end);
    let name = &doc.declarations[1].name;
    assert_eq!(&source[name.span.start..name.span.end], "Good");
}
#[test]
fn excessive_depth_and_bad_literals_are_errors() {
    for text in [
        "2 < 1 < 3",
        "1.0e4",
        "2147483648",
        "#ffff",
        "\"\\q\"",
        "a + ".repeat(130).as_str(),
        "!".repeat(129).as_str(),
        &format!("{}x{}", "(".repeat(129), ")".repeat(129)),
    ] {
        let source = format!("fn bad() -> int {{ {text} }}\nfn good() -> int {{ 0 }}");
        let doc = parse(&source);
        assert!(!doc.diagnostics.is_empty(), "{text}");
        assert_eq!(doc.declarations.last().unwrap().name.text, "good");
    }
}
