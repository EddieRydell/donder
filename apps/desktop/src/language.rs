//! Monaco uses the same JSON-RPC handler as the CLI. The frontend orders
//! messages per session. Never publish a response to a different project.
use crate::{Host, Result};
use donder_language_server::Server;
use tauri::{AppHandle, Manager};

#[derive(Default)]
pub(crate) struct Analysis {
    epoch: String,
    server: Server,
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn language_message(
    app: AppHandle,
    epoch: String,
    message: String,
) -> Result<Vec<String>> {
    tauri::async_runtime::spawn_blocking(move || {
        let host = app.state::<Host>();
        let mut worker = host.language.lock().map_err(|e| e.to_string())?;
        if host.lock()?.project.epoch() != epoch {
            return Err("The language session has ended".into());
        }
        let message =
            serde_json::from_str::<serde_json::Value>(&message).map_err(|e| e.to_string())?;
        if worker.epoch != epoch || message["method"] == "initialize" {
            *worker = Analysis {
                epoch: epoch.clone(),
                server: Server::new(),
            };
        }
        let replies = worker.server.handle(message);
        if host.lock()?.project.epoch() != epoch {
            return Err("The project changed during analysis".into());
        }
        Ok(replies.into_iter().map(|reply| reply.to_string()).collect())
    })
    .await
    .map_err(|e| e.to_string())?
}
