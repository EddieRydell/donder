use camino::Utf8Path;
pub(crate) use donder_project_io::templates::{ProjectBoilerplateFile, new_project_files};
use fs_err as fs;
pub(crate) fn write_new_project_files(
    root: &Utf8Path,
    files: &[ProjectBoilerplateFile],
) -> Result<(), String> {
    fs::create_dir(root).map_err(|error| error.to_string())?;
    let result = (|| {
        for file in files {
            let path = root.join(file.path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            fs::write(path, &file.text).map_err(|error| error.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(root);
    }
    result
}

#[cfg(test)]
pub(crate) fn new_test_project_files(
    project_name: &str,
) -> Result<Vec<ProjectBoilerplateFile>, String> {
    let css = include_str!("../../frontend/src/styles/tokens.css");
    let color = css
        .split_once("--donder-default-sequence-color:")
        .expect("Project color CSS token")
        .1
        .split_once(';')
        .expect("CSS token terminator")
        .0
        .trim();
    new_project_files(project_name, color)
}

#[cfg(test)]
mod tests {
    use camino::Utf8PathBuf;

    use super::*;

    #[test]
    fn initial_sequence_can_reference_every_bundled_operator() {
        let temporary = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(temporary.path().join("project")).unwrap();
        let files = new_test_project_files("Template Test").unwrap();
        write_new_project_files(&root, &files).unwrap();
        let template = &files
            .iter()
            .find(|file| file.path == "sequences/sequence.data.donder")
            .unwrap()
            .text;
        let operators = [
            ("Max", &["a", "b"][..]),
            ("Add", &["a", "b"][..]),
            ("Multiply", &["a", "b"][..]),
            ("IntensityModulate", &["source", "mask"][..]),
            ("Dim", &["input"][..]),
            ("Invert", &["input"][..]),
            ("Colorize", &["input"][..]),
            ("Blur", &["input"][..]),
            ("HueShift", &["source"][..]),
        ];
        // Chain every operator between the layer node and the root node.
        let mut nodes = vec![
            "LayerNode { layer: default, position: (80.0, 80.0) }".to_string(),
            "RootNode { position: (420.0, 80.0) }".to_string(),
        ];
        let mut edges = Vec::new();
        let mut previous = "layers.default".to_string();
        for (index, (name, inputs)) in operators.iter().enumerate() {
            let node = format!("node_{index}");
            nodes.push(format!(
                "OperatorNode {{ name: {node}, operator: operators.{name}, params: {{}}, position: (240.0, 80.0) }}"
            ));
            for input in *inputs {
                edges.push(format!("Edge {{ from: {previous}, to: {node}.{input} }}"));
            }
            previous = node;
        }
        edges.push(format!("Edge {{ from: {previous}, to: root }}"));
        let start = template.find("graph: Graph {").unwrap();
        let end = template.rfind('}').unwrap();
        let text = format!(
            "import operators from <operators/standard.donder>;

{}graph: Graph {{ nodes: [{}], edges: [{}] }},
{}",
            &template[..start],
            nodes.join(", "),
            edges.join(", "),
            &template[end..]
        );
        fs::write(root.join("sequences/sequence.data.donder"), text).unwrap();
        let session =
            donder_project_io::check_project(&root, &Default::default(), &mut Default::default())
                .into_session()
                .unwrap();
        for (name, _) in operators {
            let definition = session
                .project()
                .reusable::<donder_model::ScriptDefinition>()
                .values()
                .find(|definition| definition.name() == name)
                .unwrap();
            if name == "HueShift" {
                let shift = &definition.params()[0];
                assert_eq!(shift.name.as_str(), "shift");
                assert_eq!(shift.ty, donder_language::values::Type::Float);
                assert_eq!(
                    shift.default,
                    Some(donder_language::values::Value::Float(0.0))
                );
            }
        }
    }
}
