//! Local authoring protocol. A session is selected by PID, never by a
//! project path. The capability lives outside the project, in the user profile.
use super::{GuiEdit, PlaybackRange, PreviewExport, SequenceParamValue};
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Serialize, Deserialize)]
pub struct DesktopEndpoint {
    pub port: u16,
    pub token: String,
}

impl DesktopEndpoint {
    pub fn directory() -> std::io::Result<std::path::PathBuf> {
        std::env::home_dir()
            .map(|home| home.join(".donder").join("sessions"))
            .ok_or_else(|| std::io::Error::other("Cannot locate the user's home directory."))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AuthoringAction {
    /// A missing argument object asks the running host for its binding metadata.
    Binding {
        name: Option<String>,
        arguments: Option<String>,
    },
    Context {
        range: Option<PlaybackRange>,
        effects: bool,
        graph: bool,
    },
    Select {
        revision: String,
        ids: Vec<u32>,
    },
    Move {
        revision: String,
        seconds: f64,
    },
    Set {
        revision: String,
        name: String,
        value: SequenceParamValue,
    },
    Edit {
        revision: String,
        edits: Vec<GuiEdit>,
    },
    Preview {
        export: Option<PreviewExport>,
    },
}
