use donder_language_server::Server;
use serde_json::{Value, json};

const SCRIPT: &str = "memory:///stage/effects.donder";
const SHOW: &str = "memory:///stage/show.data.donder";
const ROOT: &str = "memory:///stage/project.data.donder";
const LIB: &str =
    "effect Halo { param strength: float in 0.0..1.0 = 0.1; sample { #ffffff * strength } }";
const DATA:&str="import fx from <effects.donder>;
Sequence demo { description: none, duration: 1s, frame_rate: 30, audio: none, marks: [], layers: [Layer { name: lit, description: none, color: #ffffff, enabled: true }], clips: [
  Clip { name: glow, description: none, target: strip, placement: Timed { start: 0s, duration: 1s }, content: Effect { layer: lit, scope: WholeTarget, effect: fx.Halo, params: { strength: 0.8 } } },
], graph: Graph { nodes: [], edges: [] } }";
fn pos(s: &str, needle: &str) -> Value {
    let prefix = &s[..s.rfind(needle).unwrap()];
    json!({"line":prefix.matches('\n').count(),"character":prefix.rsplit('\n').next().unwrap().encode_utf16().count()})
}
fn range(a: Value, b: Value) -> Value {
    json!({"start":a,"end":b})
}
fn request(server: &mut Server, method: &str, params: Value) -> Value {
    let replies =
        server.handle(json!({"jsonrpc":"2.0","id":"hello","method":method,"params":params}));
    let reply = replies.last().unwrap();
    assert_eq!(reply["id"], "hello");
    assert!(reply.get("error").is_none(), "{reply}");
    reply["result"].clone()
}
fn server() -> Server {
    let mut s = Server::new();
    let init = request(
        &mut s,
        "initialize",
        json!({"workspaceFolders":[{"uri":"memory:///stage"}]}),
    );
    assert_eq!(init["capabilities"]["textDocumentSync"]["change"], 2);
    s
}
fn open(s: &mut Server, uri: &str, text: &str) -> Vec<Value> {
    s.handle(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"version":1,"text":text}}}))
}
fn change(s: &mut Server, uri: &str, version: i32, edits: Value) -> Vec<Value> {
    s.handle(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":uri,"version":version},"contentChanges":edits}}))
}
fn doc(uri: &str) -> Value {
    json!({"textDocument":{"uri":uri}})
}
fn at(uri: &str, position: Value) -> Value {
    json!({"textDocument":{"uri":uri},"position":position})
}

#[test]
fn revisions_are_atomic_utf16_and_recovery_keeps_later_links() {
    let mut s = server();
    let text = "-- 🎛 abc\r\nfn scale(x: float) -> float { x }\r\neffect Halo { sample { #ffffff * scale(1.0) } }";
    assert_eq!(
        open(&mut s, SCRIPT, text)[0]["params"]["diagnostics"],
        json!([])
    );
    let loc = request(
        &mut s,
        "textDocument/definition",
        at(SCRIPT, pos(text, "scale(")),
    );
    assert_eq!(loc["range"]["start"], pos(text, "scale(x"));
    let invalid = json!([{"range":range(pos(text,"abc"),pos(text,"abc")),"text":"x"},{"range":{"start":{"line":0,"character":4},"end":{"line":0,"character":5}},"text":"bad"}]);
    assert!(change(&mut s, SCRIPT, 2, invalid).is_empty());
    let edits = json!([{"range":range(pos(text,"abc"),pos(text,"\r\nfn")),"rangeLength":3,"text":"ok"},{"range":range(pos(text,"fn scale"),pos(text,"fn scale")),"text":"effect Bad { sample { unknown } }\n"}]);
    let updates = change(&mut s, SCRIPT, 2, edits.clone());
    assert!(
        !updates[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(change(&mut s, SCRIPT, 2, edits).is_empty());
    let changed = text.replace("fn scale", "effect Bad { sample { unknown } }\nfn scale");
    let loc = request(
        &mut s,
        "textDocument/definition",
        at(SCRIPT, pos(&changed, "scale(")),
    );
    assert_eq!(loc["range"]["start"], pos(&changed, "scale(x"));
    assert_eq!(
        change(&mut s, SCRIPT, 3, json!([{"text":text}]))[0]["params"]["diagnostics"],
        json!([])
    );
}

#[test]
fn definitions_aliases_parameter_names_and_rename_share_current_links() {
    let mut s = server();
    open(
        &mut s,
        ROOT,
        "import seq from <show.data.donder>; Project p { format: 10, description: none, layout: world, routes: [] } Layout world { description: none, root: [strip], items: [Group { name: strip, description: none, members: [] }] }",
    );
    open(&mut s, SHOW, DATA);
    let messages = open(&mut s, SCRIPT, LIB);
    for msg in &messages {
        assert_eq!(msg["params"]["diagnostics"], json!([]), "{msg}")
    }
    for (token, uri, source, definition) in [
        ("Halo", SCRIPT, LIB, "Halo"),
        ("strength", SCRIPT, LIB, "strength:"),
        ("fx.", SHOW, DATA, "fx from"),
        ("lit,", SHOW, DATA, "lit, description"),
    ] {
        let response = request(
            &mut s,
            "textDocument/definition",
            at(SHOW, pos(DATA, token)),
        );
        assert_eq!(response["uri"], uri, "{token} {response}");
        assert_eq!(response["range"]["start"], pos(source, definition));
    }
    let def = request(
        &mut s,
        "textDocument/definition",
        at(SHOW, pos(DATA, "strip")),
    );
    assert_eq!(def["uri"], ROOT);
    let mut p = at(SHOW, pos(DATA, "strength"));
    p["context"] = json!({"includeDeclaration":true});
    let refs = request(&mut s, "textDocument/references", p.clone());
    assert_eq!(refs.as_array().unwrap().len(), 3, "{refs}");
    p["newName"] = json!("glow_amount");
    let edit = request(&mut s, "textDocument/rename", p);
    assert_eq!(edit["changes"][SCRIPT].as_array().unwrap().len(), 2);
    assert_eq!(edit["changes"][SHOW].as_array().unwrap().len(), 1);
    change(
        &mut s,
        SCRIPT,
        2,
        json!([{"text":LIB.replace("Halo","Shine")}]),
    );
    assert!(
        request(
            &mut s,
            "textDocument/definition",
            at(SHOW, pos(DATA, "Halo"))
        )
        .is_null()
    );
    let names = request(
        &mut s,
        "textDocument/completion",
        at(SHOW, pos(DATA, "Halo")),
    );
    assert!(
        names
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "Shine")
    );
    change(&mut s, SCRIPT, 3, json!([{"text":format!("\n{LIB}")}]));
    assert_eq!(
        request(
            &mut s,
            "textDocument/definition",
            at(SHOW, pos(DATA, "Halo"))
        )["range"]["start"]["line"],
        1
    );
}

#[test]
fn fixes_are_proposals_and_bad_data_recovers() {
    let mut s = server();
    let text = "Layout a { description: none root: [], items: [] }\nCurve b { description: none, points: [] }";
    let msgs = open(&mut s, SHOW, text);
    let issues = &msgs[0]["params"]["diagnostics"];
    let p = json!({"textDocument":{"uri":SHOW},"range":issues[0]["range"],"context":{"diagnostics":issues}});
    let one = request(&mut s, "textDocument/codeAction", p.clone());
    assert_eq!(one[0]["edit"]["changes"][SHOW][0]["newText"], ",");
    assert_eq!(one, request(&mut s, "textDocument/codeAction", p));
    let out = request(&mut s, "textDocument/documentSymbol", doc(SHOW));
    assert!(out.as_array().unwrap().iter().any(|s| s["name"] == "b"));
    assert_eq!(
        request(&mut s, "textDocument/formatting", doc(SHOW)),
        json!([])
    );
    change(
        &mut s,
        SHOW,
        2,
        json!([{"text":text.replace("none root","none, root")}]),
    );
    let formatted = request(&mut s, "textDocument/formatting", doc(SHOW));
    assert!(
        formatted[0]["newText"]
            .as_str()
            .unwrap()
            .contains("\n  root: [],")
    );
}
#[test]
fn presentation_completion_and_signature_use_source_and_builtin_catalog() {
    let mut s = server();
    let text = "-- 🎛\neffect Glow{sample{mix(#ff0000,#0000ff,pixel.fraction)}}";
    open(&mut s, SCRIPT, text);
    let hover = request(&mut s, "textDocument/hover", at(SCRIPT, pos(text, "mix")));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("mix(")
    );
    let sig = request(
        &mut s,
        "textDocument/signatureHelp",
        at(SCRIPT, pos(text, "pixel")),
    );
    assert_eq!(sig["activeParameter"], 2);
    assert_eq!(sig["signatures"].as_array().unwrap().len(), 2);
    let items = request(
        &mut s,
        "textDocument/completion",
        at(SCRIPT, pos(text, "fraction")),
    );
    assert!(
        items
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["label"] == "fraction")
    );
    let full = request(&mut s, "textDocument/semanticTokens/full", doc(SCRIPT));
    assert_eq!(
        &full["data"].as_array().unwrap()[..5],
        &[0, 0, 5, 0, 0].map(|x| json!(x))
    );
    let p = json!({"textDocument":{"uri":SCRIPT},"range":range(pos(text,"mix"),pos(text,"(#"))});
    let tokens = request(&mut s, "textDocument/semanticTokens/range", p);
    assert_eq!(tokens["data"], json!([1, 19, 3, 9, 1]));
    let result = request(&mut s, "textDocument/formatting", doc(SCRIPT));
    let formatted = result[0]["newText"].as_str().unwrap();
    assert!(
        formatted.contains("-- 🎛\neffect Glow {\n  sample {\n    mix("),
        "{formatted}"
    );
    change(&mut s, SCRIPT, 2, json!([{"text":formatted}]));
    assert_eq!(
        request(&mut s, "textDocument/formatting", doc(SCRIPT)),
        json!([])
    );
    assert!(request(&mut s, "shutdown", Value::Null).is_null());
    s.handle(json!({"method":"exit"}));
    assert!(s.exited());
}

#[test]
fn clip_bindings_operator_inputs_and_gradient_references() {
    let mut s = server();
    let lib="effect Halo { param strength: float in 0.0..1.0 = 0.1; param palette: gradient; sample { palette[progress] * strength } }
operator Adjust { input source; sample { source } }";
    let data=DATA.replace("strength: 0.8","strength: 0.8, palette: blue")
        .replace("nodes: [], edges: []","nodes: [OperatorNode { name: adjust, operator: fx.Adjust, params: {}, position: (0, 0) }], edges: [Edge { from: layers.lit, to: adjust.source }]")
        .replace("], graph:", "Clip { name: driver, description: none, target: strip, placement: Timed { start: 0s, duration: 1s }, content: Automation { curve: Curve { points: [(0.0, 1.0)] }, bindings: [Bound { binding: ClipParam { clip: glow, param: strength }, window: (0,1) }] } } ], graph:")
        + "\nGradient blue { description: none, space: LinearRgb, stops: [(0.0,#0000ff)] }";
    open(&mut s, SCRIPT, lib);
    open(&mut s, SHOW, &data);
    for (needle, uri, expected) in [
        ("source", SCRIPT, pos(lib, "source;")),
        ("strength", SCRIPT, pos(lib, "strength:")),
        ("blue }", SHOW, pos(&data, "blue {")),
        ("glow,", SHOW, pos(&data, "glow, description")),
        ("lit,", SHOW, pos(&data, "lit, description")),
    ] {
        let response = request(
            &mut s,
            "textDocument/definition",
            at(SHOW, pos(&data, needle)),
        );
        assert_eq!(response["uri"], uri, "{needle} {response}");
        assert_eq!(response["range"]["start"], expected, "{needle}");
    }
}

#[test]
fn script_quick_fix_and_lexical_rename_are_side_effect_free() {
    let mut s = server();
    let script = "effect needs_name { sample { #ffffff } }\nfn plus(x: float) -> float { let extra = 1.0; x + extra }";
    let issues = &open(&mut s, SCRIPT, script)[0]["params"]["diagnostics"];
    let action = json!({"textDocument":{"uri":SCRIPT},"range":issues[0]["range"]});
    let fixes = request(&mut s, "textDocument/codeAction", action.clone());
    assert_eq!(
        fixes[0]["edit"]["changes"][SCRIPT][0]["newText"],
        "NeedsName"
    );
    assert_eq!(fixes, request(&mut s, "textDocument/codeAction", action));
    let mut p = at(SCRIPT, pos(script, "extra"));
    p["newName"] = json!("offset");
    let edits = request(&mut s, "textDocument/rename", p.clone());
    assert_eq!(edits["changes"][SCRIPT].as_array().unwrap().len(), 2);
    p["newName"] = json!("x");
    let replies = s.handle(json!({"id":5,"method":"textDocument/rename","params":p}));
    assert!(replies[0].get("error").is_some());
}
