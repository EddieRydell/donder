//! Print a sequence's fixture colors at chosen times, so a show can be checked
//! without the Preview.
use core::time::Duration;
use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;

use donder_editor::dto::ComputeBackend;
use donder_frontend::data::canonical_duration;
use donder_language::{time::sample_time_from_frame, values::Color};
use donder_model::{FixtureId, Layout, SequenceId};
use donder_project_io::ProjectSession;

const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// Times to sample: each `at`, then `from` through `to` every `step`.
pub(crate) struct Times {
    pub(crate) at: Vec<Duration>,
    pub(crate) range: Option<(Duration, Duration, Duration)>,
}

impl Times {
    fn expand(self) -> Result<Vec<Duration>, String> {
        let mut times = self.at;
        if let Some((from, to, step)) = self.range {
            if step.is_zero() {
                return Err("--step must be longer than 0s.".into());
            }
            let mut time = from;
            while time <= to {
                times.push(time);
                time += step;
            }
        }
        if times.is_empty() {
            return Err("Give a time with --at, or a range with --from, --to and --step.".into());
        }
        Ok(times)
    }
}

pub(crate) fn render(
    session: &ProjectSession,
    id: &SequenceId,
    times: Times,
    targets: &[String],
    compute: ComputeBackend,
) -> Result<String, String> {
    let times = times.expand()?;
    let project = session.project();
    let name = |id: donder_model::ObjectId| session.address_of(id).object().to_string();
    let layout = project.layout().object();
    let selected = selected_fixtures(layout, &name(project.root().layout.into()), targets)?;
    let selected_show = project
        .show(
            donder_model::ShowId::Sequence(*id),
            donder_model::Retain::All,
        )
        .map_err(|e| e.to_string())?;
    let mut compiler = donder_compiler::Compiler::default();
    let (cpu_show, gpu_show) = match compute {
        ComputeBackend::Cpu => (
            Some(
                compiler
                    .compile(selected_show.program())
                    .map_err(|e| e.to_string())?,
            ),
            None,
        ),
        ComputeBackend::Gpu => (
            None,
            Some(
                compiler
                    .compile_gpu(selected_show.program())
                    .map_err(|e| e.to_string())?,
            ),
        ),
    };
    let (rate, frame_count, fixtures) = match (&cpu_show, &gpu_show) {
        (Some(prepared), None) => (
            prepared.frame_rate(),
            prepared.frame_count(),
            prepared.fixtures(),
        ),
        (None, Some(gpu)) => (
            gpu.data.frame_rate(),
            gpu.data.frame_count(),
            gpu.data.fixtures(),
        ),
        _ => unreachable!(),
    };
    // Each fixture's label and selected pixels, or `None` when none are.
    let mut pixel_offset = 0usize;
    let labels =
        fixtures
            .iter()
            .map(|fixture| {
                let start = pixel_offset;
                pixel_offset += fixture.pixel_count as usize;
                let name = layout
                    .fixture(FixtureId(fixture.id))
                    .map(|fixture| fixture.name.as_str())
                    .ok_or("A prepared fixture is missing from the layout.")?;
                let pixels: Vec<usize> = match &selected {
                    None => (0..fixture.pixel_count as usize).collect(),
                    Some(parts) => parts.get(&fixture.id).map_or_else(Vec::new, |spans| {
                        (0..fixture.pixel_count)
                            .filter(|pixel| spans.iter().any(|span| span.contains(pixel)))
                            .map(|pixel| pixel as usize)
                            .collect()
                    }),
                };
                Ok((!pixels.is_empty())
                    .then(|| (format!("{name} ({}):", pixels.len()), start, pixels)))
            })
            .collect::<Result<Vec<_>, String>>()?;
    let width = labels
        .iter()
        .flatten()
        .map(|(label, _, _)| label.len())
        .max()
        .unwrap_or(0);
    let sequence = name((*id).into());
    let mut resolved_times = Vec::with_capacity(times.len());
    for time in times {
        let time_text = canonical_duration(time);
        let past_end = || format!("{time_text} is past the end of `{sequence}`.");
        let frame = u32::try_from(time.as_nanos() * u128::from(rate) / NANOS_PER_SECOND)
            .ok()
            .filter(|&frame| frame < frame_count)
            .ok_or_else(past_end)?;
        let sample_time = sample_time_from_frame(frame, rate).map_err(|_| past_end())?;
        resolved_times.push((time_text, frame, sample_time));
    }
    let mut text = String::new();
    match (cpu_show, gpu_show) {
        (Some(prepared), None) => {
            let mut playback = prepared.into_playback();
            for (time_text, frame, sample_time) in resolved_times {
                let _ = writeln!(text, "{sequence} @ {time_text} (frame {frame})");
                let evaluated = playback.evaluate(sample_time);
                let all_colors = evaluated.colors();
                for (label, offset, pixels) in labels.iter().flatten() {
                    let colors: Vec<Color> = pixels
                        .iter()
                        .map(|&pixel| all_colors[offset + pixel])
                        .collect();
                    let _ = writeln!(text, "  {label:<width$} {}", runs(&colors));
                }
            }
        }
        (None, Some(gpu_show)) => {
            const GPU_RENDER_BATCH: usize = 64;
            let mut ctx = donder_gpu::GpuContext::new().map_err(|e| e.to_string())?;
            let batch_cap = resolved_times.len().clamp(1, GPU_RENDER_BATCH) as u32;
            let mut gpu_pb = donder_gpu::GpuPlayback::new(&mut ctx, &gpu_show, batch_cap)
                .map_err(|e| e.to_string())?;
            let plan_pixels = gpu_pb.plan_pixels() as usize;
            for chunk in resolved_times.chunks(GPU_RENDER_BATCH) {
                let sample_times: Vec<_> = chunk.iter().map(|&(_, _, st)| st).collect();
                let batch_colors = gpu_pb
                    .evaluate_batch(&ctx, &sample_times)
                    .map_err(|e| e.to_string())?;
                for (ci, (time_text, frame, _)) in chunk.iter().enumerate() {
                    let _ = writeln!(text, "{sequence} @ {time_text} (frame {frame})");
                    let all_colors = if plan_pixels == 0 {
                        &[][..]
                    } else {
                        &batch_colors[ci * plan_pixels..(ci + 1) * plan_pixels]
                    };
                    for (label, offset, pixels) in labels.iter().flatten() {
                        let colors: Vec<Color> = pixels
                            .iter()
                            .map(|&pixel| all_colors[offset + pixel])
                            .collect();
                        let _ = writeln!(text, "  {label:<width$} {}", runs(&colors));
                    }
                }
            }
        }
        (None, None) | (Some(_), Some(_)) => unreachable!(),
    }
    Ok(text)
}

/// Each placed fixture's pixel spans a selection denotes, by fixture id.
type Selected = HashMap<u32, Vec<Range<u32>>>;

/// Each placed fixture's pixel spans the named fixtures and groups denote;
/// `None` selects all.
fn selected_fixtures(
    layout: &Layout,
    layout_name: &str,
    targets: &[String],
) -> Result<Option<Selected>, String> {
    if targets.is_empty() {
        return Ok(None);
    }
    let mut selected = Selected::new();
    for target in targets {
        let fixture = layout
            .iter_fixtures()
            .find(|fixture| fixture.name.as_str() == target)
            .ok_or_else(|| {
                format!("The layout `{layout_name}` has no fixture or group named `{target}`.")
            })?;
        for part in layout.members(fixture.id) {
            let span = part.pixels.map_or(0..u32::MAX, |span| {
                span.start..span.start.saturating_add(span.count)
            });
            selected.entry(part.fixture.0).or_default().push(span);
        }
    }
    Ok(Some(selected))
}

/// Colors in pixel order as 8-bit hex, each run of one color written once
/// with its length.
fn runs(pixels: &[Color]) -> String {
    let mut text = String::new();
    for run in pixels.chunk_by(|a, b| a.to_bytes() == b.to_bytes()) {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&run[0].to_hex());
        if run.len() > 1 {
            let _ = write!(text, "×{}", run.len());
        }
    }
    text
}
