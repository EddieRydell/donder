//! One command inventory drives both invocation and TypeScript export.
use crate::{AppChanged, CloseRequested, PreviewSpacePressed, TransportChanged};
use tauri_specta::{Builder, ErrorHandlingMode, collect_commands, collect_events};

pub(crate) fn api() -> Builder<tauri::Wry> {
    Builder::new()
        // The only pointer-sized integers on this boundary are ordinals
        // and sizes in in-memory project data. Revision tokens are strings.
        .dangerously_cast_bigints_to_number()
        // Document and transport coordinates are finite. Missing values at
        // this boundary are explicit Options, never NaN or infinity.
        .semantic_types(
            specta_typescript::semantic::Configuration::empty().enable_lossless_floats(),
        )
        .error_handling(ErrorHandlingMode::Throw)
        .constant(
            "ACCESS_POINT_PASSWORD",
            donder_device_protocol::ACCESS_POINT_PASSWORD,
        )
        .commands(collect_commands![
            crate::current,
            crate::project::open_file,
            crate::project::open_object,
            crate::project::move_tab,
            crate::project::document_text,
            crate::project::update_document,
            crate::project::apply_document_edits,
            crate::project::save_all,
            crate::project::reconcile_external_files,
            crate::project::resolve_external_conflict,
            crate::project::include_document,
            crate::project::choose_new_project_parent_directory,
            crate::project::choose_profile_directory,
            crate::project::choose_project_directory,
            crate::project::transition,
            crate::project::update_app_settings,
            crate::project::set_editor_view_mode,
            crate::project::toggle_project_tree,
            crate::project::save_view_state,
            crate::project::search_project,
            crate::project::create_file,
            crate::project::create_directory,
            crate::project::plan_delete_path,
            crate::project::delete_path,
            crate::project::plan_workspace_path_change,
            crate::project::apply_workspace_path_change,
            crate::authoring::get_gui_document,
            crate::authoring::get_sequence_clip_details,
            crate::authoring::match_sequence_clips,
            crate::authoring::check_gui_edit,
            crate::authoring::apply_gui_edit,
            crate::authoring::confirm_edit,
            crate::authoring::undo_active_edit,
            crate::authoring::redo_active_edit,
            crate::authoring::copy_sequence_selection,
            crate::authoring::cut_sequence_selection,
            crate::authoring::paste_sequence,
            crate::authoring::choose_image_file,
            crate::authoring::choose_font_file,
            crate::authoring::choose_sequence_audio,
            crate::authoring::sync_authoring,
            crate::language::language_message,
            crate::sequence_clip_raster::sequence_clip_rasters,
            crate::exports::sequence_export_options,
            crate::exports::export_show_file,
            crate::exports::export_fseq_file,
            crate::preview::set_preview_window_open,
            crate::preview::files::export_preview_file,
            crate::audio::load_sequence_audio,
            crate::audio::unload_audio,
            crate::audio::audio_play,
            crate::audio::audio_pause,
            crate::audio::audio_stop,
            crate::audio::audio_seek,
            crate::audio::audio_set_range,
            crate::audio::audio_set_looping,
            crate::audio::audio_rewind_to_zero,
            crate::audio::audio_set_playback_speed,
            crate::audio::analysis::detect_sequence_beats,
            crate::audio::analysis::preview_audio_curve,
            crate::output::commands::perform_snapshot,
            crate::output::commands::start_performing,
            crate::output::commands::stop_performing,
            crate::output::commands::perform_key,
            crate::output::commands::release_perform_keys,
            crate::output::commands::set_live_output_active,
            crate::output::commands::start_output_test,
            crate::output::commands::learn_input,
            crate::output::commands::cancel_input_learn,
            crate::device::watch_devices,
            crate::device::rename_device,
            crate::device::set_device_network
        ])
        .events(collect_events![
            AppChanged,
            CloseRequested,
            PreviewSpacePressed,
            TransportChanged
        ])
}

#[cfg(test)]
fn bindings_path() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src/generated/bindings.ts")
}
#[test]
#[ignore = "regenerates the checked-in frontend bindings"]
fn generated_bindings() {
    api()
        .export(specta_typescript::Typescript::default(), bindings_path())
        .unwrap();
}
#[test]
fn bindings_are_current() {
    let dir =
        tempfile::tempdir_in(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .unwrap();
    let path = dir.path().join("bindings.ts");
    api()
        .export(specta_typescript::Typescript::default(), &path)
        .unwrap();
    let source = fs_err::read_to_string(bindings_path()).expect("Run pnpm generate:bindings");
    assert!(
        source.replace("\r\n", "\n") == fs_err::read_to_string(path).unwrap().replace("\r\n", "\n"),
        "Run pnpm generate:bindings"
    );
}
