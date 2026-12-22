use camino::Utf8Path;
use donder_editor::source_commands::{Command, Outcome, revision};
use donder_project_io::{
    SourceTextWrite, agent_sources, check_shared_project, check_source_path, write_source_texts,
};
use serde_json::json;

pub(super) fn run(
    root: &Utf8Path,
    pid: Option<u32>,
    tool: Option<String>,
    arguments: String,
) -> Result<(), String> {
    let Some(tool) = tool else {
        println!("{}", Command::tools());
        return Ok(());
    };
    let args = if arguments == "-" {
        std::io::read_to_string(std::io::stdin().lock()).map_err(|e| e.to_string())?
    } else {
        arguments
    };
    let command = Command::parse(&tool, &args)?;
    if let Some(pid) = pid {
        let request = json!({"tool":tool,"arguments":args});
        return super::live::send(pid, &format!("source {request}"), None);
    }
    let sources = agent_sources(root)?;
    let result = match command.run(&sources)? {
        Outcome::Result(value) => value,
        Outcome::Check => {
            let report = check_shared_project(root, &sources, &mut Default::default());
            json!({"revision":revision(&sources),"valid":report.session.is_some(),"diagnostics":report.diagnostics})
        }
        Outcome::Validate(candidate) => {
            let mut writes = std::collections::BTreeMap::new();
            for (path, text) in &candidate {
                let previous = sources.get(path);
                if previous == Some(text) {
                    continue;
                }
                check_source_path(root, path)?;
                writes.insert(
                    path.clone(),
                    SourceTextWrite {
                        text: text.as_ref().clone(),
                        expected: previous.map(|t| t.as_bytes().to_vec()),
                    },
                );
            }
            let report = check_shared_project(root, &candidate, &mut Default::default());
            if report.session.is_none() {
                return Err(super::diagnostics_text(&report.diagnostics));
            }
            if agent_sources(root)? != sources {
                return Err("Project changed during validation.".into());
            }
            let changed = write_source_texts(root, &writes).map_err(|e| e.to_string())?;
            json!({"revision":revision(&candidate),"changed":changed,"diagnostics":report.diagnostics})
        }
    };
    println!("{result}");
    Ok(())
}
