//! Shared language service for Monaco and standard LSP clients.
//! Transports only have to decode, deliver and send JSON-RPC messages.
#![forbid(unsafe_code)]

use serde_json::{Value, json};

mod document;
mod index;
mod service;

#[derive(Default)]
pub struct Server {
    workspace: index::Workspace,
    shutdown: bool,
    exited: bool,
}

impl Server {
    pub fn new() -> Self {
        Self::default()
    }

    /// Process one JSON-RPC message in order. A single update can publish
    /// diagnostics for several documents, including ones without errors.
    pub fn handle(&mut self, message: Value) -> Vec<Value> {
        let mut messages = vec![];
        let method = message["method"].as_str().unwrap_or_default();
        let result = self.dispatch(method, &message["params"], &mut messages);
        if let Some(id) = message.get("id") {
            messages.push(match result {
                Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
                Err((code, message)) => {
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
                }
            });
        }
        messages
    }

    pub fn exited(&self) -> bool {
        self.exited
    }
}
