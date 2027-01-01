//! WGSL GPU compute runtime and batch multi-frame evaluator for Donder shows.
//!
//! `GpuContext` owns the `wgpu` device, shared bind-group layouts, built-in
//! utility compute pipelines, and a persistent cache of compiled program
//! pipelines keyed by 128-bit `GpuProgram::fingerprint`.
//!
//! `GpuPlayback` binds a compiled [`PreparedGpuShow`] to GPU buffers sized for
//! up to `max_batch_frames` frames per submission, supporting both single-frame
//! preview evaluation and high-throughput batch multi-frame export.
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

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::time::Instant;

use donder_compiler::{GpuProgram, PreparedGpuShow};
use donder_language::{ConsoleEvent, time::SampleTime, values::Color};
use donder_runtime::GpuShowData;
use donder_runtime::gpu::{
    GpuDispatchItem, GpuFrameBatch, GpuOutputPlan, GpuPass, GpuScheduler, GpuShowOffsets,
};
use rayon::prelude::*;
use wgpu::util::DeviceExt;

const UTILITY_WGSL: &str = include_str!("utility.wgsl");
const EXTRACT_WGSL: &str = include_str!("extract.wgsl");
const EXTRACT_PREVIEW_RGBA8_WGSL: &str = include_str!("extract_preview_rgba8.wgsl");
const PACK_OUTPUTS_WGSL: &str = include_str!("pack_outputs.wgsl");
const WORKGROUP_SIZE: u32 = 64;
const MAX_DISPATCH_Y: u32 = 65_535;
const TARGET_BATCH_VRAM_BYTES: u64 = 256 * 1024 * 1024;

/// Choose an adaptive GPU batch size (`64..=512` frames) that saturates the
/// GPU on small layouts while keeping frame-buffer VRAM bounded (~256 MB) on
/// large house displays.
pub fn recommended_batch_frames(data: &GpuShowData) -> u32 {
    let static_data = data.gpu_static_data();
    let per_frame_bytes = u64::from(static_data.buffer_count.max(1))
        .saturating_mul(u64::from(static_data.plan_pixels.max(1)))
        .saturating_mul(12);
    let fit = (TARGET_BATCH_VRAM_BYTES / per_frame_bytes.max(1)) as u32;
    fit.clamp(64, 512)
}

/// Errors returned while initializing the GPU runtime, compiling WGSL shaders,
/// or evaluating show batches.
#[derive(Debug)]
pub enum GpuError {
    Adapter(String),
    Device(String),
    Pipeline {
        program_index: usize,
        message: String,
    },
    Readback(String),
    BatchTooLarge {
        requested: usize,
        capacity: u32,
    },
}

impl std::fmt::Display for GpuError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Adapter(msg) => write!(f, "no suitable GPU compute adapter: {msg}"),
            Self::Device(msg) => write!(f, "failed to create GPU compute device: {msg}"),
            Self::Pipeline {
                program_index,
                message,
            } => write!(
                f,
                "failed to compile GPU compute pipeline for program #{program_index}: {message}"
            ),
            Self::Readback(msg) => write!(f, "failed to read GPU frame buffer: {msg}"),
            Self::BatchTooLarge {
                requested,
                capacity,
            } => write!(
                f,
                "requested batch of {requested} frames exceeds GpuPlayback capacity {capacity}"
            ),
        }
    }
}

impl std::error::Error for GpuError {}

/// Basic information about the active GPU adapter.
#[derive(Clone, Debug)]
pub struct GpuAdapterInfo {
    pub name: String,
    pub backend: String,
    pub device_type: String,
}

/// Fine-grained phase timings (in microseconds) for a single batch submission.
#[derive(Clone, Copy, Debug, Default)]
pub struct BatchTimings {
    pub schedule_us: f64,
    pub encode_submit_us: f64,
    pub gpu_wait_us: f64,
    pub total_us: f64,
    pub pass_count: usize,
    pub dispatch_count: usize,
}

struct CachedProgramPipelines {
    main: Option<wgpu::ComputePipeline>,
    scan: Option<wgpu::ComputePipeline>,
    group: Option<wgpu::ComputePipeline>,
}

/// Shared `wgpu` compute device and persistent fingerprint-keyed pipeline cache.
pub struct GpuContext {
    adapter_info: GpuAdapterInfo,
    device: wgpu::Device,
    queue: wgpu::Queue,
    program_bgl: wgpu::BindGroupLayout,
    program_layout: wgpu::PipelineLayout,
    extract_bgl: wgpu::BindGroupLayout,
    pack_bgl: wgpu::BindGroupLayout,
    clear_pipeline: wgpu::ComputePipeline,
    fill_pipeline: wgpu::ComputePipeline,
    copy_pipeline: wgpu::ComputePipeline,
    mix_pipeline: wgpu::ComputePipeline,
    extract_pipeline: wgpu::ComputePipeline,
    preview_rgba_pipeline: wgpu::ComputePipeline,
    pack_pipeline: wgpu::ComputePipeline,
    uniform_stride: u32,
    pipelines: HashMap<u128, CachedProgramPipelines>,
}

/// The single native GPU backend for this platform, avoiding multi-backend
/// probing (DX12 + Vulkan + GLES) during `wgpu::Instance` initialization.
pub fn preferred_backends() -> wgpu::Backends {
    #[cfg(target_os = "windows")]
    {
        wgpu::Backends::DX12
    }
    #[cfg(target_os = "macos")]
    {
        wgpu::Backends::METAL
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        wgpu::Backends::VULKAN
    }
}

impl GpuContext {
    /// Initialize a headless high-performance `wgpu` compute context.
    pub fn new() -> Result<Self, GpuError> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: preferred_backends(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let (adapter, device, queue) =
            futures_executor::block_on(request_compute_device(&instance))?;
        let raw_info = adapter.get_info();
        let adapter_info = GpuAdapterInfo {
            name: raw_info.name,
            backend: format!("{:?}", raw_info.backend),
            device_type: format!("{:?}", raw_info.device_type),
        };
        Ok(Self::from_device(adapter_info, device, queue))
    }

    /// Create a `GpuContext` sharing an existing `wgpu::Device` and `wgpu::Queue`
    /// (for zero-copy GPU-direct Preview rendering without opening a second device).
    pub fn from_device(
        adapter_info: GpuAdapterInfo,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Self {
        let uniform_stride = device.limits().min_uniform_buffer_offset_alignment.max(16);

        let program_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("donder-gpu program bind group layout"),
            entries: &[
                storage_entry(0, true),
                uniform_entry(1, false),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(4, false),
                storage_entry(5, false),
                uniform_entry(6, true),
                storage_entry(7, false),
            ],
        });
        let program_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("donder-gpu program pipeline layout"),
            bind_group_layouts: &[Some(&program_bgl)],
            immediate_size: 0,
        });

        let extract_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("donder-gpu extract bind group layout"),
            entries: &[
                storage_entry(0, true),
                storage_entry(1, false),
                uniform_entry(2, false),
            ],
        });
        let extract_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("donder-gpu extract pipeline layout"),
            bind_group_layouts: &[Some(&extract_bgl)],
            immediate_size: 0,
        });

        let pack_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("donder-gpu pack bind group layout"),
            entries: &[
                storage_entry(0, true),
                storage_entry(1, true),
                storage_entry(2, true),
                storage_entry(3, true),
                storage_entry(4, true),
                storage_entry(5, false),
                uniform_entry(6, false),
            ],
        });
        let pack_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("donder-gpu pack pipeline layout"),
            bind_group_layouts: &[Some(&pack_bgl)],
            immediate_size: 0,
        });

        let utility_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("donder-gpu utility shaders"),
            source: wgpu::ShaderSource::Wgsl(UTILITY_WGSL.into()),
        });
        let make_utility = |entry: &str| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&program_layout),
                module: &utility_module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
        };
        let clear_pipeline = make_utility("clear_black");
        let fill_pipeline = make_utility("fill_color");
        let copy_pipeline = make_utility("copy_buf");
        let mix_pipeline = make_utility("mix_max");

        let extract_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("donder-gpu extract shader"),
            source: wgpu::ShaderSource::Wgsl(EXTRACT_WGSL.into()),
        });
        let extract_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("extract_root_f32"),
            layout: Some(&extract_layout),
            module: &extract_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        let preview_rgba_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("donder-gpu extract_preview_rgba8 shader"),
            source: wgpu::ShaderSource::Wgsl(EXTRACT_PREVIEW_RGBA8_WGSL.into()),
        });
        let preview_rgba_pipeline =
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("extract_preview_rgba8"),
                layout: Some(&extract_layout),
                module: &preview_rgba_module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });

        let pack_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("donder-gpu pack_outputs shader"),
            source: wgpu::ShaderSource::Wgsl(PACK_OUTPUTS_WGSL.into()),
        });
        let pack_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("pack_outputs"),
            layout: Some(&pack_layout),
            module: &pack_module,
            entry_point: Some("main"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            cache: None,
        });

        Self {
            adapter_info,
            device,
            queue,
            program_bgl,
            program_layout,
            extract_bgl,
            pack_bgl,
            clear_pipeline,
            fill_pipeline,
            copy_pipeline,
            mix_pipeline,
            extract_pipeline,
            preview_rgba_pipeline,
            pack_pipeline,
            uniform_stride,
            pipelines: HashMap::new(),
        }
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn adapter_info(&self) -> &GpuAdapterInfo {
        &self.adapter_info
    }

    pub fn cached_pipeline_count(&self) -> usize {
        self.pipelines.len()
    }

    /// Clear cached show-program compute pipelines (useful for cold-compile benchmarks).
    pub fn clear_pipeline_cache(&mut self) {
        self.pipelines.clear();
    }

    /// Ensure compute pipelines exist for every program in `show`, compiling
    /// missing shaders in parallel across CPU threads and returning the number
    /// of newly compiled programs.
    pub fn ensure_pipelines(&mut self, show: &PreparedGpuShow) -> Result<usize, GpuError> {
        let mut missing: Vec<(usize, &GpuProgram)> = Vec::new();
        let mut seen: std::collections::HashSet<u128> = std::collections::HashSet::new();
        for (idx, prog) in show.programs.iter().enumerate() {
            if !self.pipelines.contains_key(&prog.fingerprint) && seen.insert(prog.fingerprint) {
                missing.push((idx, prog));
            }
        }
        if missing.is_empty() {
            return Ok(0);
        }
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let built: Vec<(u128, CachedProgramPipelines)> = missing
            .par_iter()
            .map(|&(idx, prog)| (prog.fingerprint, self.compile_program_unchecked(idx, prog)))
            .collect();
        if futures_executor::block_on(scope.pop()).is_some() {
            // Re-run sequentially with per-shader error scopes to report the
            // exact failing program without concurrent error-scope races.
            let mut checked = Vec::with_capacity(missing.len());
            for &(idx, prog) in &missing {
                checked.push((prog.fingerprint, self.compile_program(idx, prog)?));
            }
            let count = checked.len();
            for (fp, entry) in checked {
                self.pipelines.insert(fp, entry);
            }
            return Ok(count);
        }
        let count = built.len();
        for (fp, entry) in built {
            self.pipelines.insert(fp, entry);
        }
        Ok(count)
    }

    fn compile_program_unchecked(
        &self,
        program_index: usize,
        prog: &GpuProgram,
    ) -> CachedProgramPipelines {
        let main = prog
            .wgsl
            .as_deref()
            .map(|src| self.compile_wgsl_unchecked(program_index, "main", src));
        let scan = prog
            .scan_wgsl
            .as_deref()
            .map(|src| self.compile_wgsl_unchecked(program_index, "scan", src));
        let group = prog
            .group_wgsl
            .as_deref()
            .map(|src| self.compile_wgsl_unchecked(program_index, "group", src));
        CachedProgramPipelines { main, scan, group }
    }

    fn compile_wgsl_unchecked(
        &self,
        program_index: usize,
        kind: &str,
        wgsl: &str,
    ) -> wgpu::ComputePipeline {
        let label = format!("donder-gpu program #{program_index} ({kind})");
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&label),
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            });
        self.device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(&label),
                layout: Some(&self.program_layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            })
    }

    fn compile_program(
        &self,
        program_index: usize,
        prog: &GpuProgram,
    ) -> Result<CachedProgramPipelines, GpuError> {
        let main = match &prog.wgsl {
            Some(src) => Some(self.compile_wgsl(program_index, "main", src)?),
            None => None,
        };
        let scan = match &prog.scan_wgsl {
            Some(src) => Some(self.compile_wgsl(program_index, "scan", src)?),
            None => None,
        };
        let group = match &prog.group_wgsl {
            Some(src) => Some(self.compile_wgsl(program_index, "group", src)?),
            None => None,
        };
        Ok(CachedProgramPipelines { main, scan, group })
    }

    fn compile_wgsl(
        &self,
        program_index: usize,
        kind: &str,
        wgsl: &str,
    ) -> Result<wgpu::ComputePipeline, GpuError> {
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let label = format!("donder-gpu program #{program_index} ({kind})");
        let module = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(&label),
                source: wgpu::ShaderSource::Wgsl(wgsl.into()),
            });
        let pipeline = self
            .device
            .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(&label),
                layout: Some(&self.program_layout),
                module: &module,
                entry_point: Some("main"),
                compilation_options: wgpu::PipelineCompilationOptions::default(),
                cache: None,
            });
        if let Some(err) = futures_executor::block_on(scope.pop()) {
            return Err(GpuError::Pipeline {
                program_index,
                message: err.to_string(),
            });
        }
        Ok(pipeline)
    }
}

/// GPU playback session bound to a compiled [`PreparedGpuShow`] with buffer
/// capacity for up to `max_batch_frames` frames in a single GPU submission.
pub struct GpuPlayback {
    scheduler: GpuScheduler,
    program_fingerprints: Box<[u128]>,
    plan_pixels: u32,
    fixture_count: u32,
    buffer_stride: u32,
    max_batch_frames: u32,

    static_buf: wgpu::Buffer,
    show_uniform_buf: wgpu::Buffer,
    frame_buf: wgpu::Buffer,
    scan_buf: wgpu::Buffer,
    group_buf: wgpu::Buffer,
    group_capacity: usize,

    dispatch_buf: wgpu::Buffer,
    dispatch_capacity: usize,
    batch_words_buf: wgpu::Buffer,
    batch_words_capacity: usize,
    pass_uniform_buf: wgpu::Buffer,
    pass_uniform_capacity: usize,
    pass_uniform_staging: Vec<u8>,

    extract_out_buf: wgpu::Buffer,
    extract_info_buf: wgpu::Buffer,
    readback_buf: wgpu::Buffer,

    program_bg: wgpu::BindGroup,
    extract_bg: wgpu::BindGroup,
}

impl GpuPlayback {
    /// Allocate GPU resources for `show` (compiling any missing pipelines into
    /// `ctx`) with capacity for up to `max_batch_frames` frames per batch.
    pub fn new(
        ctx: &mut GpuContext,
        show: &PreparedGpuShow,
        max_batch_frames: u32,
    ) -> Result<Self, GpuError> {
        ctx.ensure_pipelines(show)?;
        Self::new_with_cached_pipelines(ctx, show, max_batch_frames)
    }

    /// Allocate GPU buffers for `show`, assuming `ctx.ensure_pipelines(show)`
    /// has already been called.
    pub fn new_with_cached_pipelines(
        ctx: &GpuContext,
        show: &PreparedGpuShow,
        max_batch_frames: u32,
    ) -> Result<Self, GpuError> {
        let max_batch_frames = max_batch_frames.max(1);
        let static_data = show.data.gpu_static_data();
        let plan_pixels = static_data.offsets.plan_pixels;
        let fixture_count = static_data.offsets.fixture_count;
        let buffer_stride = max_batch_frames
            .checked_mul(plan_pixels)
            .and_then(|n| n.checked_mul(3))
            .ok_or_else(|| GpuError::Device("GPU batch buffer stride overflows u32".into()))?;

        let limits = ctx.device.limits();
        let max_storage = limits
            .max_buffer_size
            .min(limits.max_storage_buffer_binding_size);
        let check_storage = |label: &str, size: u64| -> Result<(), GpuError> {
            if size > max_storage {
                return Err(GpuError::Device(format!(
                    "{label} ({size} bytes) exceeds GPU storage buffer limit ({max_storage} bytes)"
                )));
            }
            Ok(())
        };

        let static_bytes = (static_data.words.len() as u64).saturating_mul(4);
        check_storage("static show data", static_bytes)?;

        let frame_words = u64::from(static_data.buffer_count.max(1))
            .checked_mul(u64::from(buffer_stride))
            .ok_or_else(|| GpuError::Device("GPU frame buffer size overflows u64".into()))?;
        let frame_bytes = frame_words
            .checked_mul(4)
            .ok_or_else(|| GpuError::Device("GPU frame buffer size overflows u64".into()))?
            .max(16);
        check_storage("frame buffer", frame_bytes)?;

        let scan_words = u64::from(static_data.max_scans)
            .checked_mul(u64::from(buffer_stride))
            .ok_or_else(|| GpuError::Device("GPU scan buffer size overflows u64".into()))?;
        let scan_bytes = scan_words
            .checked_mul(4)
            .ok_or_else(|| GpuError::Device("GPU scan buffer size overflows u64".into()))?
            .max(16);
        check_storage("scan buffer", scan_bytes)?;

        let extract_words = u64::from(buffer_stride).max(4);
        let extract_bytes = extract_words
            .checked_mul(4)
            .ok_or_else(|| GpuError::Device("GPU extract buffer size overflows u64".into()))?;
        check_storage("extract buffer", extract_bytes)?;

        let mut offsets: GpuShowOffsets = static_data.offsets;
        offsets.batch_frames = max_batch_frames;
        offsets.buffer_stride = buffer_stride;

        let static_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu static_data"),
                contents: bytemuck::cast_slice(&static_data.words),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let show_uniform_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu show offsets"),
                contents: bytemuck::bytes_of(&offsets),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

        let frame_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu frame_buffers"),
            size: frame_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let scan_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu scan_buffers"),
            size: scan_bytes,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });

        let dispatch_capacity = 256usize;
        let dispatch_buf = create_dispatch_buf(&ctx.device, dispatch_capacity);
        let batch_words_capacity = 4096usize;
        let batch_words_buf = create_batch_words_buf(&ctx.device, batch_words_capacity);
        let group_capacity = 256usize;
        let group_buf = create_group_buf(&ctx.device, group_capacity);
        let pass_uniform_capacity = 128usize;
        let pass_uniform_buf =
            create_pass_uniform_buf(&ctx.device, pass_uniform_capacity, ctx.uniform_stride);

        let extract_out_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu extract_out"),
            size: extract_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu readback"),
            size: extract_bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let extract_info_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu extract_info"),
                contents: bytemuck::cast_slice(&[0u32; 4]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });

        let program_bg = make_program_bg(
            ctx,
            &static_buf,
            &show_uniform_buf,
            &dispatch_buf,
            &batch_words_buf,
            &frame_buf,
            &scan_buf,
            &pass_uniform_buf,
            &group_buf,
        );
        let extract_bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("donder-gpu extract bind group"),
            layout: &ctx.extract_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: frame_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: extract_out_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: extract_info_buf.as_entire_binding(),
                },
            ],
        });

        let program_fingerprints = show
            .programs
            .iter()
            .map(|p| p.fingerprint)
            .collect::<Vec<_>>()
            .into_boxed_slice();
        let scheduler = GpuScheduler::new(show.data.clone(), &static_data, show.program_info());

        Ok(Self {
            scheduler,
            program_fingerprints,
            plan_pixels,
            fixture_count,
            buffer_stride,
            max_batch_frames,
            static_buf,
            show_uniform_buf,
            frame_buf,
            scan_buf,
            group_buf,
            group_capacity,
            dispatch_buf,
            dispatch_capacity,
            batch_words_buf,
            batch_words_capacity,
            pass_uniform_buf,
            pass_uniform_capacity,
            pass_uniform_staging: Vec::new(),
            extract_out_buf,
            extract_info_buf,
            readback_buf,
            program_bg,
            extract_bg,
        })
    }

    pub fn max_batch_frames(&self) -> u32 {
        self.max_batch_frames
    }

    pub fn plan_pixels(&self) -> u32 {
        self.plan_pixels
    }

    pub fn data(&self) -> &GpuShowData {
        self.scheduler.data()
    }

    /// Reset any live console state to time zero.
    pub fn restart(&mut self) {
        self.scheduler.restart();
    }

    /// Apply a live console input event at its timestamp.
    pub fn apply(&mut self, event: ConsoleEvent) {
        self.scheduler.apply(event);
    }

    /// Create a GPU-resident `Unorm8x4` RGBA preview color target holding up to
    /// `max_frames` frames in VRAM (`STORAGE | VERTEX | COPY_SRC`), directly
    /// bindable as `donder-preview`'s vertex color buffer with zero CPU readback.
    pub fn create_preview_target(&self, ctx: &GpuContext, max_frames: u32) -> GpuPreviewTarget {
        let max_frames = max_frames.clamp(1, self.max_batch_frames);
        let rgba_bytes = (u64::from(max_frames) * u64::from(self.plan_pixels) * 4).max(16);
        let rgba_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu preview_rgba"),
            size: rgba_bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let info_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu preview_rgba info"),
                contents: bytemuck::cast_slice(&[0u32; 4]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let bind_group = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("donder-gpu preview_rgba bind group"),
            layout: &ctx.extract_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: rgba_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: info_buf.as_entire_binding(),
                },
            ],
        });
        GpuPreviewTarget {
            rgba_buf,
            info_buf,
            bind_group,
            plan_pixels: self.plan_pixels,
            max_frames,
        }
    }

    /// Encode show evaluation and `Unorm8x4` preview color extraction for `times`
    /// into `encoder`, writing `times.len()` frames directly into `target` in VRAM
    /// without submitting or reading back to CPU.
    pub fn encode_preview_batch(
        &mut self,
        ctx: &GpuContext,
        target: &GpuPreviewTarget,
        times: &[SampleTime],
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<(), GpuError> {
        if times.is_empty() {
            return Ok(());
        }
        let cap = self.max_batch_frames.min(target.max_frames);
        if times.len() > cap as usize {
            return Err(GpuError::BatchTooLarge {
                requested: times.len(),
                capacity: cap,
            });
        }
        if self.plan_pixels == 0 {
            return Ok(());
        }
        let batch = self.scheduler.prepare_batch(times);
        self.encode_show_passes_into(ctx, &batch, encoder);

        let info = [
            batch.root_buffer * self.buffer_stride,
            self.plan_pixels,
            times.len() as u32,
            0u32,
        ];
        ctx.queue
            .write_buffer(&target.info_buf, 0, bytemuck::cast_slice(&info));
        let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("donder-gpu extract_preview_rgba8"),
            timestamp_writes: None,
        });
        cpass.set_pipeline(&ctx.preview_rgba_pipeline);
        cpass.set_bind_group(0, &target.bind_group, &[]);
        cpass.dispatch_workgroups(
            self.plan_pixels.div_ceil(WORKGROUP_SIZE),
            times.len() as u32,
            1,
        );
        Ok(())
    }

    /// Create a reusable double-buffered GPU output packer bound to this playback's
    /// root frame buffer, packing pixels directly into controller/FSEQ bytes on the
    /// GPU (4x smaller readback than `f32` RGB).
    pub fn create_output_packer(&self, ctx: &GpuContext, plan: &GpuOutputPlan) -> GpuOutputPacker {
        let slots_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu output slots"),
                contents: bytemuck::cast_slice(&plan.slots),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let lookups_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu output lookups"),
                contents: bytemuck::cast_slice(&plan.lookups),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let palettes_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu output palettes"),
                contents: bytemuck::cast_slice(&plan.palettes),
                usage: wgpu::BufferUsages::STORAGE,
            });
        let frame_numbers_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu pack frame_numbers"),
            size: (u64::from(self.max_batch_frames) * 4).max(16),
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let packed_bytes =
            (u64::from(self.max_batch_frames) * u64::from(plan.frame_words) * 4).max(16);
        let out_packed_buf = ctx.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("donder-gpu out_packed"),
            size: packed_bytes,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let make_readback = |label| {
            ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: packed_bytes,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        };
        let readback_bufs = [
            make_readback("donder-gpu packed readback 0"),
            make_readback("donder-gpu packed readback 1"),
        ];
        let info_buf = ctx
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("donder-gpu pack info"),
                contents: bytemuck::cast_slice(&[0u32; 4]),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            });
        let pack_bg = ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("donder-gpu pack bind group"),
            layout: &ctx.pack_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.frame_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: slots_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: lookups_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: palettes_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: frame_numbers_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: out_packed_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: info_buf.as_entire_binding(),
                },
            ],
        });
        let black_is_zero = plan.lookups.iter().step_by(256).all(|&v| v == 0);
        GpuOutputPacker {
            channels: plan.channels,
            frame_words: plan.frame_words,
            black_is_zero,
            frame_numbers_buf,
            out_packed_buf,
            readback_bufs,
            info_buf,
            pack_bg,
            frame_numbers_staging: Vec::with_capacity(self.max_batch_frames as usize),
        }
    }

    /// Submit `times` to readback `slot` (`0` or `1`) on the GPU without blocking.
    /// Pair with [`Self::collect_batch_packed`] so CPU scheduling and GPU execution
    /// overlap across consecutive batches. All-black batches skip the GPU completely.
    pub fn submit_batch_packed(
        &mut self,
        ctx: &GpuContext,
        packer: &mut GpuOutputPacker,
        slot: usize,
        times: &[SampleTime],
    ) -> Result<PendingPackedBatch, GpuError> {
        let slot = slot & 1;
        if times.is_empty() || packer.frame_words == 0 {
            return Ok(PendingPackedBatch {
                kind: PendingPackedKind::AllBlack {
                    frames: times.len(),
                },
            });
        }
        if times.len() > self.max_batch_frames as usize {
            return Err(GpuError::BatchTooLarge {
                requested: times.len(),
                capacity: self.max_batch_frames,
            });
        }

        let batch = self.scheduler.prepare_batch(times);
        if batch.all_black && packer.black_is_zero {
            return Ok(PendingPackedBatch {
                kind: PendingPackedKind::AllBlack {
                    frames: times.len(),
                },
            });
        }

        let mut encoder = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("donder-gpu packed batch encoder"),
            });
        self.encode_show_passes_into(ctx, &batch, &mut encoder);

        packer.frame_numbers_staging.clear();
        let data = self.scheduler.data();
        for &t in times {
            packer.frame_numbers_staging.push(data.frame_number_at(t));
        }
        ctx.queue.write_buffer(
            &packer.frame_numbers_buf,
            0,
            bytemuck::cast_slice(&packer.frame_numbers_staging),
        );
        let info = [
            batch.root_buffer * self.buffer_stride,
            self.plan_pixels,
            packer.frame_words,
            times.len() as u32,
        ];
        ctx.queue
            .write_buffer(&packer.info_buf, 0, bytemuck::cast_slice(&info));
        {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("donder-gpu pack_outputs"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&ctx.pack_pipeline);
            cpass.set_bind_group(0, &packer.pack_bg, &[]);
            cpass.dispatch_workgroups(
                packer.frame_words.div_ceil(WORKGROUP_SIZE),
                times.len() as u32,
                1,
            );
        }
        let copy_bytes = (times.len() as u64) * u64::from(packer.frame_words) * 4;
        encoder.copy_buffer_to_buffer(
            &packer.out_packed_buf,
            0,
            &packer.readback_bufs[slot],
            0,
            copy_bytes,
        );

        let submission = ctx.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        packer.readback_bufs[slot].slice(0..copy_bytes).map_async(
            wgpu::MapMode::Read,
            move |res| {
                let _ = tx.send(res);
            },
        );
        Ok(PendingPackedBatch {
            kind: PendingPackedKind::Gpu {
                slot,
                frames: times.len(),
                copy_bytes,
                submission,
                ready: rx,
            },
        })
    }

    /// Wait for a batch previously submitted via [`Self::submit_batch_packed`]
    /// and append its packed bytes (`frames * packer.channels`) to `out`.
    pub fn collect_batch_packed(
        &self,
        ctx: &GpuContext,
        packer: &GpuOutputPacker,
        pending: PendingPackedBatch,
        out: &mut Vec<u8>,
    ) -> Result<(), GpuError> {
        let channels = packer.channels as usize;
        match pending.kind {
            PendingPackedKind::AllBlack { frames } => {
                out.resize(out.len() + frames * channels, 0);
                Ok(())
            }
            PendingPackedKind::Gpu {
                slot,
                frames,
                copy_bytes,
                submission,
                ready,
            } => {
                ctx.device
                    .poll(wgpu::PollType::Wait {
                        submission_index: Some(submission),
                        timeout: None,
                    })
                    .map_err(|e| GpuError::Readback(e.to_string()))?;
                ready
                    .recv()
                    .map_err(|e| GpuError::Readback(e.to_string()))?
                    .map_err(|e| GpuError::Readback(e.to_string()))?;
                let slice = packer.readback_bufs[slot].slice(0..copy_bytes);
                {
                    let mapped = slice
                        .get_mapped_range()
                        .map_err(|e| GpuError::Readback(e.to_string()))?;
                    let word_stride = (packer.frame_words as usize) * 4;
                    if channels == word_stride {
                        out.extend_from_slice(&mapped);
                    } else {
                        out.reserve(frames * channels);
                        for frame in mapped.chunks_exact(word_stride) {
                            out.extend_from_slice(&frame[..channels]);
                        }
                    }
                }
                packer.readback_bufs[slot].unmap();
                Ok(())
            }
        }
    }

    /// Evaluate `times` on the GPU and pack them directly into controller/FSEQ
    /// bytes on the GPU, appending `times.len() * packer.channels` bytes to `out`.
    pub fn evaluate_batch_packed(
        &mut self,
        ctx: &GpuContext,
        packer: &mut GpuOutputPacker,
        times: &[SampleTime],
        out: &mut Vec<u8>,
    ) -> Result<(), GpuError> {
        let pending = self.submit_batch_packed(ctx, packer, 0, times)?;
        self.collect_batch_packed(ctx, packer, pending, out)
    }

    /// Evaluate `times` on the GPU without reading pixel colors back to the CPU.
    /// Waits for GPU execution to finish so callers can time or synchronize cleanly.
    pub fn evaluate_batch_gpu_only(
        &mut self,
        ctx: &GpuContext,
        times: &[SampleTime],
    ) -> Result<(), GpuError> {
        self.evaluate_batch_timed(ctx, times, false)?;
        Ok(())
    }

    /// Evaluate `times` in a single GPU submission and read back `times.len() * plan_pixels`
    /// RGB colors in frame-major order.
    pub fn evaluate_batch(
        &mut self,
        ctx: &GpuContext,
        times: &[SampleTime],
    ) -> Result<Vec<Color>, GpuError> {
        let (_, colors) = self.evaluate_batch_timed(ctx, times, true)?;
        Ok(colors)
    }

    /// Evaluate a single frame on the GPU and read back its RGB colors.
    pub fn evaluate_frame(
        &mut self,
        ctx: &GpuContext,
        time: SampleTime,
    ) -> Result<Vec<Color>, GpuError> {
        self.evaluate_batch(ctx, &[time])
    }

    /// Evaluate `times` with detailed per-phase timing breakdown.
    pub fn evaluate_batch_timed(
        &mut self,
        ctx: &GpuContext,
        times: &[SampleTime],
        readback: bool,
    ) -> Result<(BatchTimings, Vec<Color>), GpuError> {
        let total_start = Instant::now();
        if times.is_empty() {
            return Ok((BatchTimings::default(), Vec::new()));
        }
        if times.len() > self.max_batch_frames as usize {
            return Err(GpuError::BatchTooLarge {
                requested: times.len(),
                capacity: self.max_batch_frames,
            });
        }

        let t0 = Instant::now();
        let (mut encoder, pass_count, dispatch_count, root_buffer) =
            self.encode_show_passes(ctx, times);
        let schedule_us = t0.elapsed().as_secs_f64() * 1e6;
        let t1 = Instant::now();

        let total_pixels = (times.len() as u64) * u64::from(self.plan_pixels);
        let copy_bytes = total_pixels * 12;
        if readback && total_pixels > 0 {
            let info = [
                root_buffer * self.buffer_stride,
                self.plan_pixels,
                times.len() as u32,
                0u32,
            ];
            ctx.queue
                .write_buffer(&self.extract_info_buf, 0, bytemuck::cast_slice(&info));
            {
                let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("donder-gpu extract_root"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&ctx.extract_pipeline);
                cpass.set_bind_group(0, &self.extract_bg, &[]);
                cpass.dispatch_workgroups(
                    self.plan_pixels.div_ceil(WORKGROUP_SIZE),
                    times.len() as u32,
                    1,
                );
            }
            encoder.copy_buffer_to_buffer(
                &self.extract_out_buf,
                0,
                &self.readback_buf,
                0,
                copy_bytes,
            );
        }

        let submission = ctx.queue.submit([encoder.finish()]);
        let encode_submit_us = t1.elapsed().as_secs_f64() * 1e6;

        let t2 = Instant::now();
        let colors = if readback && total_pixels > 0 {
            let slice = self.readback_buf.slice(0..copy_bytes);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(wgpu::MapMode::Read, move |res| {
                let _ = tx.send(res);
            });
            ctx.device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: None,
                })
                .map_err(|e| GpuError::Readback(e.to_string()))?;
            rx.recv()
                .map_err(|e| GpuError::Readback(e.to_string()))?
                .map_err(|e| GpuError::Readback(e.to_string()))?;
            let out = {
                let mapped = slice
                    .get_mapped_range()
                    .map_err(|e| GpuError::Readback(e.to_string()))?;
                bytemuck::cast_slice::<u8, Color>(&mapped).to_vec()
            };
            self.readback_buf.unmap();
            out
        } else {
            ctx.device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(submission),
                    timeout: None,
                })
                .map_err(|e| GpuError::Readback(e.to_string()))?;
            Vec::new()
        };
        let gpu_wait_us = t2.elapsed().as_secs_f64() * 1e6;

        let timings = BatchTimings {
            schedule_us,
            encode_submit_us,
            gpu_wait_us,
            total_us: total_start.elapsed().as_secs_f64() * 1e6,
            pass_count,
            dispatch_count,
        };
        Ok((timings, colors))
    }

    fn encode_show_passes(
        &mut self,
        ctx: &GpuContext,
        times: &[SampleTime],
    ) -> (wgpu::CommandEncoder, usize, usize, u32) {
        let batch = self.scheduler.prepare_batch(times);
        let mut encoder = ctx
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("donder-gpu batch encoder"),
            });
        let (pass_count, dispatch_count) = self.encode_show_passes_into(ctx, &batch, &mut encoder);
        (encoder, pass_count, dispatch_count, batch.root_buffer)
    }

    fn encode_show_passes_into(
        &mut self,
        ctx: &GpuContext,
        batch: &GpuFrameBatch,
        encoder: &mut wgpu::CommandEncoder,
    ) -> (usize, usize) {
        let dispatch_count = batch.dispatches.len();
        let mut rebuild_bg = false;
        let needed_dispatches = dispatch_count.max(1);
        if needed_dispatches > self.dispatch_capacity {
            self.dispatch_capacity = needed_dispatches.next_power_of_two();
            self.dispatch_buf = create_dispatch_buf(&ctx.device, self.dispatch_capacity);
            rebuild_bg = true;
        }
        let needed_words = batch.batch_words.len().max(1);
        if needed_words > self.batch_words_capacity {
            self.batch_words_capacity = needed_words.next_power_of_two();
            self.batch_words_buf = create_batch_words_buf(&ctx.device, self.batch_words_capacity);
            rebuild_bg = true;
        }
        let needed_group = (batch.group_words as usize).max(1);
        if needed_group > self.group_capacity {
            self.group_capacity = needed_group.next_power_of_two();
            self.group_buf = create_group_buf(&ctx.device, self.group_capacity);
            rebuild_bg = true;
        }

        let mut pass_groups: Vec<Vec<(PassKind, u32, u32, u32)>> = Vec::new();
        let mut current_group: Vec<(PassKind, u32, u32, u32)> = Vec::new();
        let mut uniform_count = 0usize;
        for &pass in &batch.passes {
            if matches!(pass, GpuPass::Barrier) {
                if !current_group.is_empty() {
                    pass_groups.push(std::mem::take(&mut current_group));
                }
                continue;
            }
            let (kind, start, count, workgroups_x) = match pass {
                GpuPass::Clear { start, count } => (
                    PassKind::Clear,
                    start,
                    count,
                    self.plan_pixels.div_ceil(WORKGROUP_SIZE),
                ),
                GpuPass::Copy { start, count } => (
                    PassKind::Copy,
                    start,
                    count,
                    self.plan_pixels.div_ceil(WORKGROUP_SIZE),
                ),
                GpuPass::MixMax { start, count } => (
                    PassKind::MixMax,
                    start,
                    count,
                    self.plan_pixels.div_ceil(WORKGROUP_SIZE),
                ),
                GpuPass::Fill {
                    start,
                    count,
                    max_pixels,
                } => (
                    PassKind::Fill,
                    start,
                    count,
                    max_pixels.div_ceil(WORKGROUP_SIZE),
                ),
                GpuPass::GroupReduce {
                    program,
                    start,
                    count,
                } => (PassKind::GroupReduce(program), start, count, 1),
                GpuPass::Scan {
                    program,
                    start,
                    count,
                } => (
                    PassKind::Scan(program),
                    start,
                    count,
                    self.fixture_count.div_ceil(WORKGROUP_SIZE),
                ),
                GpuPass::Program {
                    program,
                    start,
                    count,
                    max_pixels,
                } => (
                    PassKind::Program(program),
                    start,
                    count,
                    max_pixels.div_ceil(WORKGROUP_SIZE),
                ),
                GpuPass::Barrier => unreachable!(),
            };
            if workgroups_x == 0 || count == 0 {
                continue;
            }
            let mut offset = 0u32;
            while offset < count {
                let chunk = (count - offset).min(MAX_DISPATCH_Y);
                current_group.push((kind, start + offset, chunk, workgroups_x));
                uniform_count += 1;
                offset += chunk;
            }
        }
        if !current_group.is_empty() {
            pass_groups.push(current_group);
        }

        let needed_uniforms = uniform_count.max(1);
        if needed_uniforms > self.pass_uniform_capacity {
            self.pass_uniform_capacity = needed_uniforms.next_power_of_two();
            self.pass_uniform_buf = create_pass_uniform_buf(
                &ctx.device,
                self.pass_uniform_capacity,
                ctx.uniform_stride,
            );
            rebuild_bg = true;
        }
        if rebuild_bg {
            self.program_bg = make_program_bg(
                ctx,
                &self.static_buf,
                &self.show_uniform_buf,
                &self.dispatch_buf,
                &self.batch_words_buf,
                &self.frame_buf,
                &self.scan_buf,
                &self.pass_uniform_buf,
                &self.group_buf,
            );
        }

        if !batch.dispatches.is_empty() {
            ctx.queue.write_buffer(
                &self.dispatch_buf,
                0,
                bytemuck::cast_slice(&batch.dispatches),
            );
        }
        if !batch.batch_words.is_empty() {
            ctx.queue.write_buffer(
                &self.batch_words_buf,
                0,
                bytemuck::cast_slice(&batch.batch_words),
            );
        }

        let stride = ctx.uniform_stride as usize;
        self.pass_uniform_staging
            .resize(uniform_count.max(1) * stride, 0);
        let mut u_idx = 0usize;
        for group in &pass_groups {
            for &(_, start, count, _) in group {
                let off = u_idx * stride;
                let info = [start, count, 0u32, 0u32];
                self.pass_uniform_staging[off..off + 16]
                    .copy_from_slice(bytemuck::cast_slice(&info));
                u_idx += 1;
            }
        }
        if uniform_count > 0 {
            ctx.queue.write_buffer(
                &self.pass_uniform_buf,
                0,
                &self.pass_uniform_staging[..uniform_count * stride],
            );
        }

        let mut dyn_idx = 0u32;
        for group in &pass_groups {
            let mut cpass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: None,
                timestamp_writes: None,
            });
            for &(kind, _, count, wg_x) in group {
                let dyn_offset = dyn_idx * ctx.uniform_stride;
                dyn_idx += 1;
                let pipeline = match kind {
                    PassKind::Clear => &ctx.clear_pipeline,
                    PassKind::Copy => &ctx.copy_pipeline,
                    PassKind::MixMax => &ctx.mix_pipeline,
                    PassKind::Fill => &ctx.fill_pipeline,
                    PassKind::GroupReduce(prog_idx) => {
                        let fp = self.program_fingerprints[prog_idx as usize];
                        let Some(Some(p)) = ctx.pipelines.get(&fp).map(|c| c.group.as_ref()) else {
                            continue;
                        };
                        p
                    }
                    PassKind::Scan(prog_idx) => {
                        let fp = self.program_fingerprints[prog_idx as usize];
                        let Some(Some(p)) = ctx.pipelines.get(&fp).map(|c| c.scan.as_ref()) else {
                            continue;
                        };
                        p
                    }
                    PassKind::Program(prog_idx) => {
                        let fp = self.program_fingerprints[prog_idx as usize];
                        let Some(Some(p)) = ctx.pipelines.get(&fp).map(|c| c.main.as_ref()) else {
                            continue;
                        };
                        p
                    }
                };
                cpass.set_pipeline(pipeline);
                cpass.set_bind_group(0, &self.program_bg, &[dyn_offset]);
                cpass.dispatch_workgroups(wg_x, count, 1);
            }
        }
        (pass_groups.len(), dispatch_count)
    }
}

/// GPU-resident `Unorm8x4` RGBA preview color buffer directly bindable as
/// `donder-preview`'s vertex color buffer with zero CPU readback.
pub struct GpuPreviewTarget {
    rgba_buf: wgpu::Buffer,
    info_buf: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    plan_pixels: u32,
    max_frames: u32,
}

impl GpuPreviewTarget {
    /// Vertex buffer slice (`Unorm8x4` per pixel) for `frame_index` in the last
    /// encoded batch (`0..max_frames`).
    pub fn frame_slice(&self, frame_index: u32) -> wgpu::BufferSlice<'_> {
        if self.plan_pixels == 0 {
            return self.rgba_buf.slice(..);
        }
        let stride = u64::from(self.plan_pixels) * 4;
        let start = u64::from(frame_index) * stride;
        self.rgba_buf.slice(start..start + stride)
    }

    pub fn max_frames(&self) -> u32 {
        self.max_frames
    }

    pub fn plan_pixels(&self) -> u32 {
        self.plan_pixels
    }
}

/// An in-flight packed GPU batch submitted to one of [`GpuOutputPacker`]'s
/// double-buffered readback slots.
pub struct PendingPackedBatch {
    kind: PendingPackedKind,
}

enum PendingPackedKind {
    AllBlack {
        frames: usize,
    },
    Gpu {
        slot: usize,
        frames: usize,
        copy_bytes: u64,
        submission: wgpu::SubmissionIndex,
        ready: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    },
}

/// Double-buffered GPU resources for packing logical show pixels directly into
/// controller/FSEQ output bytes on the GPU.
pub struct GpuOutputPacker {
    channels: u32,
    frame_words: u32,
    black_is_zero: bool,
    frame_numbers_buf: wgpu::Buffer,
    out_packed_buf: wgpu::Buffer,
    readback_bufs: [wgpu::Buffer; 2],
    info_buf: wgpu::Buffer,
    pack_bg: wgpu::BindGroup,
    frame_numbers_staging: Vec<u32>,
}

#[derive(Clone, Copy)]
enum PassKind {
    Clear,
    Copy,
    MixMax,
    Fill,
    GroupReduce(u32),
    Scan(u32),
    Program(u32),
}

async fn request_compute_device(
    instance: &wgpu::Instance,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue), GpuError> {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
        .map_err(|e| GpuError::Adapter(e.to_string()))?;
    let adapter_limits = adapter.limits();
    let limits = wgpu::Limits {
        max_buffer_size: adapter_limits.max_buffer_size,
        max_storage_buffer_binding_size: adapter_limits.max_storage_buffer_binding_size,
        ..wgpu::Limits::default()
    };
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("donder-gpu compute device"),
            required_features: wgpu::Features::empty(),
            required_limits: limits,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
            memory_hints: wgpu::MemoryHints::Performance,
            trace: wgpu::Trace::Off,
        })
        .await
        .map_err(|e| GpuError::Device(e.to_string()))?;
    Ok((adapter, device, queue))
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn uniform_entry(binding: u32, has_dynamic_offset: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset,
            min_binding_size: None,
        },
        count: None,
    }
}

fn create_dispatch_buf(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("donder-gpu dispatches"),
        size: (capacity * std::mem::size_of::<GpuDispatchItem>()) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_batch_words_buf(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("donder-gpu batch_words"),
        size: (capacity * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn create_group_buf(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("donder-gpu group_buffers"),
        size: (capacity * 4) as u64,
        usage: wgpu::BufferUsages::STORAGE,
        mapped_at_creation: false,
    })
}

fn create_pass_uniform_buf(device: &wgpu::Device, capacity: usize, stride: u32) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("donder-gpu pass_info"),
        size: (capacity * stride as usize) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

#[allow(clippy::too_many_arguments)]
fn make_program_bg(
    ctx: &GpuContext,
    static_buf: &wgpu::Buffer,
    show_uniform_buf: &wgpu::Buffer,
    dispatch_buf: &wgpu::Buffer,
    batch_words_buf: &wgpu::Buffer,
    frame_buf: &wgpu::Buffer,
    scan_buf: &wgpu::Buffer,
    pass_uniform_buf: &wgpu::Buffer,
    group_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    ctx.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("donder-gpu program bind group"),
        layout: &ctx.program_bgl,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: static_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: show_uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: dispatch_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: batch_words_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: frame_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: scan_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: pass_uniform_buf,
                    offset: 0,
                    size: NonZeroU64::new(16),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: group_buf.as_entire_binding(),
            },
        ],
    })
}
