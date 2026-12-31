use donder_editor::dto::{AppSettings, KeyBinding, WorkspaceLayoutState};

pub(crate) fn sanitize_workspace_layout(state: WorkspaceLayoutState) -> WorkspaceLayoutState {
    WorkspaceLayoutState {
        sidebar_width_px: clamp_f32(state.sidebar_width_px, 220.0, 520.0),
        inspector_width_px: clamp_f32(state.inspector_width_px, 240.0, 560.0),
        sidebar_collapsed: state.sidebar_collapsed,
        inspector_collapsed: state.inspector_collapsed,
        active_sidebar_view: state.active_sidebar_view,
    }
}

fn clamp_f32(value: f32, min: f32, max: f32) -> f32 {
    if !value.is_finite() {
        return min;
    }
    value.clamp(min, max)
}

/// Settings arrive as JSON, which has no non-finite numbers.
pub(crate) fn sanitize_app_settings(mut settings: AppSettings) -> AppSettings {
    settings.preview.background_color = sanitize_hex_color(&settings.preview.background_color);
    settings.preview.unlit_color = sanitize_hex_color(&settings.preview.unlit_color);
    settings.preview.minimum_radius_pixels =
        clamp_f32(settings.preview.minimum_radius_pixels, 1.0, 12.0);
    settings.code_editor.font_size = settings.code_editor.font_size.clamp(10, 24);
    settings.sequence_initial_px_per_second =
        settings.sequence_initial_px_per_second.clamp(20.0, 12000.0);
    settings.sequence_initial_lane_height_px =
        settings.sequence_initial_lane_height_px.clamp(24.0, 120.0);
    settings.clip_raster.max_rows = settings.clip_raster.max_rows.clamp(1, 200);
    let clip_match = &mut settings.sequence_clip_match;
    for time in [
        &mut clip_match.start,
        &mut clip_match.end,
        &mut clip_match.duration,
    ] {
        time.tolerance_seconds = time.tolerance_seconds.clamp(0.0, 10.0);
    }
    // One binding per command, the latest winning; a shortcut needs a key.
    let mut keybindings: Vec<KeyBinding> = Vec::with_capacity(settings.keybindings.len());
    for mut binding in settings.keybindings.into_iter().rev() {
        if keybindings
            .iter()
            .any(|kept| kept.command == binding.command)
        {
            continue;
        }
        binding
            .shortcuts
            .retain(|shortcut| !shortcut.key.is_empty());
        keybindings.push(binding);
    }
    keybindings.reverse();
    settings.keybindings = keybindings;
    settings
}

fn sanitize_hex_color(value: &str) -> String {
    let trimmed = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if trimmed.len() == 6 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        format!("#{}", trimmed.to_ascii_lowercase())
    } else {
        "#000000".into()
    }
}
