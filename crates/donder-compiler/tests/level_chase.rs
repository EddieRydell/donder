//! Isolate Fireflies' single_strand_951 from the simultaneous blue pinwheel.
use donder_compiler::{Compiler, Target};
use donder_model::{Selection, data::Target as Object};
use donder_project_io::{ROOT, load_documents};
use donder_runtime::Player;
use donder_values::{Color, Number, Tick};
use std::collections::BTreeMap;

const XLIGHTS: &str = include_str!("../../../examples/rydell_house/effects/xlights.donder");
const SCENE: &str = r#"
import scripts from <xlights.donder>;
Project show { format: 10, description: none, layout: stage, routes: [] }
Layout stage {
  description: none, root: [stairs_01], items: [
    Fixture {
      name: stairs_01, description: none, definition: stairs_01,
      transform: Transform {
        position: (2.752961m, 1.769012m, 0m), rotation: (0,0,0), scale: (1,1,1),
      },
    },
  ],
}
FixtureDefinition stairs_01 {
  description: none, shapes: [
    Shape {
      name: shape_1, diameter: 0.043m, reverse: false,
      transform: Transform { position: (0m,0m,0m), rotation: (0,0,180), scale: (1,1,1) },
      geometry: Line { length: 3.738, count: 29 },
    },
  ],
}
Sequence scene {
  description: none, duration: 228.346s, frame_rate: 100, audio: none, marks: [],
  layers: [Layer { name: main, description: none, color: #50a0ff, enabled: true }],
  clips: [
    Clip {
      name: single_strand_951, description: none, target: stairs_01,
      placement: Timed { start: 64.15s, duration: 0.475s },
      content: Effect {
        layer: main, scope: WholeTarget, effect: scripts.SingleStrand,
        params: {
          colors: [Gradient { space: LinearRgb, stops: [(0.0, #ffffff)] }],
          mode: Chase, chase_type: LeftRight, chases: 1, chase_size: 28.0,
          rotations: 1.0, fade: Head, tinted: true, space: Layout, turn: Clockwise,
          tint: Gradient { space: LinearRgb, stops: [(0.0, #ff8000)] },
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
fn clockwise_chase_reaches_a_level_line_all_at_once() {
    let files = BTreeMap::from([
        (ROOT.into(), SCENE.into()),
        ("xlights.donder".into(), XLIGHTS.into()),
    ]);
    let mut session = load_documents(&files).unwrap();
    let id = session.find(Object::Sequence, "scene").unwrap();
    let built = session.program_unprepared(id, &Selection::All).unwrap();
    let pixels = built.program.definitions().pixels();
    assert_eq!(pixels.len(), 29);
    for pixel in pixels {
        assert_eq!(pixel.position[1], Number::new(1.769012));
    }
    let image = Compiler::default()
        .compile(&built.program, &Target::DESKTOP)
        .unwrap();
    let mut player = Player::new(image).unwrap();

    // Clockwise uses normalized y, exactly 0.5 on a level line. The head
    // reaches it at age 475000 * 0.5 / 1.28 = 185546.875 microseconds.
    // At half time it is 0.14 ahead, halfway through the 0.28 fade.
    for (tick, level) in [
        (64_222_312, 0.0),
        (64_335_546, 0.0),
        (64_335_547, 1.0),
        (64_387_500, 0.5),
    ] {
        let tick = Tick(tick);
        let frame = player.render(tick);
        assert_eq!(frame.output.iter().len(), pixels.len());
        for (i, actual) in frame.output.iter().enumerate() {
            let direct = donder_reference::observe(&built.program, &[], tick, i).unwrap();
            assert_eq!(actual, direct, "pixel {i} at {tick:?}");
            if level == 0.0 {
                assert_eq!(actual, Color::BLACK);
            } else {
                for (channel, expected) in
                    actual.0.into_iter().zip([level, level * 128. / 255., 0.])
                {
                    assert!(
                        (channel.get().unwrap() - expected).abs() < 2e-6,
                        "pixel {i} at {tick:?}: {actual:?}"
                    );
                }
            }
        }
    }
}
