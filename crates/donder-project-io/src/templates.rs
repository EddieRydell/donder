//! Shared starting documents for every editor host.
use crate::{PROJECT_FORMAT_VERSION, PROJECT_ROOT_FILE};
pub struct ProjectBoilerplateFile {
    pub path: &'static str,
    pub text: String,
}

pub fn new_project_files(
    project_name: &str,
    initial_color: &str,
) -> Result<Vec<ProjectBoilerplateFile>, String> {
    let initial_color = donder_language::values::Color::from_hex(initial_color)
        .ok_or("Invalid initial project color.")?
        .to_hex();
    let project = project_name_from_text(project_name);
    let root = format!(
        r#"import effects from <effects/standard.donder>, <effects/space.donder>;
import xlights from <effects/xlights.donder>;
import operators from <operators/standard.donder>, <operators/space.donder>;
import layouts from <layouts/layout.data.donder>;
import sequences from <sequences/sequence.data.donder>;

Project {project} {{
  format: {format},
  description: none,
  layout: layouts.layout,
  routes: [],
}}
"#,
        format = PROJECT_FORMAT_VERSION,
    );
    let layout = "Layout layout { description: none, root: [], items: [] }\n".to_string();
    let sequence = format!(
        r#"Sequence sequence {{
  description: none,
  duration: 60s,
  frame_rate: 60,
  audio: none,
  marks: [MarkCollection {{ name: marks, description: none, color: {initial_color}, times: [] }}],
  layers: [Layer {{ name: default, description: none, color: {initial_color}, enabled: true }}],
  clips: [],
  graph: Graph {{
    nodes: [LayerNode {{ layer: default, position: (80.0, 80.0) }}, RootNode {{ position: (420.0, 80.0) }}],
    edges: [Edge {{ from: layers.default, to: root }}],
  }},
}}
"#
    );
    let canonical = |text: &str| {
        let (document, diagnostics) = donder_frontend::data::parse(text);
        match diagnostics.first() {
            Some(diagnostic) => Err(format!("Invalid project template: {}", diagnostic.message)),
            None => Ok(donder_frontend::data::print(&document)),
        }
    };
    Ok(vec![
        ProjectBoilerplateFile {
            path: "AGENTS.md",
            text: include_str!("../../../examples/starter/AGENTS.md").to_string(),
        },
        ProjectBoilerplateFile {
            path: "SEQUENCING.md",
            text: include_str!("../../../docs/sequencing.md").to_string(),
        },
        ProjectBoilerplateFile {
            path: PROJECT_ROOT_FILE,
            text: canonical(&root)?,
        },
        ProjectBoilerplateFile {
            path: "layouts/layout.data.donder",
            text: canonical(&layout)?,
        },
        ProjectBoilerplateFile {
            path: "sequences/sequence.data.donder",
            text: canonical(&sequence)?,
        },
        ProjectBoilerplateFile {
            path: "effects/standard.donder",
            text: include_str!("../../../examples/starter/effects/standard.donder").to_string(),
        },
        ProjectBoilerplateFile {
            path: "effects/xlights.donder",
            text: include_str!("../../../examples/rydell_house/effects/xlights.donder").to_string(),
        },
        ProjectBoilerplateFile {
            path: "effects/space.donder",
            text: include_str!("../../../examples/starter/effects/space.donder").to_string(),
        },
        ProjectBoilerplateFile {
            path: "operators/standard.donder",
            text: include_str!("../../../examples/starter/operators/standard.donder").to_string(),
        },
        ProjectBoilerplateFile {
            path: "operators/space.donder",
            text: include_str!("../../../examples/starter/operators/space.donder").to_string(),
        },
    ])
}

/// The project's declaration name: its display name in `snake_case`.
fn project_name_from_text(name: &str) -> String {
    let name = donder_language::name_from_text(name, "project");
    if name.starts_with('_') {
        format!("project_{}", name.trim_start_matches('_'))
    } else {
        name
    }
}
