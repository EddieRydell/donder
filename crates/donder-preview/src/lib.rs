//! The host supplies physical geometry, displayed colors and the playback clock.
//! Interactive preview and exports use the same GPU pipeline and camera.
#![forbid(unsafe_code)]
use donder_values::{Color, Tick};
use std::path::Path;

mod movie;
mod renderer;
pub use renderer::Screen;

pub const HD: [u32; 2] = [1920, 1080];

#[derive(Clone, Copy, Debug)]
pub struct Style {
    pub background: [u8; 3],
    pub unlit: [u8; 3],
    pub minimum_radius: f32,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            background: [0; 3],
            unlit: [0; 3],
            minimum_radius: 1.,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Pixel {
    pub position: [f32; 3],
    pub diameter: f32,
}

/// Orthographic view centered in world space. Angles are radians.
#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub center: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub height: f32,
}

/// Interleaved PCM from the start of the show.
#[derive(Clone, Copy)]
pub struct Audio<'a> {
    pub sample_rate: u32,
    pub channels: u16,
    pub samples: &'a [f32],
}

pub struct Preview {
    renderer: renderer::Renderer,
    pixels: Vec<Pixel>,
    pub camera: Camera,
    pub style: Style,
    size: [u32; 2],
}

impl Preview {
    pub fn new(pixels: &[Pixel], width: u32, height: u32) -> Result<Self, String> {
        let size = [width, height];
        let camera = Camera::front(pixels, size)?;
        let renderer = renderer::Renderer::new(size, pixels.len())?;
        Ok(Self {
            renderer,
            pixels: pixels.to_vec(),
            camera,
            style: Style::default(),
            size,
        })
    }
    pub fn frame(&mut self, colors: &[Color]) -> Result<&[u8], String> {
        self.renderer
            .draw(&self.pixels, colors, self.camera, self.style)
    }
    pub fn png(&mut self, path: &Path, colors: &[Color]) -> Result<(), String> {
        use image::ImageEncoder;
        let [w, h] = self.size;
        let frame = self.frame(colors)?;
        let file = fs_err::File::create(path).map_err(|e| e.to_string())?;
        image::codecs::png::PngEncoder::new(file)
            .write_image(frame, w, h, image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())
    }
    pub fn mp4(
        &mut self,
        path: &Path,
        from: Tick,
        to: Tick,
        fps: u32,
        audio: Option<Audio<'_>>,
        render: impl FnMut(Tick, &mut [Color]),
    ) -> Result<(), String> {
        movie::write(self, path, from, to, fps, audio, render)
    }
}
