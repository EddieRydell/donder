//! The window and offline previews share the same geometry, camera and GPU pipeline.
mod geometry;
mod renderer;
mod scene;
mod video;

pub use geometry::PreviewGeometry;
pub use renderer::{PreviewRenderer, PreviewRendererError};
pub use scene::{
    PreviewColor, PreviewInstance, PreviewOrbit, PreviewScene, PreviewSize, PreviewStyle,
    PreviewStyleError, PreviewView,
};
pub use video::PreviewExporter;

/// Publish only finished renders. Interrupted or concurrent exports never
/// share a partial file or truncate a previous successful preview.
pub fn save_preview(
    path: &camino::Utf8Path,
    write: impl FnOnce(&mut std::io::BufWriter<&mut std::fs::File>) -> Result<(), String>,
) -> Result<(), String> {
    use std::io::Write;
    let error = |e| format!("Could not save {path}: {e}");
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing output directory.")?)
            .map_err(error)?;
    {
        let mut writer = std::io::BufWriter::new(file.as_file_mut());
        write(&mut writer)?;
        writer.flush().map_err(error)?;
    }
    file.persist(path).map_err(|e| error(e.error))?;
    Ok(())
}
