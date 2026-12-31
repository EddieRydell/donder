#![deny(unsafe_code)]
use camino::Utf8PathBuf;
use clap::{Parser, Subcommand, ValueEnum};
use core::time::Duration;
use donder_editor::dto::ComputeBackend;

/// CLI value for `--compute <cpu|gpu>`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub(crate) enum ComputeArg {
    #[default]
    Cpu,
    Gpu,
}

impl From<ComputeArg> for ComputeBackend {
    fn from(value: ComputeArg) -> Self {
        match value {
            ComputeArg::Cpu => Self::Cpu,
            ComputeArg::Gpu => Self::Gpu,
        }
    }
}

mod live;
mod preview;
mod render;
mod sources;
mod test;

#[derive(Debug, Parser)]
#[command(
    name = "donder",
    version,
    about = "Check, render and export local Donder projects, and generate language references"
)]
pub struct Cli {
    #[arg(short, long, default_value = ".")]
    path: Utf8PathBuf,
    /// Use the open editor identified by "sessions". Disk commands never attach.
    #[arg(long, conflicts_with = "path")]
    attach: Option<u32>,
    #[command(subcommand)]
    command: Command,
}
impl Cli {
    pub fn parse_args() -> Self {
        Self::parse()
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the shared source tools or run one with a JSON object (use "-" for stdin).
    Source {
        tool: Option<String>,
        #[arg(default_value = "{}")]
        arguments: String,
    },
    /// List local editors and their process IDs.
    Sessions,
    /// List the attached editor's GUI bindings, describe a binding/type, or call it with named JSON arguments.
    Gui {
        /// The exact name reported by this editor. Omit to list available bindings.
        name: Option<String>,
        /// JSON object, or "-" for stdin. Defaults to {}.
        #[arg(requires = "name", conflicts_with = "describe")]
        arguments: Option<String>,
        /// Show the argument types or a named type instead of calling a binding.
        #[arg(long)]
        describe: bool,
    },
    #[command(flatten)]
    Live(live::Live),
    /// Render a Preview frame (.png) or a video with its song (.mp4).
    Preview(preview::Preview),
    /// Validate the project's local imports, definitions, targets, and assets.
    Check,
    /// Render a sequence for every controller of the project with an FSEQ channel into an FSEQ v2 file for FPP.
    ///
    /// Give more sequences, each with its file, to export them from one load of the project, several at a time.
    ExportFseq {
        /// A sequence's declared name, then the file to write it to; repeat the pair for more sequences.
        #[arg(required = true, num_args = 2.., value_names = ["SEQUENCE", "OUTPUT"])]
        exports: Vec<String>,
        /// Milliseconds between frames; defaults to the step closest to each sequence's frame rate.
        #[arg(long)]
        step_ms: Option<u8>,
        /// Where to evaluate frames (`cpu` or `gpu`).
        #[arg(long, value_enum, default_value_t = ComputeArg::Cpu)]
        compute: ComputeArg,
    },
    /// Print each fixture's colors at the given times of a sequence, with
    /// repeated colors written once as `#rrggbb×count`.
    Render {
        /// The sequence's declared name.
        sequence: String,
        /// A time to sample in seconds, like `12.5s` or `12.5`; repeat for several.
        #[arg(long, value_parser = donder_frontend::data::parse_duration)]
        at: Vec<Duration>,
        /// Sample every `--step` from `--from` through `--to`.
        #[arg(long, value_parser = donder_frontend::data::parse_duration, requires_all = ["to", "step"])]
        from: Option<Duration>,
        #[arg(long, value_parser = donder_frontend::data::parse_duration, requires_all = ["from", "step"])]
        to: Option<Duration>,
        #[arg(long, value_parser = donder_frontend::data::parse_duration, requires_all = ["from", "to"])]
        step: Option<Duration>,
        /// Only this fixture or group of the active layout; repeat for several.
        #[arg(long)]
        target: Vec<String>,
        /// Where to evaluate frames (`cpu` or `gpu`).
        #[arg(long, value_enum, default_value_t = ComputeArg::Cpu)]
        compute: ComputeArg,
    },
    /// Put a show's layout, controllers and routes in this new project, from
    /// an xLights show folder or a Vixen profile folder.
    Import {
        profile: Utf8PathBuf,
        /// Include editable sequences and music from the show folder.
        #[arg(long)]
        sequences: bool,
        /// Include only this profile-relative sequence. Repeat for multiple files.
        #[arg(long, conflicts_with = "sequences")]
        sequence: Vec<String>,
        /// Meters between neighbouring pixels, which sets the layout's size;
        /// defaults to an xLights layout's ruler, or else 7.5 cm.
        #[arg(long)]
        pixel_spacing: Option<f64>,
        /// The Vixen preview to place shapes from, when the profile has
        /// several enabled.
        #[arg(long)]
        preview: Option<String>,
    },
    /// Add a Vixen sequence (`.tim`) to this project as a new sequence, its
    /// effects as clips of the standard library on the fixtures and groups
    /// the setup import made from the same Vixen profile.
    ImportVixenSequence {
        /// The Vixen profile folder the project's setup was imported from.
        profile: Utf8PathBuf,
        /// The `.tim` file.
        sequence: Utf8PathBuf,
        /// The new sequence's name.
        #[arg(long)]
        name: String,
        /// The Vixen preview the setup import placed shapes from, when the
        /// profile has several enabled.
        #[arg(long)]
        preview: Option<String>,
    },
    /// Write the generated effect-language builtin reference.
    #[command(hide = true)]
    Builtins { output: Utf8PathBuf },
    /// Stream test patterns to the project's E1.31 and Art-Net controllers,
    /// reading one per line from standard input until it ends.
    #[command(after_help = test::HELP)]
    Test,
    /// Run the language server over standard input and output.
    Lsp,
}

/// The project at `path` with the audio its effects read analyzed and their
/// fonts rasterized, or why it does not load.
fn load(path: &camino::Utf8Path) -> Result<donder_project_io::ProjectSession, String> {
    let session =
        donder_project_io::check_project(path, &Default::default(), &mut Default::default())
            .into_session()
            .map_err(|diagnostics| diagnostics_text(&diagnostics))?;
    let pending = session.project().pending_derivations();
    derive(session, pending)
}

/// Use the same declaration index as the editor. Only requested bodies and
/// their assets belong to a render job. `check` still admits the entire show.
fn load_sequences<'a>(
    path: &camino::Utf8Path,
    names: impl Iterator<Item = &'a str>,
) -> Result<
    (
        donder_project_io::ProjectSession,
        Vec<donder_model::SequenceId>,
    ),
    String,
> {
    let mut session =
        donder_project_io::check_editor_project(path, &Default::default(), &mut Default::default())
            .into_session()
            .map_err(|errors| diagnostics_text(&errors))?;
    let ids = names
        .map(|name| find_sequence(&session, name))
        .collect::<Result<Vec<_>, _>>()?;
    let documents = ids
        .iter()
        .map(|&id| session.address_of(id).document().to_owned())
        .collect::<Vec<_>>();
    session
        .load_sequences(&documents)
        .map_err(|errors| diagnostics_text(&errors))?;
    let project = session.project();
    let mut pending = Vec::new();
    for &id in &ids {
        let sequence = project
            .get::<donder_model::Sequence>(id)
            .ok_or("Sequence is missing.")?;
        for item in project.sequence_derivations(sequence) {
            if !pending.contains(&item) {
                pending.push(item);
            }
        }
    }
    Ok((derive(session, pending)?, ids))
}

fn derive(
    mut session: donder_project_io::ProjectSession,
    pending: Vec<donder_model::Derivation>,
) -> Result<donder_project_io::ProjectSession, String> {
    let mut files: Vec<(donder_model::AssetId, Vec<donder_model::Derivation>)> = Vec::new();
    for derivation in pending {
        match files
            .iter_mut()
            .find(|(asset, _)| asset == derivation.asset())
        {
            Some((_, derivations)) => derivations.push(derivation),
            None => files.push((derivation.asset().clone(), vec![derivation])),
        }
    }
    let mut results = Vec::new();
    for (asset, derivations) in files {
        let asset = session.asset(&asset).ok_or("an asset is missing")?;
        let Some(path) = asset.available_path().map(ToOwned::to_owned) else {
            let reason = asset
                .unavailable_reason()
                .unwrap_or_else(|| unreachable!("the asset has no available path"));
            for derivation in derivations {
                results.push((derivation, donder_model::Derived::Failed(reason.into())));
            }
            continue;
        };
        let read = donder_project_io::assets::derive(path.as_std_path(), &derivations);
        for (derivation, derived) in derivations.into_iter().zip(read) {
            if let donder_model::Derived::Failed(reason) = &derived {
                return Err(format!("Could not read {path}: {reason}"));
            }
            results.push((derivation, derived));
        }
    }
    if !results.is_empty() {
        session
            .with_derived(results)
            .map_err(|error| error.to_string())?;
    }
    Ok(session)
}

/// One diagnostic per line.
fn diagnostics_text(diagnostics: &[donder_project_io::IoDiagnostic]) -> String {
    let lines = diagnostics.iter().map(ToString::to_string);
    lines.collect::<Vec<_>>().join(
        "
",
    )
}

pub fn run(cli: Cli) -> Result<(), String> {
    if let Command::Source { tool, arguments } = cli.command {
        return sources::run(&cli.path, cli.attach, tool, arguments);
    }
    if let Some(pid) = cli.attach {
        return live::run(pid, cli.command);
    }
    match cli.command {
        Command::Source { .. } => unreachable!(),
        Command::Sessions => live::sessions(),
        Command::Live(_) | Command::Gui { .. } => Err(
            "Use --attach <PID> before this command. Run donder sessions to find the editor."
                .into(),
        ),
        Command::Preview(options) => options.render(&cli.path),
        Command::Check => {
            let report = donder_project_io::check_project(
                &cli.path,
                &Default::default(),
                &mut Default::default(),
            );
            let Some(session) = report.session else {
                return Err(diagnostics_text(&report.diagnostics));
            };
            for warning in &report.diagnostics {
                eprintln!("warning: {warning}");
            }
            println!(
                "Project is valid ({} loaded documents)",
                session.source().documents().len()
            );
            Ok(())
        }
        Command::ExportFseq {
            exports,
            step_ms,
            compute,
        } => export_fseq(&cli.path, &exports, step_ms, compute.into()),
        Command::Render {
            sequence,
            at,
            from,
            to,
            step,
            target,
            compute,
        } => {
            let (session, ids) = load_sequences(&cli.path, std::iter::once(sequence.as_str()))?;
            let id = ids[0];
            let times = render::Times {
                at,
                range: from
                    .zip(to)
                    .zip(step)
                    .map(|((from, to), step)| (from, to, step)),
            };
            print!(
                "{}",
                render::render(&session, &id, times, &target, compute.into())?
            );
            Ok(())
        }
        Command::Test => test::run(&load(&cli.path)?),
        Command::Lsp => lsp(),
        Command::ImportVixenSequence {
            profile,
            sequence,
            name,
            preview,
        } => {
            let mut session = load(&cli.path)?;
            let report = donder_import::import_vixen_sequence(
                &mut session,
                &donder_import::VixenSequenceOptions {
                    profile,
                    sequence,
                    name,
                    preview,
                },
            )
            .map_err(|error| error.to_string())?;
            donder_project_io::save_project(&session).map_err(|error| error.to_string())?;
            print!("{report}");
            Ok(())
        }
        Command::Import {
            profile,
            sequences,
            sequence,
            pixel_spacing,
            preview,
        } => {
            let mut session = load(&cli.path)?;
            let report = donder_import::import_show(
                &mut session,
                &profile,
                &donder_import::ImportOptions {
                    pixel_spacing,
                    preview,
                },
                (!sequences).then_some(sequence.as_slice()),
            )
            .map_err(|error| error.to_string())?;
            donder_project_io::save_project(&session).map_err(|error| error.to_string())?;
            print!("{report}");
            Ok(())
        }
        Command::Builtins { output } => {
            let text = donder_frontend::builtin_reference();
            donder_project_io::atomic_write(&output, text.as_bytes())
                .map_err(|error| error.to_string())?;
            println!("Wrote {output}");
            Ok(())
        }
    }
}

/// The project's sequence named `name`, as it is declared or owned.
fn find_sequence(
    session: &donder_project_io::ProjectSession,
    name: &str,
) -> Result<donder_model::SequenceId, String> {
    let sequences = session
        .source()
        .documents()
        .values()
        .flat_map(|document| document.objects())
        .filter_map(|object| match object.id() {
            donder_model::ObjectId::Sequence(id) => Some((id, object.name().as_str())),
            _ => None,
        })
        .collect::<Vec<_>>();
    sequences
        .iter()
        .find(|(_, declared)| *declared == name)
        .map(|(id, _)| *id)
        .ok_or_else(|| {
            let names = sequences
                .iter()
                .map(|(_, declared)| *declared)
                .collect::<Vec<_>>();
            format!(
                "No sequence named `{name}`. Sequences: {}",
                names.join(", ")
            )
        })
}

/// A sequence to export and the file it goes to.
struct FseqExport<'a> {
    name: &'a str,
    id: donder_model::SequenceId,
    output: &'a camino::Utf8Path,
    step: donder_output::FseqStep,
}

/// The first channel, label and width of each output of an exported file.
type FseqChannels = Vec<(u32, String, u32)>;

/// Write each sequence's FSEQ file and print the channel range of each
/// output, so FPP's channel outputs can be configured to match. `exports`
/// holds a sequence's name then its file, pair after pair.
///
/// The project loads once however many sequences are exported. Every export
/// is checked before any is rendered, and they render side by side, as many
/// at a time as the machine has cores. An export that fails does not stop
/// the others; the command fails with every failure.
fn export_fseq(
    path: &camino::Utf8Path,
    exports: &[String],
    step_ms: Option<u8>,
    compute: ComputeBackend,
) -> Result<(), String> {
    let (pairs, unpaired) = exports.as_chunks::<2>();
    if !unpaired.is_empty() {
        return Err("Each sequence needs the file to write it to: SEQUENCE OUTPUT pairs.".into());
    }
    let given_step = step_ms
        .map(|millis| {
            donder_output::FseqStep::from_millis(millis).ok_or("--step-ms must be at least 1.")
        })
        .transpose()?;
    // Spin up the GPU compute context in parallel with loading and checking
    // the project so Vulkan/DX12 device initialization overlaps with parsing.
    let gpu_init =
        (compute == ComputeBackend::Gpu).then(|| std::thread::spawn(donder_gpu::GpuContext::new));
    let (session, ids) = load_sequences(path, pairs.iter().map(|[name, _]| name.as_str()))?;
    let project = session.project();
    let mut jobs: Vec<FseqExport<'_>> = Vec::new();
    let mut targets = Vec::new();
    for ([name, output], id) in pairs.iter().zip(ids) {
        let (name, output) = (name.as_str(), camino::Utf8Path::new(output));
        let sequence = project
            .get::<donder_model::Sequence>(id)
            .ok_or("Sequence is missing.")?;
        // One file spelled two ways, `show.fseq` and `./show.fseq`, is one file.
        let target = std::path::absolute(output)
            .map_err(|error| format!("Cannot write to `{output}`: {error}"))?;
        if targets.contains(&target) {
            return Err(format!("Two sequences would be written to `{output}`."));
        }
        targets.push(target);
        let step =
            given_step.unwrap_or_else(|| donder_output::FseqStep::nearest(sequence.frame_rate));
        // One warning for a step, however many sequences use it.
        if !step.is_smooth() && jobs.iter().all(|job| job.step != step) {
            eprintln!(
                "warning: {} ms per frame plays less smoothly than live output; use {} ms or less",
                step.millis(),
                donder_output::FseqStep::SMOOTH_MILLIS
            );
        }
        jobs.push(FseqExport {
            name,
            id,
            output,
            step,
        });
    }
    let placed = project
        .controllers()
        .filter(|controller| controller.fseq_channel().is_some())
        .map(|controller| controller.id())
        .collect::<Vec<_>>();
    if placed.is_empty() {
        return Err("No controller of the project has an FSEQ channel.".into());
    }

    let mut shown: Option<FseqChannels> = None;
    let mut failures = Vec::new();
    match compute {
        ComputeBackend::Cpu => {
            // Each worker takes the next export until none is left; the results come
            // back as they finish, so a long batch shows its progress.
            let workers = std::thread::available_parallelism()
                .map_or(1, core::num::NonZero::get)
                .min(jobs.len());
            let next = core::sync::atomic::AtomicUsize::new(0);
            let (finished, results) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                for _ in 0..workers {
                    let finished = finished.clone();
                    let (session, placed, jobs, next) = (&session, &placed, &jobs, &next);
                    scope.spawn(move || {
                        while let Some(job) =
                            jobs.get(next.fetch_add(1, core::sync::atomic::Ordering::Relaxed))
                        {
                            let result = write_fseq(session, placed, job);
                            if finished.send((job, result)).is_err() {
                                break;
                            }
                        }
                    });
                }
                drop(finished);
                for (job, result) in results {
                    report_fseq_result(job, result, &mut shown, &mut failures);
                }
            });
        }
        ComputeBackend::Gpu => {
            // Compile all requested sequences in parallel while the GPU device
            // finishes initializing in the background.
            let compiled_jobs: Vec<Result<PreparedGpuFseq, String>> = if jobs.len() <= 1 {
                jobs.iter()
                    .map(|job| prepare_fseq_gpu(&session, &placed, job))
                    .collect()
            } else {
                let workers = std::thread::available_parallelism()
                    .map_or(1, core::num::NonZero::get)
                    .min(jobs.len());
                let next = core::sync::atomic::AtomicUsize::new(0);
                let mut results: Vec<Option<Result<PreparedGpuFseq, String>>> =
                    (0..jobs.len()).map(|_| None).collect();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::scope(|scope| {
                    for _ in 0..workers {
                        let tx = tx.clone();
                        let (session, placed, jobs, next) = (&session, &placed, &jobs, &next);
                        scope.spawn(move || {
                            loop {
                                let idx = next.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                                let Some(job) = jobs.get(idx) else {
                                    break;
                                };
                                let res = prepare_fseq_gpu(session, placed, job);
                                if tx.send((idx, res)).is_err() {
                                    break;
                                }
                            }
                        });
                    }
                    drop(tx);
                    for (idx, res) in rx {
                        results[idx] = Some(res);
                    }
                });
                results
                    .into_iter()
                    .map(|r| r.unwrap_or_else(|| Err("GPU compilation worker stopped.".into())))
                    .collect()
            };

            let mut gpu = match gpu_init {
                Some(handle) => handle
                    .join()
                    .map_err(|_| "GPU initialization thread panicked.".to_string())?
                    .map_err(|e| e.to_string())?,
                None => donder_gpu::GpuContext::new().map_err(|e| e.to_string())?,
            };

            // Pipeline GPU rendering with background zstd completion and atomic
            // streaming disk writes so the GPU starts the next sequence without
            // waiting for the previous sequence's zstd tail or `sync_all()`.
            std::thread::scope(|scope| {
                let mut in_flight_write: Option<(
                    &FseqExport<'_>,
                    std::thread::ScopedJoinHandle<'_, Result<FseqChannels, String>>,
                )> = None;

                for (job, compiled) in jobs.iter().zip(compiled_jobs) {
                    let rendered = match compiled {
                        Ok(prepared) => render_fseq_gpu(&session, job, prepared, &mut gpu),
                        Err(err) => Err(err),
                    };

                    if let Some((prev_job, handle)) = in_flight_write.take() {
                        let result = handle
                            .join()
                            .unwrap_or_else(|_| Err("FSEQ writer thread panicked.".into()));
                        report_fseq_result(prev_job, result, &mut shown, &mut failures);
                    }

                    match rendered {
                        Ok((tail, mut labels)) => {
                            let output = job.output;
                            let handle = scope.spawn(move || {
                                let encoded = tail.finish(|_, _| {}).map_err(|error| {
                                    error.describe(|index| &labels[index].1).to_string()
                                })?;
                                donder_project_io::atomic_write_with(output, |file| {
                                    encoded.write_to(file)
                                })
                                .map_err(|error| error.to_string())?;
                                labels.sort_by_key(|(first, _, _)| *first);
                                Ok(labels)
                            });
                            in_flight_write = Some((job, handle));
                        }
                        Err(err) => report_fseq_result(job, Err(err), &mut shown, &mut failures),
                    }
                }

                if let Some((prev_job, handle)) = in_flight_write.take() {
                    let result = handle
                        .join()
                        .unwrap_or_else(|_| Err("FSEQ writer thread panicked.".into()));
                    report_fseq_result(prev_job, result, &mut shown, &mut failures);
                }
            });
        }
    }
    match failures.as_slice() {
        [] => Ok(()),
        [(_, error)] if jobs.len() == 1 => Err(error.clone()),
        // `main` prints an error after `donder: `; each failure gets that start.
        failures => Err(failures
            .iter()
            .map(|(name, error)| format!("`{name}` was not exported: {error}"))
            .collect::<Vec<_>>()
            .join("\ndonder: ")),
    }
}

/// Render one sequence into its FSEQ file; returns the channels of its
/// outputs, in channel order.
fn write_fseq(
    session: &donder_project_io::ProjectSession,
    placed: &[donder_model::ControllerId],
    export: &FseqExport<'_>,
) -> Result<FseqChannels, String> {
    let project = session.project();
    let controllers = project.controllers().collect::<Vec<_>>();
    let sequence = project
        .get::<donder_model::Sequence>(export.id)
        .ok_or("Sequence is missing.")?;
    let prepared = donder_compiler::Compiler::default()
        .compile(
            project
                .show(
                    donder_model::ShowId::Sequence(export.id),
                    donder_model::Retain::Controllers(placed),
                )
                .map_err(|e| e.to_string())?
                .program(),
        )
        .map_err(|e| e.to_string())?;
    let fseq_channel = donder_output::setup_fseq_channel(project);
    let mut labels = Vec::new();
    for prepared_output in prepared.outputs() {
        let Some(controller) = controllers.get(prepared_output.controller_index as usize) else {
            unreachable!("the show was prepared on the project's controllers");
        };
        let output = controller.output_label(controller.runtime_output(prepared_output.port));
        let first = fseq_channel(prepared_output)
            .ok_or("A controller has no FSEQ channel.")?
            .get();
        let address = session.address_of(controller.id());
        labels.push((
            first,
            format!("{}#{} / {}", address.document(), address.object(), output),
            prepared_output.width,
        ));
    }
    let media = session
        .audio_asset(&sequence.audio)
        .filter(|asset| asset.is_available())
        .and_then(|asset| asset.relative_path.file_name());
    let encoded =
        donder_output::encode_fseq_blocks(prepared, fseq_channel, export.step, media, |_, _| {})
            .map_err(|error| error.describe(|index| &labels[index].1).to_string())?;
    donder_project_io::atomic_write_with(export.output, |file| encoded.write_to(file))
        .map_err(|error| error.to_string())?;
    labels.sort_by_key(|(first, _, _)| *first);
    Ok(labels)
}

fn report_fseq_result<'a>(
    job: &FseqExport<'a>,
    result: Result<FseqChannels, String>,
    shown: &mut Option<FseqChannels>,
    failures: &mut Vec<(&'a str, String)>,
) {
    match result {
        Ok(channels) if shown.as_ref() == Some(&channels) => println!(
            "Wrote {} at {} ms per frame (same channels)",
            job.output,
            job.step.millis()
        ),
        Ok(channels) => {
            println!(
                "Wrote {} at {} ms per frame:",
                job.output,
                job.step.millis()
            );
            for (first, label, width) in &channels {
                println!("  channels {first}-{}: {label}", first + width - 1);
            }
            shown.get_or_insert(channels);
        }
        Err(error) => failures.push((job.name, error)),
    }
}

struct PreparedGpuFseq {
    gpu_show: donder_compiler::PreparedGpuShow,
    labels: FseqChannels,
    media: Option<String>,
}

fn prepare_fseq_gpu(
    session: &donder_project_io::ProjectSession,
    placed: &[donder_model::ControllerId],
    export: &FseqExport<'_>,
) -> Result<PreparedGpuFseq, String> {
    let project = session.project();
    let controllers = project.controllers().collect::<Vec<_>>();
    let sequence = project
        .get::<donder_model::Sequence>(export.id)
        .ok_or("Sequence is missing.")?;
    let gpu_show = donder_compiler::Compiler::default()
        .compile_gpu(
            project
                .show(
                    donder_model::ShowId::Sequence(export.id),
                    donder_model::Retain::Controllers(placed),
                )
                .map_err(|e| e.to_string())?
                .program(),
        )
        .map_err(|e| e.to_string())?;
    let fseq_channel = donder_output::setup_fseq_channel(project);
    let mut labels = Vec::new();
    for prepared_output in gpu_show.data.outputs() {
        let Some(controller) = controllers.get(prepared_output.controller_index as usize) else {
            unreachable!("the show was prepared on the project's controllers");
        };
        let output = controller.output_label(controller.runtime_output(prepared_output.port));
        let first = fseq_channel(prepared_output)
            .ok_or("A controller has no FSEQ channel.")?
            .get();
        let address = session.address_of(controller.id());
        labels.push((
            first,
            format!("{}#{} / {}", address.document(), address.object(), output),
            prepared_output.width,
        ));
    }
    let media = session
        .audio_asset(&sequence.audio)
        .filter(|asset| asset.is_available())
        .and_then(|asset| asset.relative_path.file_name())
        .map(str::to_owned);
    Ok(PreparedGpuFseq {
        gpu_show,
        labels,
        media,
    })
}

fn render_fseq_gpu(
    session: &donder_project_io::ProjectSession,
    export: &FseqExport<'_>,
    prepared: PreparedGpuFseq,
    gpu: &mut donder_gpu::GpuContext,
) -> Result<(donder_output::FseqPackedTail, FseqChannels), String> {
    let PreparedGpuFseq {
        gpu_show,
        labels,
        media,
    } = prepared;
    let fseq_channel = donder_output::setup_fseq_channel(session.project());
    let batch_frames = donder_gpu::recommended_batch_frames(&gpu_show.data);
    let playback =
        donder_gpu::GpuPlayback::new(gpu, &gpu_show, batch_frames).map_err(|e| e.to_string())?;
    let gpu_ref: &donder_gpu::GpuContext = gpu;
    let tail = donder_output::encode_fseq_packed_detached(
        gpu_show.data,
        fseq_channel,
        export.step,
        media.as_deref(),
        batch_frames,
        |offsets, channels| {
            let plan = playback.data().gpu_output_plan(offsets, channels);
            let packer = playback.create_output_packer(gpu_ref, &plan);
            Ok((playback, packer))
        },
        |(playback, packer), slot, times| {
            playback
                .submit_batch_packed(gpu_ref, packer, slot, times)
                .map_err(|e| e.to_string())
        },
        |(playback, packer), pending, out| {
            playback
                .collect_batch_packed(gpu_ref, packer, pending, out)
                .map_err(|e| e.to_string())
        },
        |_, _| {},
    )
    .map_err(|error| error.describe(|index| &labels[index].1).to_string())?;
    Ok((tail, labels))
}

/// Serve one client over stdio, rechecking when messages pause.
fn lsp() -> Result<(), String> {
    let (connection, threads) = lsp_server::Connection::stdio();
    let mut server = donder_language_server::Server::new();
    let send = |messages: Vec<serde_json::Value>| -> Result<(), String> {
        for message in messages {
            let message = serde_json::from_value::<lsp_server::Message>(message)
                .map_err(|error| error.to_string())?;
            connection
                .sender
                .send(message)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    };
    let pause = std::time::Duration::from_millis(donder_language_server::IDLE_DELAY_MS);
    while !server.exited() {
        match connection.receiver.recv_timeout(pause) {
            Ok(message) => {
                let message = serde_json::to_value(message).map_err(|error| error.to_string())?;
                send(server.handle(message))?;
            }
            Err(error) if error.is_timeout() => send(server.idle())?,
            Err(_) => break,
        }
    }
    drop(connection);
    threads.join().map_err(|error| error.to_string())?;
    if server.exited() && !server.shutdown_received() {
        return Err("Language server exited before receiving shutdown.".into());
    }
    Ok(())
}
