//! One real Fireflies application with a small, non-degenerate layout.
//! ShaderRoots shares a tuple-valued noise sum, a nearest-site search
//! and a guarded first-match reduction across its final distance fold.
use crate::{Compiler, Target};
use donder_model::{Selection, data::Target as Object};
use donder_project_io::{ROOT, load_documents};
use donder_runtime::Player;
use donder_values::{Color, Tick};
use std::collections::BTreeMap;

const XLIGHTS: &str = include_str!("../../../../examples/rydell_house/effects/xlights.donder");

// Match shader_38 in sequences/other_music/fireflies_2026.data.donder.
const SCENE: &str = r#"
import scripts from <xlights.donder>;
Project show { format: 10, description: none, layout: stage, routes: [] }
Layout stage {
  description: none, root: [strip], items: [
    Fixture {
      name: strip, description: none, definition: line,
      transform: Transform { position: (0m,0m,0m), rotation: (0,0,45), scale: (1,1,1) },
    },
  ],
}
FixtureDefinition line {
  description: none, shapes: [
    Shape {
      name: wire, diameter: 0.01m, reverse: false,
      transform: Transform { position: (0m,0m,0m), rotation: (0,0,0), scale: (1,1,1) },
      geometry: Line { length: 2, count: 3 },
    },
  ],
}
Sequence scene {
  description: none, duration: 228.346s, frame_rate: 100, audio: none, marks: [],
  layers: [Layer { name: main, description: none, color: #50a0ff, enabled: true }],
  clips: [
    Clip {
      name: shader_38, description: none, target: strip,
      placement: Timed { start: 65.8s, duration: 0.35s },
      content: Effect {
        layer: main, scope: WholeTarget, effect: scripts.ShaderRoots,
        params: {
          colors: [Gradient { space: LinearRgb, stops: [(0.0, #00ffff)] }],
          speed: Curve { points: [(0.0, 0.4815), (1.0, 0.4815)] },
          zoom: 16.0,
          offset_x: Curve { points: [(0.0, 0.5), (1.0, 0.5)] },
          offset_y: Curve { points: [(0.0, 0.5), (1.0, 0.5)] },
          lead_in: 6.625, zebra: 0.5, move: 1.0, layer_zoom: 0.5,
          blend: 1.0, drift: -0.2, colored: true, brightness: 0.6,
          fade_in: 0.0, fade_out: 0.25, space: Layout, turn: None,
          tint: Gradient { space: LinearRgb, stops: [(0.0, #ffffff)] },
        },
      },
    },
  ],
  graph: Graph {
    nodes: [LayerNode { layer: main, position: (0,0) }, RootNode { position: (1,0) }],
    edges: [Edge { from: layers.main, to: root }],
  },
}
"#;

#[test]
fn shader_roots_preserves_shared_reductions() {
    let files = BTreeMap::from([
        (ROOT.into(), SCENE.into()),
        ("xlights.donder".into(), XLIGHTS.into()),
    ]);
    let mut session = load_documents(&files).unwrap();
    let id = session.find(Object::Sequence, "scene").unwrap();
    let built = session.program_unprepared(id, &Selection::All).unwrap();
    assert_eq!(built.clips.len(), 1);
    let mut compiler = Compiler::default();
    let image = compiler.compile(&built.program, &Target::DESKTOP).unwrap();
    assert_eq!(compiler.evidence().emissions, 1);
    eprintln!("ShaderRoots layout {:?}", image.layout());
    let mut player = Player::new(image).unwrap();

    for t in [65_799_999, 65_800_000, 65_923_456, 66_150_000].map(Tick) {
        let expected = std::array::from_fn::<_, 3, _>(|pixel| {
            donder_reference::observe(&built.program, &[], t, pixel).unwrap()
        });
        if !(65_800_000..66_150_000).contains(&t.0) {
            assert_eq!(expected, [Color::BLACK; 3]);
        }
        let frame = player.render(t);
        assert_eq!(
            frame.output.iter().collect::<Vec<_>>(),
            expected,
            "at {t:?}"
        );
    }
}
