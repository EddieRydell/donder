use std::collections::BTreeSet;
use std::sync::Arc;

use donder_project_io::ProjectSession;

#[derive(Clone)]
pub(crate) struct GuiHistoryEntry {
    pub(crate) before: Arc<ProjectSession>,
    pub(crate) after: Arc<ProjectSession>,
    pub(crate) affected_paths: BTreeSet<String>,
}

pub(crate) type GuiHistory = donder_editor::EditHistory<GuiHistoryEntry>;
