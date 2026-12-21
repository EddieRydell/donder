use crate::{Result, diagnostics, warnings};
use donder_compiler::{Compiler, Target};
use donder_model::{
    Built, Selection,
    data::{Declaration, Id, Protocol, Sequence, Target as Kind},
};
use donder_project_io::{ProjectSession, assets::Cache};
use donder_runtime::Player;
use donder_values::{Color, Tick};
use rayon::prelude::*;
use std::{
    fmt::Write as _,
    io::{BufWriter, Write},
    num::NonZeroU32,
    path::Path,
};

type Playback = Player<Vec<u8>, Vec<u32>>;

pub(super) fn sequence(data: &ProjectSession, name: &str) -> Result<Id> {
    if let Some(id) = data.find(Kind::Sequence, name) {
        return Ok(id);
    }
    let mut sequences = data
        .project
        .names
        .iter()
        .filter_map(|(&id, n)| {
            (data.project.target(id) == Some(Kind::Sequence)
                || data
                    .owner(id)
                    .and_then(|doc| data.document(doc))
                    .is_some_and(|doc| doc.state == donder_project_io::State::Deferred))
            .then_some(n.as_str())
        })
        .collect::<Vec<_>>();
    sequences.sort_unstable();
    Err(format!(
        "No sequence named `{name}`. Sequences: {}",
        sequences.join(", ")
    )
    .into())
}
fn show(session: &ProjectSession, id: Id) -> Result<&Sequence> {
    let Ok(Declaration::Sequence(s)) = session.project.get(id) else {
        return Err("Expected a sequence".into());
    };
    Ok(s)
}
pub(super) fn player(built: &Built) -> Result<Playback> {
    let image = Compiler::default()
        .compile(&built.program, &Target::DESKTOP)
        .map_err(|e| format!("Compilation failed: {e:?}"))?;
    Ok(Player::new(image).map_err(|e| format!("Cannot load show: {e:?}"))?)
}
fn prepare(data: &mut ProjectSession, id: Id, cache: &mut Cache) -> Result<(Built, Playback)> {
    let built = data
        .program(id, &Selection::All, cache)
        .map_err(diagnostics)?;
    warnings(data);
    let player = player(&built)?;
    Ok((built, player))
}

fn tick(t: f64) -> Result<Tick> {
    let micros = (t * 1e6).round();
    if !(0. ..=u32::MAX as f64).contains(&micros) {
        return Err("Time outside the player clock".into());
    }
    Ok(Tick(micros as u32))
}
fn rgb(color: Color) -> [u8; 3] {
    color
        .0
        .map(|n| (n.get().unwrap_or_default().clamp(0., 1.) * 255.).round() as u8)
}
fn write_colors(output: &mut impl Write, name: &str, items: &[[u8; 3]]) -> Result<()> {
    write!(output, "  {name} ({}):", items.len())?;
    for run in items.chunk_by(|a, b| a == b) {
        let [r, g, b] = run[0];
        write!(output, " #{r:02x}{g:02x}{b:02x}")?;
        if run.len() > 1 {
            write!(output, "\u{d7}{}", run.len())?;
        }
    }
    writeln!(output)?;
    Ok(())
}

pub(super) fn print(
    mut data: ProjectSession,
    name: &str,
    at: Vec<f64>,
    range: [Option<f64>; 3],
    targets: &[String],
) -> Result<()> {
    let (from, step, count) = match range {
        [None, None, None] if !at.is_empty() => (0., 0., 0),
        [Some(a), Some(b), Some(step)] if a <= b && step > 0. => {
            tick(b)?;
            let steps = (b - a) / step;
            if steps >= u32::MAX as f64 {
                return Err("Too many observations".into());
            }
            (
                a,
                step,
                (steps + steps.max(1.) * f64::EPSILON * 4.).floor() as u32 + 1,
            )
        }
        _ => return Err("Give a time with --at, or a range with --from, --to and --step.".into()),
    };
    let id = sequence(&data, name)?;
    let geo = data.project.geometry().map_err(|e| e.message)?;
    let mut include = vec![targets.is_empty(); geo.fixtures.len()];
    for target in targets {
        let members = geo
            .targets
            .get(target)
            .ok_or_else(|| format!("Unknown fixture or group `{target}`."))?;
        for &p in members.iter().flatten() {
            include[geo.pixels[p].fixture as usize] = true;
        }
    }
    let (_, mut player) = prepare(&mut data, id, &mut Cache::default())?;
    let rate = NonZeroU32::new(show(&data, id)?.frame_rate as u32).ok_or("Invalid frame rate")?;
    let mut output = BufWriter::new(std::io::stdout().lock());
    let mut pixels = Vec::with_capacity(geo.pixels.len());
    for seconds in at
        .into_iter()
        .chain((0..count).map(|n| from + f64::from(n) * step))
    {
        tick(seconds)?;
        // This CLI reports authored frame numbers. Direct playback and
        // export observe their own exact clocks.
        let frame = (seconds * f64::from(rate.get())).floor() as u32;
        let time = Tick::from_frame(frame, rate).ok_or("Frame outside player clock")?;
        writeln!(output, "{name} @ {seconds}s (frame {frame})")?;
        pixels.clear();
        pixels.extend(player.render(time).output.iter().map(rgb));
        let mut offset = 0;
        for group in geo.pixels.chunk_by(|a, b| a.fixture == b.fixture) {
            let i = group[0].fixture as usize;
            let end = offset + group.len();
            if include[i] {
                write_colors(&mut output, &geo.fixtures[i], &pixels[offset..end])?;
            }
            offset = end;
        }
    }
    output.flush()?;
    Ok(())
}

pub(super) fn preview(
    data: &mut ProjectSession,
    id: Id,
    request: donder_editor::Preview,
) -> Result<()> {
    use donder_editor::PreviewRange;
    use donder_preview::{Audio, HD, Pixel, Preview};
    let range = request.range()?;
    let output = request.output;
    let mut cache = Cache::default();
    let (_, mut player) = prepare(data, id, &mut cache)?;
    let geo = data.project.geometry().map_err(|e| e.message)?;
    let pixels = geo
        .pixels
        .iter()
        .zip(&geo.diameters)
        .map(|(p, &diameter)| Pixel {
            position: p.position.map(|n| n.get().expect("validated geometry")),
            diameter,
        })
        .collect::<Vec<_>>();
    let mut view = Preview::new(&pixels, HD[0], HD[1])?;
    match range {
        PreviewRange::Frame(t) => {
            view.png(&output, &player.render(t).output.iter().collect::<Vec<_>>())?;
        }
        PreviewRange::Video { from, to, fps } => {
            let sequence = show(data, id)?;
            let to = if let Some(end) = to {
                end
            } else {
                Tick(sequence.duration.micros().try_into()?)
            };
            let song = if let Some(path) = &sequence.audio {
                match cache.song(&data.path().join(&path.0)) {
                    Ok(song) => Some(song),
                    Err(donder_project_io::assets::Error::Missing(_)) => None,
                    Err(e) => return Err(e.into()),
                }
            } else {
                None
            };
            let audio = song.as_ref().map(|song| Audio {
                sample_rate: song.sample_rate(),
                channels: 1,
                samples: song.samples(),
            });
            view.mp4(&output, from, to, fps, audio, |t, colors| {
                for (dest, src) in colors.iter_mut().zip(player.render(t).output.iter()) {
                    *dest = src;
                }
            })?;
        }
    }
    println!("Wrote {}", output.display());
    Ok(())
}

pub(super) fn export(data: ProjectSession, pairs: &[String], step_ms: Option<u8>) -> Result<()> {
    if !pairs.len().is_multiple_of(2) {
        return Err("Give a sequence and destination file for each export.".into());
    }
    let jobs = pairs
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| Ok((sequence(&data, &pair[0])?, Path::new(&pair[1]))))
        .collect::<Result<Vec<_>>>()?;
    let mut paths = std::collections::BTreeSet::new();
    for (_, path) in &jobs {
        if !paths.insert(std::path::absolute(path)?) {
            return Err("Duplicate output file".into());
        }
    }
    if let Some(step) = step_ms.filter(|&step| step > 10) {
        eprintln!(
            "warning: {step} ms per frame plays less smoothly than live output. Use 10 ms or less."
        );
    }
    let results = jobs
        .par_iter()
        .map_init(
            || (data.clone(), Cache::default()),
            |(session, cache), &(id, path)| -> Result<String> {
                let (built, mut playback) = prepare(session, id, cache)?;
                let s = show(session, id)?;
                let step = step_ms
                    .unwrap_or_else(|| (1000. / s.frame_rate as f64).round().clamp(1., 255.) as u8);
                let parent = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let mut file = tempfile::NamedTempFile::new_in(parent)?;
                {
                    let mut buf = BufWriter::new(&mut file);
                    donder_output::export_fseq(
                        &mut buf,
                        &session.project,
                        &built.outputs,
                        &mut playback,
                        s.duration,
                        step,
                        |_, _| {},
                    )?;
                    buf.flush()?;
                }
                file.persist(path)?;
                let mut message = format!("Wrote {} at {step} ms per frame:\n", path.display());
                for output in &built.outputs {
                    let key = output.controller;
                    let Ok(Declaration::Controller(c)) = session.project.get(key) else {
                        return Err("Missing controller".into());
                    };
                    if let Protocol::E131 {
                        fseq_channel: Some(first),
                        channels,
                        universes,
                        start_universe,
                        ..
                    }
                    | Protocol::ArtNet {
                        fseq_channel: Some(first),
                        channels,
                        universes,
                        start_universe,
                        ..
                    } = &c.protocol
                    {
                        let doc = session
                            .owner(key)
                            .and_then(|d| session.document(d))
                            .ok_or("Missing controller document")?;
                        writeln!(
                            message,
                            "  channels {first}-{}: {}#{} / universes {start_universe}\u{2013}{}",
                            first + channels * universes - 1,
                            doc.path,
                            session.project.names[&key],
                            start_universe + universes - 1
                        )?;
                    }
                }
                Ok(message)
            },
        )
        .collect::<Vec<_>>();
    for result in results {
        print!("{}", result?);
    }
    Ok(())
}
