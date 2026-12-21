//! Bundled, editable starter documents. Use the regular typed import and save
//! path to validate the template before creating anything on disk.
use crate::{ROOT, SaveError, encode, load_documents, session::write_file};
use donder_model::data::{Color, Declaration};
use std::{collections::BTreeMap, path::Path, sync::Arc};

const TEMPLATE: [(&str, &str); 5] = [
    (
        ROOT,
        "import effects from <effects/standard.donder>;
import operators from <operators/standard.donder>;
import layouts from <layouts/layout.data.donder>;
import sequences from <sequences/sequence.data.donder>;

Project project {
  format: 10,
  description: none,
  layout: layouts.layout,
  routes: [],
}
",
    ),
    (
        "layouts/layout.data.donder",
        "Layout layout { description: none, root: [], items: [] }",
    ),
    (
        "sequences/sequence.data.donder",
        "Sequence sequence {
  description: none,
  duration: 200s,
  frame_rate: 144,
  audio: none,
  marks: [],
  layers: [Layer { name: default, description: none, color: #50a0ff, enabled: true }],
  clips: [],
  graph: Graph {
    nodes: [
      LayerNode { layer: default, position: (80.0, 120.0) },
      RootNode { position: (720.0, 120.0) },
    ],
    edges: [Edge { from: layers.default, to: root }],
  },
}
",
    ),
    (
        "effects/standard.donder",
        include_str!("../../../examples/starter/effects/standard.donder"),
    ),
    (
        "operators/standard.donder",
        include_str!("../../../examples/starter/operators/standard.donder"),
    ),
];

const GUIDES: [(&str, &str); 2] = [
    (
        "AGENTS.md",
        include_str!("../../../examples/starter/AGENTS.md"),
    ),
    ("SEQUENCING.md", include_str!("../../../docs/sequencing.md")),
];

fn template(initial_color: Color) -> Result<BTreeMap<String, String>, SaveError> {
    let files = TEMPLATE
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text.to_owned()))
        .collect();
    let mut session = load_documents(&files).map_err(|issues| {
        SaveError::Invalid(format!("Invalid new project template: {issues:?}"))
    })?;
    for declaration in session.project.objects.values_mut() {
        if let Declaration::Sequence(s) = Arc::make_mut(declaration) {
            for layer in &mut s.layers {
                layer.color = initial_color;
            }
        }
    }
    encode(&session)
}

/// Create a new directory containing a complete project. Never merge the
/// template with existing work. Publish the root after all its imports.
pub fn create(root: impl AsRef<Path>, initial_color: Color) -> Result<(), SaveError> {
    let root = root.as_ref();
    let mut files = template(initial_color)?;
    let project = files
        .remove(ROOT)
        .ok_or_else(|| SaveError::Invalid("Missing project template".into()))?;
    let fail = |error| SaveError::Write(root.to_owned(), error);
    fs_err::create_dir(root).map_err(fail)?;
    let dir = fs_err::canonicalize(root).map_err(fail)?;
    for (path, text) in GUIDES {
        write_file(&dir, path, text.as_bytes(), false)?;
    }
    for (path, text) in files {
        write_file(&dir, &path, text.as_bytes(), false)?;
    }
    write_file(&dir, ROOT, project.as_bytes(), false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PROJECT_FORMAT_VERSION, load};
    use donder_model::data::Target;

    #[test]
    fn new_project_has_editable_libraries_guides_and_an_empty_show() {
        let temp = tempfile::tempdir_in(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .unwrap();
        let root = temp.path().join("My Show");
        let color = [32, 53, 7];
        create(&root, color).unwrap();
        for (path, content) in GUIDES {
            assert_eq!(fs_err::read_to_string(root.join(path)).unwrap(), content);
        }
        let s = load(&root).unwrap();
        assert!(s.warnings.is_empty());
        let project = s.project.settings().unwrap();
        assert_eq!(project.format, PROJECT_FORMAT_VERSION);
        assert!(project.routes.is_empty());
        assert!(s.project.layout().unwrap().items.is_empty());
        assert_eq!(s.project.objects.len(), 3);
        let seq = s.find(Target::Sequence, "sequence").unwrap();
        let Declaration::Sequence(sequence) = s.project.get(seq).unwrap() else {
            panic!()
        };
        assert!(sequence.clips.is_empty());
        assert_eq!(sequence.layers[0].color, color);
        let docs = encode(&s).unwrap();
        assert_eq!(docs.len(), TEMPLATE.len());
        for (path, original) in TEMPLATE {
            let saved = fs_err::read_to_string(root.join(path)).unwrap();
            assert_eq!(saved, docs[path]);
            if !path.ends_with(".data.donder") {
                assert_eq!(saved, original);
            }
        }
        assert!(create(&root, [0; 3]).is_err());
        assert_eq!(docs, encode(&load(&root).unwrap()).unwrap());
    }
}
