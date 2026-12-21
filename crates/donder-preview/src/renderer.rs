use crate::{Camera, Pixel, Style};
use donder_values::Color;
use futures_executor::block_on;
use glam::{Mat3, Vec3};
use wgpu as gpu;

impl Camera {
    pub fn front(pixels: &[Pixel], size: [u32; 2]) -> Result<Self, String> {
        Self::fit(pixels, size, 1. / 1.1)
    }
    pub fn fit(pixels: &[Pixel], size: [u32; 2], fill: f32) -> Result<Self, String> {
        if !(0. < fill && fill <= 1.) {
            return Err("Preview fill ratio must be in (0, 1]".into());
        }
        if size.contains(&0) {
            return Err("Preview dimensions must be positive".into());
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        for pixel in pixels {
            let p = Vec3::from(pixel.position);
            if !p.is_finite() || !pixel.diameter.is_finite() || pixel.diameter <= 0. {
                return Err("Preview pixels need finite positions and positive diameters".into());
            }
            let r = Vec3::splat(pixel.diameter * 0.5);
            lo = lo.min(p - r);
            hi = hi.max(p + r);
        }
        if pixels.is_empty() {
            lo = Vec3::splat(-0.5);
            hi = -lo
        }
        let aspect = size[0] as f32 / size[1] as f32;
        let extent = hi - lo;
        let height = extent.y.max(extent.x / aspect) / fill;
        let camera = Self {
            center: ((lo + hi) * 0.5).into(),
            height,
            yaw: 0.,
            pitch: 0.,
        };
        camera.validate()?;
        Ok(camera)
    }
    pub fn pan(&mut self, horizontal: f32, vertical: f32) {
        let camera_to_world = Mat3::from_rotation_y(self.yaw) * Mat3::from_rotation_x(self.pitch);
        self.center = (Vec3::from(self.center)
            + camera_to_world * Vec3::new(horizontal, vertical, 0.) * self.height)
            .into();
    }
    fn validate(self) -> Result<(), String> {
        if !Vec3::from(self.center).is_finite()
            || !self.pitch.is_finite()
            || !self.yaw.is_finite()
            || !self.height.is_finite()
            || self.height <= 0.
        {
            return Err("Invalid preview camera".into());
        }
        Ok(())
    }
}

const FORMAT: gpu::TextureFormat = gpu::TextureFormat::Rgba8Unorm;
type Instance = [f32; 8];

struct Pipeline {
    device: gpu::Device,
    queue: gpu::Queue,
    pipeline: gpu::RenderPipeline,
    instances: Vec<Instance>,
    vertices: gpu::Buffer,
}

fn adapter(
    instance: &gpu::Instance,
    surface: Option<&gpu::Surface<'_>>,
) -> Result<gpu::Adapter, String> {
    block_on(instance.request_adapter(&gpu::RequestAdapterOptions {
        compatible_surface: surface,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())
}

impl Pipeline {
    fn new(adapter: &gpu::Adapter, format: gpu::TextureFormat) -> Result<Self, String> {
        let (device, queue) = block_on(adapter.request_device(&gpu::DeviceDescriptor::default()))
            .map_err(|e| e.to_string())?;

        let vertices = Self::buffer(&device, 1)?;
        let shader = device.create_shader_module(gpu::include_wgsl!("lights.wgsl"));
        let blend = gpu::BlendState {
            color: gpu::BlendComponent {
                src_factor: gpu::BlendFactor::One,
                dst_factor: gpu::BlendFactor::One,
                operation: gpu::BlendOperation::Add,
            },
            alpha: gpu::BlendComponent::REPLACE,
        };
        let pipeline = device.create_render_pipeline(&gpu::RenderPipelineDescriptor {
            label: Some("Donder light sprites"),
            layout: None,
            vertex: gpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[Some(gpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: gpu::VertexStepMode::Instance,
                    attributes: &gpu::vertex_attr_array![0=>Float32x4,1=>Float32x4],
                })],
            },
            fragment: Some(gpu::FragmentState {
                module: &shader,
                entry_point: Some("light"),
                compilation_options: Default::default(),
                targets: &[Some(gpu::ColorTargetState {
                    format,
                    blend: Some(blend),
                    write_mask: gpu::ColorWrites::ALL,
                })],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        Ok(Self {
            device,
            queue,
            pipeline,
            vertices,

            instances: Vec::new(),
        })
    }
    fn buffer(device: &gpu::Device, count: usize) -> Result<gpu::Buffer, String> {
        let size = (count.max(1) as u64).saturating_mul(size_of::<Instance>() as u64);
        if size > device.limits().max_buffer_size || count > u32::MAX as usize {
            return Err("Preview exceeds GPU buffer limits".into());
        }
        Ok(device.create_buffer(&gpu::BufferDescriptor {
            label: None,
            size,
            usage: gpu::BufferUsages::COPY_DST | gpu::BufferUsages::VERTEX,
            mapped_at_creation: false,
        }))
    }
    fn reserve(&mut self, count: usize) -> Result<(), String> {
        if count > self.instances.capacity() {
            self.vertices = Self::buffer(&self.device, count)?;
            self.instances = Vec::with_capacity(count);
        }
        Ok(())
    }
    fn encode(
        &mut self,
        target: &gpu::Texture,
        pixels: &[Pixel],
        colors: &[Color],
        camera: Camera,
        style: Style,
    ) -> Result<gpu::CommandEncoder, String> {
        camera.validate()?;
        if colors.len() != pixels.len() {
            return Err("Preview colors do not match geometry".into());
        }
        let size = target.size();
        let w = size.width as f32;
        let h = size.height as f32;
        let transform = Mat3::from_rotation_x(-camera.pitch) * Mat3::from_rotation_y(-camera.yaw);
        let origin = Vec3::from(camera.center);
        let scale = h / camera.height;
        if pixels.len() > self.instances.capacity() {
            return Err("Preview geometry was not reserved".into());
        }
        self.instances.clear();
        for (p, c) in pixels.iter().zip(colors) {
            let [mut r, mut g, mut b] = c.0.map(|v| v.get().unwrap_or(0.).clamp(0., 1.));
            if r == 0. && g == 0. && b == 0. {
                if style.unlit == [0; 3] {
                    continue;
                }
                [r, g, b] = style.unlit.map(|v| f32::from(v) / 255.);
            }
            let point = transform * (Vec3::from(p.position) - origin) * scale;
            let diameter = (p.diameter * scale).max(2. * style.minimum_radius);
            self.instances.push([
                point.x * 2. / w,
                point.y * 2. / h,
                diameter / w,
                diameter / h,
                r,
                g,
                b,
                diameter,
            ]);
        }
        let [r, g, b] = style.background.map(|v| f64::from(v) / 255.);
        let view = target.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
                color_attachments: &[Some(gpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: gpu::Operations {
                        load: gpu::LoadOp::Clear(gpu::Color { r, g, b, a: 1. }),
                        store: gpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if !self.instances.is_empty() {
                self.queue
                    .write_buffer(&self.vertices, 0, bytemuck::cast_slice(&self.instances));
                pass.set_pipeline(&self.pipeline);
                pass.set_vertex_buffer(0, self.vertices.slice(..));
                pass.draw(0..6, 0..self.instances.len() as u32);
            }
        }

        Ok(encoder)
    }
}

pub(super) struct Renderer {
    pipeline: Pipeline,
    target: gpu::Texture,
    staging: gpu::Buffer,
    stride: u32,
    rgba: Vec<u8>,
}
impl Renderer {
    pub(super) fn new([width, height]: [u32; 2], count: usize) -> Result<Self, String> {
        let instance = gpu::Instance::default();
        let mut pipeline = Pipeline::new(&adapter(&instance, None)?, FORMAT)?;
        pipeline.reserve(count)?;
        let device = &pipeline.device;
        let limits = device.limits();
        if width.max(height) > limits.max_texture_dimension_2d {
            return Err("Preview exceeds GPU texture limits".into());
        }
        let stride = (4 * width).next_multiple_of(gpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let read_size = u64::from(stride) * u64::from(height);

        if read_size > limits.max_buffer_size {
            return Err("Preview exceeds GPU buffer limits".into());
        }
        let target = device.create_texture(&gpu::TextureDescriptor {
            label: Some("Donder preview"),
            size: gpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            dimension: gpu::TextureDimension::D2,
            format: FORMAT,
            mip_level_count: 1,
            sample_count: 1,
            usage: gpu::TextureUsages::COPY_SRC | gpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let buffer = |size, usage| {
            device.create_buffer(&gpu::BufferDescriptor {
                label: None,
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let staging = buffer(
            read_size,
            gpu::BufferUsages::COPY_DST | gpu::BufferUsages::MAP_READ,
        );

        Ok(Self {
            pipeline,
            target,
            staging,
            stride,
            rgba: vec![0; (width * height * 4) as usize],
        })
    }
    pub(super) fn draw(
        &mut self,
        pixels: &[Pixel],
        colors: &[Color],
        camera: Camera,
        style: Style,
    ) -> Result<&[u8], String> {
        let mut encoder = self
            .pipeline
            .encode(&self.target, pixels, colors, camera, style)?;
        let size = self.target.size();
        encoder.copy_texture_to_buffer(
            self.target.as_image_copy(),
            gpu::TexelCopyBufferInfo {
                buffer: &self.staging,
                layout: gpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.pipeline.queue.submit([encoder.finish()]);
        let slice = self.staging.slice(..);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        slice.map_async(gpu::MapMode::Read, move |v| {
            let _ = tx.send(v);
        });
        self.pipeline
            .device
            .poll(gpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        {
            let bytes = slice.get_mapped_range().map_err(|e| e.to_string())?;
            let line = (size.width * 4) as usize;
            for (src, dst) in bytes
                .chunks_exact(self.stride as usize)
                .zip(self.rgba.chunks_exact_mut(line))
            {
                dst.copy_from_slice(&src[..line]);
            }
        }
        self.staging.unmap();
        Ok(&self.rgba)
    }
}

/// Direct presentation uses the same lights pass as file exports, without CPU readback.
pub struct Screen {
    surface: gpu::Surface<'static>,
    config: gpu::SurfaceConfiguration,
    pipeline: Pipeline,
}
impl Screen {
    pub fn new(
        window: impl Into<gpu::SurfaceTarget<'static>>,
        size: [u32; 2],
    ) -> Result<Self, String> {
        let instance = gpu::Instance::default();
        let surface = instance.create_surface(window).map_err(|e| e.to_string())?;
        let adapter = adapter(&instance, Some(&surface))?;
        let mut config = surface
            .get_default_config(&adapter, size[0], size[1])
            .ok_or("Unsupported preview surface")?;
        config.format = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(|f| {
                matches!(
                    f,
                    gpu::TextureFormat::Rgba8Unorm | gpu::TextureFormat::Bgra8Unorm
                )
            })
            .ok_or("Preview requires an 8-bit SDR surface")?;
        let pipeline = Pipeline::new(&adapter, config.format)?;
        let mut screen = Self {
            surface,
            config,
            pipeline,
        };
        screen.resize(size)?;
        Ok(screen)
    }
    pub fn resize(&mut self, [width, height]: [u32; 2]) -> Result<(), String> {
        if width.max(height) > self.pipeline.device.limits().max_texture_dimension_2d {
            return Err("Preview exceeds GPU texture limits".into());
        }
        self.config.width = width;
        self.config.height = height;
        if width > 0 && height > 0 {
            self.surface.configure(&self.pipeline.device, &self.config);
        }
        Ok(())
    }
    pub fn reserve(&mut self, pixels: usize) -> Result<(), String> {
        self.pipeline.reserve(pixels)
    }
    pub fn present(
        &mut self,
        pixels: &[Pixel],
        colors: &[Color],
        camera: Camera,
        style: Style,
    ) -> Result<(), String> {
        use gpu::CurrentSurfaceTexture as T;
        if self.config.width == 0 || self.config.height == 0 {
            return Ok(());
        }
        let frame = match self.surface.get_current_texture() {
            T::Success(frame) | T::Suboptimal(frame) => frame,
            T::Timeout | T::Occluded => return Ok(()),
            T::Outdated => {
                self.surface.configure(&self.pipeline.device, &self.config);
                return Ok(());
            }
            T::Lost | T::Validation => return Err("Preview surface lost".into()),
        };
        let encoder = self
            .pipeline
            .encode(&frame.texture, pixels, colors, camera, style)?;
        self.pipeline.queue.submit([encoder.finish()]);
        self.pipeline.queue.present(frame);
        Ok(())
    }
}
