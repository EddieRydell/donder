//! A canvas in the editor worker, driven by the same scene, camera and pipeline as desktop.
use super::Editor;
use donder_preview::{
    PreviewColor, PreviewGeometry, PreviewInstance, PreviewOrbit, PreviewRenderer, PreviewScene,
    PreviewSize, PreviewStyle, PreviewView,
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Preview {
    renderer: PreviewRenderer,
    surface: wgpu::Surface<'static>,
    scene: Option<PreviewScene>,
    colors: Vec<PreviewColor>,
    style: PreviewStyle,
}
#[wasm_bindgen]
impl Preview {
    pub async fn create(
        canvas: web_sys::OffscreenCanvas,
        appearance: String,
    ) -> Result<Preview, String> {
        let style = PreviewStyle::from_appearance(
            serde_json::from_str(&appearance).map_err(|e| e.to_string())?,
        )?;
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let size = PreviewSize::nonzero(canvas.width(), canvas.height());
        let surface = instance
            .create_surface(wgpu::SurfaceTarget::OffscreenCanvas(canvas))
            .map_err(|e| e.to_string())?;
        let renderer =
            PreviewRenderer::new(&instance, &surface, size, wgpu::PowerPreference::LowPower)
                .await
                .map_err(|e| e.to_string())?;
        Ok(Self {
            renderer,
            surface,
            style,
            scene: None,
            colors: Vec::new(),
        })
    }
    pub fn draw(
        &mut self,
        editor: &mut Editor,
        name: &str,
        revision: u32,
        seconds: f64,
        view: &[f32],
    ) -> Result<(), String> {
        let &[width, height, yaw, pitch, zoom] = view else {
            return Err("Invalid preview view.".into());
        };
        if editor.playback.as_ref().is_none_or(|p| p.name != name) {
            editor.compile(name)?;
        }
        if self
            .scene
            .as_ref()
            .is_none_or(|s| s.revision != u64::from(revision))
        {
            let geometry = PreviewGeometry::from_project(editor.session()?.project());
            self.scene = Some(PreviewScene::new(
                revision.into(),
                geometry
                    .instances
                    .into_iter()
                    .map(|position_radius| PreviewInstance { position_radius })
                    .collect(),
            ));
        }
        let scene = self.scene.as_ref().ok_or("Missing scene.")?;
        let size = PreviewSize::nonzero(width as u32, height as u32);
        let Some(output) = self
            .renderer
            .acquire(&self.surface, size)
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let playback = editor.playback.as_mut().ok_or("Missing sequence.")?;
        let ticks = ((seconds * 1_000_000.0) as u32).min(
            playback
                .player
                .prepared()
                .duration()
                .as_ticks()
                .saturating_sub(1),
        );
        let frame = playback
            .player
            .evaluate(donder_language::time::SampleTime::from_ticks(ticks));
        self.colors.clear();
        self.colors.extend(
            frame
                .colors()
                .iter()
                .map(|c| PreviewColor::opaque(c.to_bytes())),
        );
        let camera = if zoom == 0.0 {
            PreviewView::Flat
        } else {
            PreviewView::Orbit(PreviewOrbit::facing(yaw, pitch)?.zoomed(zoom))
        };
        self.renderer
            .present(output, scene, &self.colors, self.style, camera)
            .map_err(|e| e.to_string())
    }
}
