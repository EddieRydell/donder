#![deny(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::expect_used,
        clippy::panic,
        clippy::todo,
        clippy::unimplemented,
        clippy::unwrap_used
    )
)]

pub mod dto;
mod editor_projection;
mod workspace_projection;
pub use editor_projection::{descriptor_for_path, generated_source_texts};
pub use workspace_projection::{recovery_workspace_entries, workspace_entries};
mod gui;
pub mod source_commands;
mod source_documents;

pub use gui::model::curve_points as audio_curve_points;
pub use gui::model::{new_object_name, object_id_from_gui, source_identity_from_gui};
pub use gui::{
    DeletedMember, GuiEditOutcome, GuiMutationError, ResolvedGuiObject, affected_paths, apply_edit,
    blocked, check_edit, copy_selection, cut_selection, gui_editor_order, gui_element,
    matching_sequence_clips, open_fixture_definition, paste, project_gui_document,
    project_gui_document_change, refusal, renamed_file, repair_changes, resolve_request,
    sequence_clip_details,
};
pub use source_documents::document_for_editor_path;

mod audio_curve;
pub mod exports;
pub use audio_curve::preview_audio_curve;
mod history;
pub use history::EditHistory;
mod search;
pub use search::ProjectSearch;
