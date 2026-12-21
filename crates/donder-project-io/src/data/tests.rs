use super::{Kind, deferred, parse, print};
use std::path::Path;

fn tokens(source: &str) -> Vec<&str> {
    use donder_frontend::syntax::{Mode, lex};
    let stream = lex(source, Mode::Data);
    assert!(stream.diagnostics.is_empty());
    stream
        .tokens
        .iter()
        .enumerate()
        .filter_map(|(i, t)| {
            let text = t.text(source);
            if text == ","
                && stream
                    .tokens
                    .get(i + 1)
                    .is_some_and(|n| matches!(n.text(source), "}" | "]" | ")"))
            {
                None
            } else {
                Some(text)
            }
        })
        .collect()
}

#[test]
fn canonical_examples() {
    use crate::{State, load};
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    for name in ["starter", "stanford_room", "rydell_house"] {
        let session = load(examples.join(name)).unwrap();
        let mut deferred_count = 0;
        for (id, doc) in session.documents() {
            // Drop each materialized body once checked. The captured sources
            // alone total almost a gigabyte in the full house project.
            let mut checked = session.clone();
            if doc.state == State::Deferred {
                deferred_count += 1;
                assert_eq!(doc.declarations.len(), 1);
                let sequence = doc.declarations[0];
                assert!(!session.project.objects.contains_key(&sequence));
                checked
                    .demand(sequence)
                    .unwrap_or_else(|issues| panic!("{}: {issues:?}", doc.path));
                assert_eq!(checked.document(id).unwrap().state, State::Data);
            }
            let source = doc.source();
            let output = checked
                .encode_document(id)
                .unwrap_or_else(|e| panic!("{}: {e}", doc.path));
            if output != source {
                // Three retained inputs use long records or early breaks
                // in dense tuples. One also spells float parameters as
                // integers. Require a fixed point and check every token.
                assert!(
                    matches!(
                        doc.path.as_str(),
                        "input_devices/yarg.data.donder"
                            | "sequences/other_music/charlie_charlie_kirky.data.donder"
                            | "sequences/other_music/we_are_charlie_kirk.data.donder"
                    ),
                    "Unexpected byte change in {}",
                    doc.path
                );
                let original = tokens(source);
                let printed = tokens(&output);
                assert_eq!(original.len(), printed.len(), "{}", doc.path);
                for (before, after) in original.into_iter().zip(printed) {
                    assert!(
                        before == after
                            || (before.parse::<i64>().is_ok()
                                && after.strip_suffix(".0") == Some(before)),
                        "Changed {before} to {after} in {}",
                        doc.path
                    );
                }
                assert!(
                    output == print(&parse(&output).unwrap()),
                    "Unstable output in {}",
                    doc.path
                );
            }
        }
        if name == "rydell_house" {
            assert!(deferred_count > 0);
        }
    }
}

#[test]
fn standalone_header_does_not_parse_the_body() {
    let imports = "import effects from <effects/a{b}.donder>;";
    let body = format!(
        "{imports}\nSequence demo {{ a: \"\\\"}}\", : {} }}",
        "a".repeat(65536)
    );
    let index = deferred(&body).unwrap();
    assert_eq!(index.name, "demo");
    assert_eq!(index.imports[0].paths, ["effects/a{b}.donder"]);
    assert!(parse(&body).is_err());
    assert!(deferred(&(body + " Sequence other {}")).is_none());
    assert!(deferred("Sequence demo {}").is_none());
}

#[test]
fn exact_units_and_numeric_spelling() {
    let parsed=parse("Test test { a: 0001, b: 0.60, c: 0.000000009000s, d: -0.0000010m, e: (true,false), f: none }").unwrap();
    assert_eq!(
        print(&parsed),
        "Test test {\n  a: 1,\n  b: 0.6,\n  c: 0.000000009s,\n  d: -0.000001m,\n  e: (true, false),\n  f: none,\n}\n"
    );
    let Kind::Record(_, fields) = &parsed.declarations[0].value.kind else {
        panic!()
    };
    assert!(matches!(fields[2].1.kind, Kind::Duration(9)));
    assert!(matches!(fields[3].1.kind, Kind::Distance(-1)));
    let invalid =
        parse("Test test { a: 0.0000000001s, b: -2s, c: 0.0000001m, d: Empty {} }").unwrap_err();
    assert_eq!(invalid.len(), 4, "{invalid:?}");
}
