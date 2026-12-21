//! End-to-end CLI contracts including an editor in a different process.
use donder_editor::{Command as Request, Focus, Response, Workspace, attach};
use donder_model::data::Target;
use donder_project_io::load;
use serde_json::{Value, json};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}
fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_donder"))
}
fn ok(o: Output) -> String {
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8(o.stdout).unwrap()
}
fn disk() -> Command {
    let mut c = cli();
    c.arg("-p").arg(repo().join("examples/starter"));
    c
}
fn attachment() -> Command {
    let mut c = cli();
    c.arg("--attach").arg(std::process::id().to_string());
    c
}
fn attached(args: &[&str]) -> Value {
    serde_json::from_str(&ok(attachment().args(args).output().unwrap())).unwrap()
}
#[test]
fn attached_selection_batches_and_disk_do_not_cross() {
    let data = load(repo().join("examples/starter")).unwrap();
    let id = data.find(Target::Sequence, "layer_test").unwrap();
    let mut w = Workspace::new(data);
    w.set_focus(Focus {
        object: Some(id),
        playhead: 59.,
        ..Default::default()
    })
    .unwrap();
    let state = Arc::new(Mutex::new(w));
    let editor = state.clone();
    let _listener = attach::listen(move |command| {
        let response = editor
            .lock()
            .unwrap()
            .command(command)
            .map_err(|e| e.to_string())?;
        match response {
            Response::Data(v) => Ok(v),
            Response::Preview {
                session,
                sequence,
                request,
            } => {
                assert!(editor.try_lock().is_ok());
                assert_eq!(sequence, id);
                assert_eq!(request.at, Some(59.));
                assert!(session.documents().any(|(_, d)| d.dirty()));
                Ok(json!({"at":request.at}))
            }
        }
    })
    .unwrap();
    let sessions: Value =
        serde_json::from_str(&ok(cli().arg("sessions").output().unwrap())).unwrap();
    assert!(
        sessions
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["pid"] == std::process::id())
    );
    let c = attached(&[
        "context",
        "--from",
        "58s",
        "--to",
        "61s",
        "--graph",
        "--effects",
    ]);
    assert_eq!(c["sequence"], "layer_test");
    let spin = c["clips"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "spin")
        .unwrap();
    let revision = c["revision"].as_str().unwrap();
    let selection = attached(&["select", "--revision", revision, &spin["id"].to_string()]);
    let stale = attachment()
        .args(["move", "--revision", revision, "0.05"])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("Stale revision"));
    let moved = attached(&[
        "move",
        "--revision",
        selection["revision"].as_str().unwrap(),
        "-0.05",
    ]);
    let set = attached(&[
        "set",
        "--revision",
        moved["revision"].as_str().unwrap(),
        "reverse",
        "false",
    ]);
    assert_eq!(set["clips"][0]["params"]["reverse"]["value"], false);
    let updated = set["revision"].as_str().unwrap();
    let rename = json!({"type":"put","sites":[{"member":{"type":"clip","id":1},"field":{"type":"name"}}],"value":{"type":"text","text":"renamed"}});
    serde_json::from_value::<donder_editor::dto::GuiEdit>(rename.clone()).unwrap();
    let mut child = attachment()
        .args(["edit", "--revision", updated])
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    write!(child.stdin.take().unwrap(), "{}", json!([rename, rename])).unwrap();
    assert!(!child.wait().unwrap().success());
    assert_eq!(attached(&["context"])["revision"], updated);
    assert_eq!(attached(&["preview", "-o", "playhead.png"])["at"], 59.);
    let mut w = state.lock().unwrap();
    assert_eq!(w.history(), (2, 0));
    w.undo().unwrap();
    w.undo().unwrap();
    assert!(!w.session().documents().any(|(_, d)| d.dirty()));
    drop(w);
    assert!(!cli().arg("context").output().unwrap().status.success());
    assert!(ok(disk().arg("check").output().unwrap()).contains("13 loaded documents"));
    assert!(matches!(
        state.lock().unwrap().command(Request::Info),
        Ok(Response::Data(_))
    ));
}
#[test]
fn disk_frames_use_the_documented_range_and_target_order() {
    let o = disk()
        .args([
            "render",
            "layer_test",
            "--from",
            "0",
            "--to",
            "0.02",
            "--step",
            "0.02",
            "--target",
            "output_01",
            "--target",
            "output_01",
        ])
        .output()
        .unwrap();
    assert_eq!(
        ok(o).replace("\r\n", "\n"),
        concat!(
            "layer_test @ 0s (frame 0)\n  output_01 (113): #fff0d8 #000000\u{d7}112\n",
            "layer_test @ 0.02s (frame 2)\n  output_01 (113): #f0cca4 #f7dcba #fdecd2 #000000\u{d7}110\n"
        )
    );
}
#[test]
fn stdio_language_server_preserves_message_boundaries() {
    let mut child = cli()
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut requests = child.stdin.take().unwrap();
    for msg in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        json!({"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}),
        json!({"jsonrpc":"2.0","method":"exit","params":null}),
    ] {
        let text = msg.to_string();
        write!(requests, "Content-Length: {}\r\n\r\n{text}", text.len()).unwrap();
    }
    drop(requests);
    let out = ok(child.wait_with_output().unwrap());
    assert_eq!(out.matches("Content-Length:").count(), 2);
    assert!(out.contains("definitionProvider"));
}

#[test]
fn video_export_has_its_own_rate_and_exclusive_range() {
    use donder_editor::{Preview, PreviewRange};
    use donder_values::Tick;
    let mut movie = Preview {
        output: "clip.MP4".into(),
        at: None,
        from: Some(0.02),
        to: Some(0.12),
        fps: None,
    };
    assert_eq!(
        movie.range().unwrap(),
        PreviewRange::Video {
            from: Tick(20_000),
            to: Some(Tick(120_000)),
            fps: 30
        }
    );
    movie.fps = Some(121);
    assert!(movie.range().is_err());
    movie.fps = Some(120);
    movie.to = movie.from;
    assert!(movie.range().is_err());
}

#[test]
fn starter_mark_wipe_counts_the_first_beat_and_crosses_the_last_strip_as_a_unit() {
    let rendered = ok(disk()
        .args([
            "render",
            "layer_test",
            "--at",
            "4",
            "--at",
            "4.25",
            "--at",
            "6",
            "--target",
            "output_01",
            "--target",
            "output_12",
            "--target",
            "output_30",
        ])
        .output()
        .unwrap());
    let frames = rendered.split("layer_test @ ").skip(1).collect::<Vec<_>>();
    assert_eq!(frames.len(), 3);
    assert!(frames[0].contains("output_01 (113): #fff0d8 #000000\u{d7}112"));
    assert!(frames[1].contains("output_12 (113): #010000\u{d7}113"));
    assert!(frames[2].contains("output_30 (113): #fff0d8\u{d7}113"));
}
