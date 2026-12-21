//! A references request must visit a closed, deferred show even when
//! there is a mutual import and the editor opened only the library.
use donder_language_server::Server;
use serde_json::{Value, json};
use std::path::Path;
use url::Url;

#[test]
fn starter_layout_routes_effects_and_live_controls_resolve_from_disk() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("examples/starter");
    let root = Url::from_directory_path(&dir).unwrap();
    let mut server = Server::new();
    server.handle(json!({"id":0,"method":"initialize","params":{"rootUri":root.as_str()}}));
    for file in [
        "project.data.donder",
        "layouts/outputs.data.donder",
        "consoles/jam.data.donder",
        "sequences/layer_test.data.donder",
    ] {
        let uri = root.join(file).unwrap();
        let text = fs_err::read_to_string(dir.join(file)).unwrap();
        let messages = server.handle(json!({"method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri.as_str(),"version":1,"text":text}}}));
        let current = messages
            .iter()
            .find(|msg| msg["params"]["uri"] == uri.as_str())
            .unwrap();
        assert_eq!(current["params"]["diagnostics"], json!([]), "{file}");
    }
}

#[test]
fn lookup_visits_deferred_closed_files_and_obeys_watcher_updates() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/rebuild")
        .join(format!("language-{}", std::process::id()));
    fs_err::create_dir_all(&dir).unwrap();
    let uri = Url::from_directory_path(fs_err::canonicalize(&dir).unwrap()).unwrap();
    let file = |name: &str| uri.join(name).unwrap().to_string();
    let library = file("effects.donder");
    let show = file("first show.data.donder");
    fs_err::write(dir.join("project.data.donder"),"import demo from <first show.data.donder>; Project p { format: 10, description: none, layout: world, routes: [] } Layout world { description: none, root: [], items: [] }").unwrap();
    let source = "import fx from <effects.donder>; import root from <project.data.donder>; Sequence s { description: none, duration: 1s, frame_rate: 25, audio: none, marks: [], layers: [], clips: [ Clip { name: c, description: none, target: a, placement: Timed { start: 0s, duration: 1s }, content: Effect { layer: a, scope: WholeTarget, effect: fx.Halo, params: {} } } ], graph: Graph { nodes: [], edges: [] } }";
    let text = source.replace(
        "description: none,",
        &format!("description: none,{}", " ".repeat(33000)),
    );
    fs_err::write(dir.join("first show.data.donder"), &text).unwrap();
    assert!(donder_project_io::analysis::header(&text).is_some());
    let mut s = Server::default();
    s.handle(json!({"id":0,"method":"initialize","params":{"rootUri":uri.as_str()}}));
    s.handle(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":library,"version":1,"text":"effect Halo { sample { #ffffff } }"}}}));
    let request = json!({"method":"textDocument/references","id":1,"params":{"textDocument":{"uri":library},"position":{"line":0,"character":8},"context":{"includeDeclaration":false}}});
    let result = s.handle(request.clone());
    assert_eq!(result[0]["result"][0]["uri"], show, "{result:?}");
    fs_err::write(
        dir.join("first show.data.donder"),
        text.replace("fx.Halo", "fx.Shine"),
    )
    .unwrap();
    s.handle(json!({"method":"workspace/didChangeWatchedFiles","params":{"changes":[]}}));
    assert_eq!(s.handle(request)[0]["result"], Value::Array(vec![]));
    fs_err::remove_file(dir.join("first show.data.donder")).unwrap();
    fs_err::remove_file(dir.join("project.data.donder")).unwrap();
    fs_err::remove_dir(dir).unwrap();
}
