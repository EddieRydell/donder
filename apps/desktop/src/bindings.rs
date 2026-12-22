use specta_typescript::semantic;
use tauri_specta::Builder;

pub(crate) fn builder() -> Builder<tauri::Wry> {
    crate::commands::register(
        Builder::<tauri::Wry>::new()
            .events(crate::events::events())
            .semantic_types(semantic::Configuration::default().enable_lossless_floats())
            .constant(
                "ACCESS_POINT_PASSWORD",
                donder_device_protocol::ACCESS_POINT_PASSWORD,
            ),
    )
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    fn committed() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("frontend/src/generated/bindings.ts")
    }

    fn export(path: &Path) {
        super::builder()
            .export(specta_typescript::Typescript::default(), path)
            .unwrap();
    }

    #[test]
    #[ignore = "explicit code generation via pnpm generate:bindings"]
    fn write_bindings() {
        export(&committed());
    }

    #[test]
    fn generated_bindings_are_current() {
        let dir = tempfile::tempdir().unwrap();
        let generated = dir.path().join("bindings.ts");
        export(&generated);
        let read = |path| fs_err::read_to_string(path).unwrap().replace("\r\n", "\n");
        assert!(
            read(generated) == read(committed()),
            "Run pnpm generate:bindings and commit the updated bindings"
        );
    }
}
