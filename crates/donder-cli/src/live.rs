//! The only CLI path that connects to a running editor.
use super::Command;
use donder_editor::dto::{
    AuthoringAction as Action, DesktopEndpoint, GuiEdit, PlaybackRange, SequenceParamValue,
};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::time::Duration;

#[derive(Debug, clap::Subcommand)]
pub(super) enum Live {
    /// Inspect the current timeline, selection and playhead. Includes a revision for edits.
    Context {
        #[arg(long,value_parser=donder_frontend::data::parse_duration, requires="to")]
        from: Option<Duration>,
        #[arg(long,value_parser=donder_frontend::data::parse_duration, requires="from")]
        to: Option<Duration>,
        /// Include the graph, edges and available operators.
        #[arg(long)]
        graph: bool,
        /// Include effect definitions and parameters.
        #[arg(long)]
        effects: bool,
    },
    /// Replace the selection with these clip IDs. No IDs clears it.
    Select {
        #[arg(long)]
        revision: String,
        ids: Vec<u32>,
    },
    /// Shift the selection by this many seconds.
    Move {
        #[arg(long)]
        revision: String,
        #[arg(allow_negative_numbers = true)]
        seconds: f64,
    },
    /// Set one parameter of all selected clips. Values are floats, #rrggbb, true/false or a JSON SequenceParamValue.
    Set {
        #[arg(long)]
        revision: String,
        name: String,
        #[arg(allow_negative_numbers = true)]
        value: String,
    },
    /// Apply one GuiEdit or an array as a single undo step. Read JSON from stdin or the given file.
    Edit {
        #[arg(long)]
        revision: String,
        file: Option<camino::Utf8PathBuf>,
    },
}

fn action(command: Live) -> Result<Action, String> {
    Ok(match command {
        Live::Context {
            from,
            to,
            effects,
            graph,
        } => {
            if from.is_some() && from >= to {
                return Err("The end must follow the start.".into());
            }
            Action::Context {
                range: from.zip(to).map(|(start, end)| PlaybackRange {
                    start_seconds: start.as_secs_f64(),
                    end_seconds: end.as_secs_f64(),
                }),
                effects,
                graph,
            }
        }
        Live::Select { revision, ids } => Action::Select { revision, ids },
        Live::Move { revision, seconds } => {
            if !seconds.is_finite() {
                return Err("Use a finite time offset.".into());
            }
            Action::Move { revision, seconds }
        }
        Live::Set {
            revision,
            name,
            value,
        } => {
            let value = if value.starts_with('#') {
                SequenceParamValue::Color { value }
            } else if let Ok(value) = value.parse::<bool>() {
                SequenceParamValue::Bool { value }
            } else if let Ok(value) = value.parse::<f32>() {
                SequenceParamValue::Float { value }
            } else {
                serde_json::from_str(&value).map_err(|e| format!("Invalid parameter: {e}"))?
            };
            Action::Set {
                revision,
                name,
                value,
            }
        }
        Live::Edit { revision, file } => {
            let json = match file {
                Some(path) => fs_err::read_to_string(path),
                None => io::read_to_string(io::stdin().lock()),
            }
            .map_err(|e| e.to_string())?;
            let edits = if json.trim_start().starts_with('[') {
                serde_json::from_str::<Vec<GuiEdit>>(&json)
            } else {
                serde_json::from_str::<GuiEdit>(&json).map(|edit| vec![edit])
            }
            .map_err(|e| format!("Invalid GUI edit: {e}"))?;
            Action::Edit { revision, edits }
        }
    })
}

fn connect(pid: u32, request: &str, timeout: Duration) -> io::Result<BufReader<TcpStream>> {
    let file = fs_err::File::open(DesktopEndpoint::directory()?.join(pid.to_string()))?;
    let endpoint: DesktopEndpoint = serde_json::from_reader(file)?;
    let mut stream = TcpStream::connect_timeout(
        &(Ipv4Addr::LOCALHOST, endpoint.port).into(),
        Duration::from_secs(1),
    )?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{}{request}", endpoint.token)?;
    Ok(BufReader::new(stream))
}

pub(super) fn sessions() -> Result<(), String> {
    let dir = DesktopEndpoint::directory().map_err(|e| e.to_string())?;
    let mut sessions = Vec::new();
    if dir.try_exists().map_err(|e| e.to_string())? {
        for file in fs_err::read_dir(dir).map_err(|e| e.to_string())? {
            let file = file.map_err(|e| e.to_string())?;
            let Ok(pid) = file.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if let Ok(mut reader) = connect(pid, "session", Duration::from_secs(2)) {
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok()
                    && let Ok(mut session) = serde_json::from_str::<serde_json::Value>(&line)
                    && session.is_object()
                {
                    session["pid"] = pid.into();
                    sessions.push(session);
                }
            }
        }
    }
    println!("{}", serde_json::Value::Array(sessions));
    Ok(())
}

pub(super) fn run(pid: u32, command: Command) -> Result<(), String> {
    let (action, output) = match command {
        Command::Gui {
            name,
            arguments,
            describe,
        } => {
            let arguments = if describe || name.is_none() {
                None
            } else {
                let input = match arguments.as_deref() {
                    Some("-") => {
                        io::read_to_string(io::stdin().lock()).map_err(|e| e.to_string())?
                    }
                    Some(text) => text.to_owned(),
                    None => "{}".to_owned(),
                };
                let object: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_str(&input).map_err(|e| e.to_string())?;
                Some(serde_json::Value::Object(object).to_string())
            };
            (Action::Binding { name, arguments }, None)
        }
        Command::Live(live) => (action(live)?, None),
        Command::Preview(options) => {
            if options.sequence.is_some() {
                return Err("Attached preview uses the active sequence. Omit the name.".into());
            }
            (
                Action::Preview {
                    export: options.attached_export()?,
                },
                Some(options.output),
            )
        }
        _ => {
            return Err(
                "Use --attach with gui, source, context, select, move, set, edit or preview."
                    .into(),
            );
        }
    };
    let request = serde_json::to_string(&action).map_err(|e| e.to_string())?;
    send(pid, &request, output)
}

pub(super) fn send(
    pid: u32,
    request: &str,
    output: Option<camino::Utf8PathBuf>,
) -> Result<(), String> {
    let mut stream = connect(
        pid,
        request,
        Duration::from_secs(if output.is_some() { 7200 } else { 70 }),
    )
    .map_err(|e| format!("Cannot attach to {pid}: {e}"))?;
    let mut line = String::new();
    stream.read_line(&mut line).map_err(|e| e.to_string())?;
    let response: serde_json::Value =
        serde_json::from_str(&line).map_err(|e| format!("Incomplete editor reply: {e}"))?;
    if let Some(message) = response["error"].as_str() {
        return Err(message.into());
    }
    if let Some(output) = output {
        let bytes = response["bytes"]
            .as_u64()
            .ok_or("Missing preview length.")?;
        donder_preview::save_preview(&output, |file| {
            let length = io::copy(&mut stream.take(bytes), file).map_err(|e| e.to_string())?;
            if length != bytes {
                return Err("Incomplete preview.".into());
            }
            Ok(())
        })
    } else {
        print!("{line}");
        Ok(())
    }
}
