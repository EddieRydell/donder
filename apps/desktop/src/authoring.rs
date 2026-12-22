//! One authenticated request at a time, on loopback only. An attached GUI
//! client has the local editor's privileges. Preview streams back to the CLI.
use crate::desktop_state::DesktopState;
use crate::events::{self, AuthoringRequested};
use donder_editor::dto::{
    AuthoringAction, DesktopEndpoint, GuiDocumentRequest, PreviewAppearance, PreviewExport,
};
use std::io::{self, BufRead, Read, Seek, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::{Mutex, mpsc};
use std::time::Duration;
use tauri::{AppHandle, Manager};

// None transfers the final exit to the listener so it can acknowledge the
// successful close before the webview and loopback connection disappear.
type Reply = Result<Option<String>, String>;
struct Pending {
    id: String,
    closing: bool,
    sender: mpsc::SyncSender<Reply>,
}

#[derive(Default)]
pub(crate) struct Connection(Mutex<Option<Pending>>);

impl Connection {
    pub(crate) fn reply(&self, id: String, result: Option<String>, error: Option<String>) {
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if pending.as_ref().is_some_and(|p| p.id == id)
            && let Some(p) = pending.take()
        {
            let _ = p.sender.send(
                result
                    .map(Some)
                    .ok_or_else(|| error.unwrap_or_else(|| "Empty editor reply.".into())),
            );
        }
    }

    pub(crate) fn finish_attached_close(&self) -> bool {
        let mut pending = self.0.lock().unwrap_or_else(|e| e.into_inner());
        pending
            .take_if(|p| p.closing)
            .is_some_and(|p| p.sender.send(Ok(None)).is_ok())
    }

    fn request(&self, app: &AppHandle, action: AuthoringAction) -> Reply {
        let id = uuid::Uuid::new_v4().to_string();
        let (sender, receiver) = mpsc::sync_channel(1);
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Pending {
            id: id.clone(),
            closing: matches!(&action, AuthoringAction::Binding { name: Some(name), arguments: Some(_) } if name == "completeClose"),
            sender,
        });
        events::send(app, AuthoringRequested { id, action });
        let result = receiver.recv_timeout(Duration::from_secs(60));
        self.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        result.map_err(|_| "No editor response. Check context before retrying.".to_string())?
    }
}

/// The secret is readable only through the local user's profile. Temp files
/// are mode 0600 on Unix and inherit the profile ACL on Windows.
pub(crate) fn listen(app: &AppHandle) -> io::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let endpoint = DesktopEndpoint {
        port: listener.local_addr()?.port(),
        token: uuid::Uuid::new_v4().to_string(),
    };
    let dir = DesktopEndpoint::directory()?;
    fs_err::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut file, &endpoint)?;
    file.persist(dir.join(std::process::id().to_string()))
        .map_err(|e| e.error)?;
    let handle = app.clone();
    std::thread::Builder::new()
        .name("donder-attach".into())
        .spawn(move || {
            for mut stream in listener.incoming().flatten() {
                if let Err(error) = serve(&handle, &endpoint.token, &mut stream) {
                    let _ = writeln!(stream, "{}", serde_json::json!({"error":error.to_string()}));
                }
            }
        })?;
    Ok(())
}

fn serve(app: &AppHandle, token: &str, stream: &mut TcpStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(30)))?;
    let mut secret = [0; 36];
    stream.read_exact(&mut secret)?;
    if secret != token.as_bytes() {
        return Ok(());
    }
    let mut request = String::new();
    io::BufReader::new(stream.take(8 * 1024 * 1024)).read_line(&mut request)?;
    if !request.ends_with('\n') {
        return Err(io::Error::other("Incomplete or oversized command."));
    }
    let state = app.state::<DesktopState>();
    if request == "session\n" {
        let snapshot = state.snapshot();
        return writeln!(
            stream,
            "{}",
            serde_json::json!({"project":snapshot.project_root, "active":snapshot.active_file})
        );
    }
    if let Some(command) = request.strip_prefix("source ") {
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            tool: String,
            arguments: String,
        }
        let command: Request = serde_json::from_str(command)?;
        let command =
            donder_editor::source_commands::Command::parse(&command.tool, &command.arguments)
                .map_err(io::Error::other)?;
        let response = state.source_command(command).map_err(io::Error::other)?;
        return writeln!(stream, "{response}");
    }
    let action: AuthoringAction = serde_json::from_str(&request)?;
    let preview = matches!(action, AuthoringAction::Preview { .. });
    let Some(response) = app
        .state::<Connection>()
        .request(app, action)
        .map_err(io::Error::other)?
    else {
        let written = writeln!(stream, "null");
        app.exit(0);
        return written;
    };
    if !preview {
        return writeln!(stream, "{response}");
    }
    let (epoch, request, appearance, export): (
        u32,
        GuiDocumentRequest,
        PreviewAppearance,
        PreviewExport,
    ) = serde_json::from_str(&response)?;
    let mut file = tempfile::tempfile()?;
    state
        .prepare_attached_preview(epoch, &request, appearance, export, &mut file)
        .map_err(io::Error::other)?;
    file.rewind()?;
    writeln!(
        stream,
        "{}",
        serde_json::json!({"bytes":file.metadata()?.len()})
    )?;
    io::copy(&mut file, stream)?;
    Ok(())
}
