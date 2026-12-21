use super::*;
use crate::data::{parse, print};
use model::{Declaration, Duration, Id, MarkTime};

struct Resolver;
impl Context for Resolver {
    fn resolve(&mut self, kind: Target, path: &[String], _: Span) -> Result<Link, Diagnostic> {
        assert_eq!(kind, Target::Layout);
        assert_eq!(path, ["structures", "garden"]);
        Ok(Link {
            id: Id(123),
            member: None,
        })
    }
    fn spell(&self, kind: Target, link: &Link) -> Result<Vec<String>, String> {
        assert_eq!((kind, link.id), (Target::Layout, Id(123)));
        Ok(vec!["structures".into(), "garden".into()])
    }
    fn params(&mut self, _: &Link, _: &Value) -> Result<Params, Diagnostic> {
        panic!()
    }
    fn write_params(&self, _: &Params) -> Result<Value, String> {
        panic!()
    }
}
fn parse_value(source: &str) -> Value {
    parse(source).unwrap().declarations.remove(0).value
}
#[test]
fn metadata_and_codec_resolve_the_same_kind() {
    let source =
        "Project home { format: 10, description: none, layout: structures.garden, routes: [] }";
    let mut doc = parse(source).unwrap();
    let row = &mut doc.declarations[0];
    let value = decode(&mut Resolver, &row.value).unwrap();
    let Declaration::Project(ref project) = value else {
        panic!()
    };
    assert_eq!(project.layout.id, Id(123));
    let fields = model::Project::SCHEMA.variants[0].fields;
    assert_eq!(fields[2].ty, FieldType::Reference(Target::Layout));
    row.value = encode(&Resolver, &value).unwrap();
    assert_eq!(print(&doc), print(&parse(source).unwrap()));
}
#[test]
fn inline_curve_requires_exactly_the_inline_fields() {
    let literal = parse_value("Curve c { points: [(0, 1)] }");
    let declaration = parse_value("Curve c { description: none, points: [(0, 1)] }");
    assert_eq!(
        model::CurvePoints::read(&mut Resolver, &literal)
            .unwrap()
            .points,
        [(0., 1.)]
    );
    assert!(model::CurvePoints::read(&mut Resolver, &declaration).is_err());
    assert!(decode(&mut Resolver, &literal).is_err());
    assert!(decode(&mut Resolver, &declaration).is_ok());
}
#[test]
fn rejects_missing_optional_fields_extra_fields_and_wrong_shape() {
    for bad in [
        "Curve c { points: [] }",
        "Curve c { points: [], description: none }",
        "Curve c { description: none, points: [], extra: 1 }",
        "Curve c { description: none, points: [(1,2,3)] }",
        "Gradient g { description: none, space: Green, stops: [] }",
        "Gradient g { description: none, space: Hsv { x: 1 }, stops: [] }",
        "Project p { format: 10.5, description: none, layout: structures.garden, routes: [] }",
    ] {
        assert!(decode(&mut Resolver, &parse_value(bad)).is_err(), "{bad}");
    }
}
#[test]
fn labelled_and_unlabelled_marks_round_trip_distinctly() {
    for label in [None, Some(String::new()), Some("chorus".to_owned())] {
        let time = MarkTime(Duration(1_000_000_000), Duration(0), label);
        assert_eq!(
            MarkTime::read(&mut Resolver, &time.write(&Resolver).unwrap()).unwrap(),
            time
        );
    }
}

#[test]
fn format_is_checked_before_imports_and_remaining_fields() {
    let source = "import missing from <missing.donder>;\nProject p { format: 9, obsolete: true }";
    let files = std::collections::BTreeMap::from([(crate::ROOT.to_owned(), source.to_owned())]);
    let issues = crate::load_documents(&files).err().unwrap();
    assert_eq!(issues[0].path, crate::ROOT);
    assert_eq!(issues[0].start.line, 1);
    assert!(issues[0].message.contains("Unsupported project format 9"));
}

#[test]
fn enum_arrays_keep_their_declared_option_type_through_assembly() {
    let source = r#"import scripts from <paint.donder>;
Project p { format: 10.0, description: none, layout: empty, routes: [] }
Layout empty { description: none, root: [], items: [] }
Sequence demo {
  description: none, duration: 1s, frame_rate: 60, audio: none, marks: [],
  layers: [Layer { name: base, description: none, color: #abcdef, enabled: true }],
  clips: [],
  graph: Graph {
    nodes: [
      OperatorNode { name: paint, operator: scripts.Paint, params: { modes: [Dark, Lit] }, position: (0, 0) },
      RootNode { position: (10, 0) },
    ],
    edges: [Edge { from: paint, to: root }],
  },
}"#;
    let script =
        "enum Mode { Dark, Lit }\noperator Paint { param modes: array<Mode>; sample { #ffffff } }";
    let mut files = std::collections::BTreeMap::from([
        (crate::ROOT.to_owned(), source.to_owned()),
        ("paint.donder".to_owned(), script.to_owned()),
    ]);
    let mut session = crate::load_documents(&files).unwrap();
    let show = session.find(Target::Sequence, "demo").unwrap();
    session
        .program_unprepared(show, &donder_model::Selection::All)
        .unwrap();
    files.insert(
        crate::ROOT.to_owned(),
        source.replace("Dark, Lit", "Dark, Unknown"),
    );
    assert!(crate::load_documents(&files).is_err());
}
