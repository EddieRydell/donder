//! Disk commands and explicitly targeted desktop sessions.
#![forbid(unsafe_code)]

mod render;
use clap::{Parser, Subcommand};
use donder_editor::{
    Command, Context, Preview, attach,
    dto::{GuiEdit, SequenceParamValue},
};
use donder_project_io::{Diagnostics, ProjectSession, load};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(
    version,
    about = "Check, render and export local Donder projects, and generate language references"
)]
struct Cli {
    #[arg(short, long, default_value = ".", conflicts_with = "attach")]
    path: PathBuf,
    /// Use the open editor identified by "sessions". Disk commands never attach.
    #[arg(long)]
    attach: Option<u32>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// List local editors and their process IDs
    Sessions,
    /// Inspect the current timeline, selection and playhead. Includes a revision for edits
    Context {
        #[arg(long,value_parser=time)]
        from: Option<f64>,
        #[arg(long,value_parser=time)]
        to: Option<f64>,
        /// Include the graph, edges and available operators
        #[arg(long)]
        graph: bool,
        /// Include effect definitions and parameters
        #[arg(long)]
        effects: bool,
    },
    /// Replace the selection with these clip IDs. No IDs clears it
    Select {
        #[arg(long)]
        revision: String,
        ids: Vec<usize>,
    },
    /// Shift the selection by this many seconds
    Move {
        #[arg(long)]
        revision: String,
        #[arg(allow_negative_numbers = true)]
        seconds: f64,
    },
    /// Set a parameter on all selected clips. Use a float, #rrggbb, true/false or a JSON SequenceParamValue
    Set {
        #[arg(long)]
        revision: String,
        name: String,
        #[arg(allow_negative_numbers = true)]
        value: String,
    },
    /// Apply one GuiEdit or an array as a single undo step. Read JSON from stdin or the given file
    Edit {
        #[arg(long)]
        revision: String,
        file: Option<PathBuf>,
    },
    /// Render a Preview frame (.png) or a video with its song (.mp4)
    Preview {
        /// Sequence name (omit for the active sequence when attached)
        sequence: Option<String>,
        #[arg(short, long)]
        output: PathBuf,
        /// Absolute time of a PNG frame
        #[arg(long,value_parser=time)]
        at: Option<f64>,
        /// Start of a video segment, in seconds
        #[arg(long,value_parser=time)]
        from: Option<f64>,
        /// Exclusive end of a video segment
        #[arg(long,value_parser=time)]
        to: Option<f64>,
        /// Video frame rate, 1 to 120 (default 30)
        #[arg(long, value_parser=clap::value_parser!(u32).range(1..=120))]
        fps: Option<u32>,
    },
    /// Validate the project's local imports, definitions, targets, and assets
    Check,
    /// Render a sequence for every controller with an FSEQ channel into an FSEQ v2 file for FPP.
    ///
    /// Give more sequences, each with its file, to export them from one load of the project.
    ExportFseq {
        /// A sequence name, then the file to write it to. Repeat the pair for more sequences
        #[arg(required=true,num_args=2..,value_names=["SEQUENCE","OUTPUT"])]
        pairs: Vec<String>,
        /// Milliseconds between frames, defaulting to the nearest step to the sequence frame rate
        #[arg(long,value_parser=clap::value_parser!(u8).range(1..))]
        step_ms: Option<u8>,
    },
    /// Print each fixture's colors at the given times, with repeated colors written once as #rrggbb x count
    Render {
        /// The sequence's declared name
        sequence: String,
        /// A time to sample in seconds, like 12.5s or 12.5. Repeat for several
        #[arg(long,value_parser=time)]
        at: Vec<f64>,
        /// Sample every --step from --from through --to
        #[arg(long,value_parser=time)]
        from: Option<f64>,
        #[arg(long,value_parser=time)]
        to: Option<f64>,
        #[arg(long,value_parser=time)]
        step: Option<f64>,
        /// Only this fixture or group of the active layout. Repeat for several
        #[arg(long)]
        target: Vec<String>,
    },
    /// Put an xLights show's or Vixen profile's layout, controllers and routes in this new project
    Import {
        profile: PathBuf,
        /// Meters between neighbouring pixels. Defaults to the xLights ruler or 7.5 cm
        #[arg(long)]
        pixel_spacing: Option<f32>,
        /// Vixen preview to place shapes from when more than one is enabled
        #[arg(long)]
        preview: Option<String>,
    },
    /// Add a Vixen .tim sequence as standard library clips on the imported fixtures and groups
    ImportVixenSequence {
        /// Vixen profile folder used for setup
        profile: PathBuf,
        /// The .tim file
        sequence: PathBuf,
        /// New sequence name
        #[arg(long)]
        name: String,
        /// Vixen preview used for setup
        #[arg(long)]
        preview: Option<String>,
    },
    /// Write the generated effect-language builtin reference
    Builtins { output: PathBuf },
    /// Stream test patterns to the project's E1.31 and Art-Net controllers, reading one per line from standard input
    #[command(
        after_help = "Each line: PATTERN TARGET... | stop | quit\n  PATTERN: count, order, chase, rise, red, green, blue, white, or #rrggbb\n  TARGET: a fixture, group, controller, CONTROLLER@PORT or CONTROLLER:FIRST:COUNT\n          Channels start at 1. Prefix a target with - to reverse its pixel order."
    )]
    Test,
    /// Run the language server over standard input and output
    Lsp,
}

fn time(value: &str) -> std::result::Result<f64, String> {
    value
        .strip_suffix('s')
        .unwrap_or(value)
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s >= 0.)
        .ok_or_else(|| format!("Expected nonnegative seconds, got {value}"))
}
fn parameter(text: String) -> Result<SequenceParamValue> {
    Ok(match text.as_str() {
        "true" | "false" => SequenceParamValue::Bool {
            value: text == "true",
        },
        s if s.starts_with('#') => SequenceParamValue::Color { value: text },
        s if s.trim_start().starts_with('{') => serde_json::from_str(s)?,
        s => SequenceParamValue::Float {
            value: s.parse::<f32>()?,
        },
    })
}
fn edits(file: Option<PathBuf>) -> Result<Vec<GuiEdit>> {
    let data = if let Some(file) = file {
        fs_err::read(file)?
    } else {
        let mut input = vec![];
        io::stdin().lock().read_to_end(&mut input)?;
        input
    };
    let json: serde_json::Value = serde_json::from_slice(&data)?;
    if json.is_array() {
        Ok(serde_json::from_value(json)?)
    } else {
        Ok(vec![serde_json::from_value(json)?])
    }
}

fn diagnostics(issues: Diagnostics) -> String {
    issues
        .iter()
        .map(|d| {
            format!(
                "{}:{}:{} [{:?}] {}",
                d.path,
                d.start.line + 1,
                d.start.character + 1,
                d.code,
                d.message
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}
fn warnings(data: &ProjectSession) {
    for issue in &data.warnings {
        eprintln!("warning: {}", diagnostics(vec![issue.clone()]));
    }
}

fn lsp() -> Result<()> {
    use lsp_server::Message;
    let mut server = donder_language_server::Server::new();
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(message) = Message::read(&mut input)? {
        for response in server.handle(serde_json::to_value(message)?) {
            serde_json::from_value::<Message>(response)?.write(&mut output)?;
        }
        output.flush()?;
        if server.exited() {
            break;
        }
    }
    Ok(())
}

fn run(cli: Cli) -> Result<()> {
    use Action as A;
    let disk = || -> Result<()> {
        if cli.attach.is_some() {
            return Err("This command operates on disk. Omit --attach.".into());
        }
        Ok(())
    };
    let open = || -> Result<ProjectSession> {
        disk()?;
        Ok(load(&cli.path).map_err(diagnostics)?)
    };
    let attached = |command| -> Result<()> {
        let pid = cli.attach.ok_or(
            "Use --attach <PID> before this command. Run donder sessions to find the editor.",
        )?;
        let result = attach::request(pid, command)?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(())
    };
    match cli.command {
        A::Sessions => {
            disk()?;
            println!("{}", serde_json::to_string_pretty(&attach::sessions()?)?);
        }
        A::Context {
            from,
            to,
            graph,
            effects,
        } => attached(Command::Context(Context {
            from,
            to,
            graph,
            effects,
        }))?,
        A::Select { revision, ids } => attached(Command::Select { revision, ids })?,
        A::Move { revision, seconds } => attached(Command::Move { revision, seconds })?,
        A::Set {
            revision,
            name,
            value,
        } => attached(Command::Set {
            revision,
            name,
            value: parameter(value)?,
        })?,
        A::Edit { revision, file } => attached(Command::Edit {
            revision,
            edits: edits(file)?,
        })?,
        A::Preview {
            sequence,
            output,
            at,
            from,
            to,
            fps,
        } => {
            let request = Preview {
                output,
                at,
                from,
                to,
                fps,
            };
            if cli.attach.is_some() {
                if sequence.is_some() {
                    return Err("An attached preview uses the active sequence.".into());
                }
                let output = std::path::absolute(&request.output)?;
                attached(Command::Preview(Preview { output, ..request }))?;
            } else {
                let mut data = open()?;
                let id = render::sequence(&data, &sequence.ok_or("Give a sequence to preview.")?)?;
                render::preview(&mut data, id, request)?;
            }
        }
        A::Check => {
            let mut data = open()?;
            data.check_all().map_err(diagnostics)?;
            warnings(&data);
            println!(
                "Project is valid ({} loaded documents)",
                data.documents().count()
            );
        }
        A::ExportFseq { pairs, step_ms } => render::export(open()?, &pairs, step_ms)?,
        A::Render {
            sequence,
            at,
            from,
            to,
            step,
            target,
        } => render::print(open()?, &sequence, at, [from, to, step], &target)?,
        A::Import {
            profile,
            pixel_spacing,
            preview,
        } => {
            let mut session = open()?;
            let report = donder_import::profile(
                &mut session,
                &profile,
                &donder_import::Options {
                    pixel_spacing,
                    preview,
                },
            )?;
            session.save()?;
            print!("{report}");
        }
        A::ImportVixenSequence {
            profile,
            sequence,
            name,
            preview,
        } => {
            let mut session = open()?;
            let report = donder_import::vixen_sequence(
                &mut session,
                &profile,
                &sequence,
                &name,
                &donder_import::Options {
                    pixel_spacing: None,
                    preview,
                },
            )?;
            session.save()?;
            print!("{report}");
        }
        A::Builtins { output } => {
            disk()?;
            fs_err::write(output, donder_frontend::builtins::reference())?;
        }
        A::Test => {
            let session = open()?;
            let built = session.project.test_program().map_err(|e| e.message)?;
            let mut player = render::player(&built)?;
            donder_output::run_tests(
                &session.project,
                &built.outputs,
                &mut player,
                io::stdin().lock(),
                |m| eprintln!("{m}"),
            )?;
        }
        A::Lsp => {
            disk()?;
            lsp()?;
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("donder: {error}");
            ExitCode::FAILURE
        }
    }
}
