//! Exercise the authored libraries before layer composition can hide missing
//! channels. The middle pixel of the line lies halfway along either wipe.
use crate::{Compiler, Rule, Target};
use donder_model::{Selection, data::Target as Object};
use donder_project_io::{ROOT, load_documents};
use donder_runtime::Player;
use donder_values::{Color, Number, Tick};
use std::collections::BTreeMap;

const STARTER: &str = include_str!("../../../../examples/starter/effects/standard.donder");
const BLUES: &str = include_str!("../../../../examples/rydell_house/effects/blues_vixen.donder");
const RYDELL: &str = include_str!("../../../../examples/rydell_house/effects/standard.donder");
const STANFORD: &str = include_str!("../../../../examples/stanford_room/effects/standard.donder");

const SETUP: &str = r#"
import effects from <effects.donder>;
Project show { format: 10, description: none, layout: stage, routes: [] }
Layout stage {
  description: none, root: [strip], items: [
    Fixture {
      name: strip, description: none, definition: line,
      transform: Transform { position: (0m,0m,0m), rotation: (0,0,0), scale: (1,1,1) },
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
  description: none, duration: 2s, frame_rate: 60, audio: none,
  marks: [MarkCollection { name: taps, description: none, color: #0000ff, times: [(0s,0s),(0.25s,0s)] }],
  layers: [Layer { name: main, description: none, color: #50a0ff, enabled: true }],
  clips: [
    Clip {
      name: pulse, description: none, target: strip,
      placement: Timed { start: 0s, duration: 2s },
      content: Effect {
        layer: main, scope: WholeTarget, effect: effects.EFFECT, params: { PARAMS },
      },
    },
  ],
  graph: Graph {
    nodes: [LayerNode { layer: main, position: (0,0) }, RootNode { position: (1,0) }],
    edges: [Edge { from: layers.main, to: root }],
  },
}
"#;

fn scene(library: &str, source: String) -> donder_ir::Program {
    let files = BTreeMap::from([
        (ROOT.into(), source),
        ("effects.donder".into(), library.to_owned()),
    ]);
    let mut session = load_documents(&files).unwrap();
    let id = session.find(Object::Sequence, "scene").unwrap();
    session
        .program_unprepared(id, &Selection::All)
        .unwrap()
        .program
}

#[track_caller]
fn verify(library: &str, effect: &str, params: &str, samples: &[(u32, Color)]) {
    let program = scene(
        library,
        SETUP.replace("EFFECT", effect).replace("PARAMS", params),
    );
    let mut compiler = Compiler::default();
    for &(us, expected) in samples {
        assert_eq!(
            donder_reference::retained(&program, &[], Tick(us), 1, 0).unwrap(),
            expected,
            "{effect} reference at {us}"
        );
    }
    for image in [
        compiler
            .run(&program, Target::DESKTOP, &Rule::DIRECT, false)
            .unwrap(),
        compiler.compile(&program, &Target::DESKTOP).unwrap(),
    ] {
        let mut player = Player::new(image).unwrap();
        for &(us, expected) in samples {
            assert_eq!(
                player.sample(0, Tick(us)).unwrap().get(1),
                Some(expected),
                "{effect} player at {us}"
            );
        }
    }
}

fn wipe_params(effect: &str, trajectory: &str) -> String {
    let angle = if effect == "MarkWipe" {
        "direction_angle: Curve { points: [(0,0)] },"
    } else {
        ""
    };
    format!(
        r#"
        beats: taps, gradients: [
            Gradient {{ space: LinearRgb, stops: [(0,#ff0000)] }},
            Gradient {{ space: LinearRgb, stops: [(0,#0000ff)] }},
        ],
        wipe_seconds: 1, pulse_width: 0.5, {angle}
        wipe_positions: [{trajectory}],
        pulse_shape: Curve {{ points: [(0,1)] }},
        overlap_marks: true,
    "#
    )
}

#[test]
fn a_later_wipe_waiting_for_its_crossing_leaves_earlier_light_visible() {
    // Red reaches the middle at 250 ms. Blue reaches it at 500 ms.
    // Each pulse stays at full intensity for 500 ms after arrival.
    let on = Number::new(1.);
    let off = Number::ZERO;
    let samples = [
        (125_000, Color::BLACK),
        (375_000, Color([on, off, off])),
        (625_000, Color([on, off, on])),
        (875_000, Color([off, off, on])),
    ];
    for library in [STARTER, BLUES, RYDELL, STANFORD] {
        for effect in ["MarkWipe", "MarkFieldWipe"] {
            let params = wipe_params(effect, "Curve { points: [(0,0),(1,1)] }");
            verify(library, effect, &params, &samples);
        }
    }
}

#[test]
fn no_trajectory_skips_but_a_missing_contribution_propagates() {
    let effect = "MarkWipe";
    verify(
        STANFORD,
        effect,
        &wipe_params(effect, ""),
        &[(375_000, Color::BLACK)],
    );
    verify(
        "effect MissingLevel { sample {
             max for i in 0..2 {
                 if i == 0 { #ffffff } else { rgb(missing, 0, 0) * 0 }
             }
         } }",
        "MissingLevel",
        "",
        &[(
            375_000,
            Color([Number::MISSING, Number::new(1.), Number::new(1.)]),
        )],
    );
}

#[test]
fn dwell_chase_never_enters_the_middle_third() {
    for library in [STARTER, BLUES] {
        verify(
            library,
            "Chase",
            r#"
            gradient: Gradient { space: LinearRgb, stops: [(0,#ffffff)] },
            chase_position: Curve { points: [(0,0),(1,0.25)] },
            pulse_shape: Curve { points: [(0,1)] },
            dwell: true, hold_before: true, hold_after: true,
        "#,
            &[(500_000, Color::BLACK)],
        );
    }
}

#[test]
fn butterfly_at_the_origin_has_no_defined_direction() {
    // Horizontal span of the garage matrix. Reconstructing the minimum
    // through a rounded midpoint moves the corner to x = 2^-18.
    let setup = SETUP
        .replacen("(0m,0m,0m)", "(-9.173603m,0m,0m)", 1)
        .replace("length: 2,", "length: 5.891951,")
        .replace("EFFECT", "Butterfly")
        .replace("PARAMS", "gradient: Gradient { space: LinearRgb, stops: [(0.0,#000000),(1.0,#ffffff)] }, motion: Iterations { iterations: 1, direction: Forward },");
    for library in [STARTER, BLUES, RYDELL, STANFORD] {
        let program = scene(library, setup.clone());
        let t = Tick(937_360);
        let missing = Color([Number::MISSING; 3]);
        assert_eq!(
            donder_reference::retained(&program, &[], t, 0, 0).unwrap(),
            missing
        );
        let mut compiler = Compiler::default();
        for image in [
            compiler
                .run(&program, Target::DESKTOP, &Rule::DIRECT, false)
                .unwrap(),
            compiler.compile(&program, &Target::DESKTOP).unwrap(),
        ] {
            let mut player = Player::new(image).unwrap();
            let raw = player.sample(0, t).unwrap();
            assert_eq!(raw.get(0), Some(missing));
            assert!(raw.get(1).unwrap().0[0].get().is_some_and(|x| x > 0.0));
            assert_eq!(player.render(t).output.get(0), Some(Color::BLACK));
        }
    }
}
