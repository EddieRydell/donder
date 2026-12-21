//! Exercise typed binding and logical output selection at the public boundary.
use donder_ir::{Edge, Event};
use donder_model::{
    Built, Output, Selection,
    data::{Link, MemberRef, Target},
};
use donder_project_io::{ProjectSession, ROOT, load_documents};
use donder_reference::{observe, outputs};
use donder_values::{Number, Tick};
use std::collections::BTreeMap;

const SCRIPT: &str = r#"
effect Lamps {
  param level: float in 0..1 = 0.25;
  param beats: marks;
  sample {
    let hit = if mark_last_index(beats, time) >= 0 { 1.0 } else { 0.0 };
    rgb(level, pixel.index / 4.0, hit)
  }
}
operator Gain {
  input source;
  param amount: float in 0..1 = 1;
  sample { source * amount }
}
"#;

const SETUP: &str = r#"
import library from <library.donder>;
Project show {
  format: 10, description: none, layout: stage,
  routes: [
    Route {
      target: strip, pixels: PixelSpan { start: 0, count: 2 }, reverse: false,
      controller: board, port: "first", start: Next, encoding: Rgb { order: (0,1,2) },
      gamma: 1, brightness: 1, dither: false,
    },
    Route {
      target: strip, pixels: PixelSpan { start: 2, count: 2 }, reverse: true,
      controller: board, port: "last", start: Next, encoding: Rgb { order: (0,1,2) },
      gamma: 1, brightness: 1, dither: false,
    },
  ],
}
Controller board {
  description: none,
  protocol: Donder {
    device: "b0cbd8030790", ports: [
      DonderPort { name: "first", description: none, output: 1, slots: 6 },
      DonderPort { name: "last", description: none, output: 2, slots: 6 },
      DonderPort { name: "spare", description: none, output: 3, slots: 9 },
    ],
  },
}
Layout stage {
  description: none, root: [strip], items: [
    Fixture {
      name: strip, description: none, definition: line,
      transform: Transform { position: (1m,0m,0m), rotation: (0,0,0), scale: (1,1,1) },
    },
  ],
}
FixtureDefinition line {
  description: none, shapes: [
    Shape {
      name: wire, diameter: 0.01m, reverse: false,
      transform: Transform { position: (0m,0m,0m), rotation: (0,0,0), scale: (1,1,1) },
      geometry: Line { length: 3, count: 4 },
    },
  ],
}
"#;

const SEQUENCE: &str = r#"
Sequence scene {
  description: none, duration: 2s, frame_rate: 100, audio: none,
  marks: [MarkCollection { name: taps, description: none, color: #0000ff, times: [(0.5s,0s)] }],
  layers: [Layer { name: main, description: none, color: #50a0ff, enabled: true }],
  clips: [
    Clip {
      name: driven, description: none, target: strip,
      placement: Timed { start: 0s, duration: 1s },
      content: Effect {
        layer: main, scope: WholeTarget, effect: library.Lamps,
        params: { beats: taps },
      },
    },
    Clip {
      name: second, description: none, target: strip,
      placement: Timed { start: 1s, duration: 1s },
      content: Effect {
        layer: main, scope: WholeTarget, effect: library.Lamps,
        params: { level: 0.75, beats: taps },
      },
    },
    Clip {
      name: ramp, description: none, target: strip, placement: Timed { start: 0s, duration: 1s },
      content: Automation {
        curve: Curve { points: [(0,0),(1,1)] },
        bindings: [
          Bound { binding: ClipParam { clip: driven, param: level }, window: (0,1) },
          Bound { binding: NodeParam { node: dim, param: amount }, window: (1,0) },
        ],
      },
    },
  ],
  graph: Graph {
    nodes: [
      LayerNode { layer: main, position: (0,0) },
      OperatorNode { name: dim, operator: library.Gain, params: {}, position: (1,0) },
      RootNode { position: (2,0) },
    ],
    edges: [Edge { from: layers.main, to: dim.source }, Edge { from: dim, to: root }],
  },
}
"#;

const LIVE: &str = r#"
InputDevice keyboard {
  description: none, driver: Keyboard,
  controls: [
    Button { name: tap, description: none, input: Key { code: KeyA } },
    Button { name: fire, description: none, input: Key { code: KeyB } },
  ],
}
Console jam {
  description: none, frame_rate: 100,
  marks: [MarkCollection { name: taps, description: none, color: #0000ff, times: [] }],
  layers: [Layer { name: main, description: none, color: #50a0ff, enabled: true }],
  clips: [
    Clip {
      name: flash, description: none, target: strip,
      placement: Played { values: [PlayedValue { param: level, from: Velocity, window: (0,1) }] },
      content: Effect {
        layer: main, scope: WholeTarget, effect: library.Lamps,
        params: { beats: taps },
      },
    },
  ],
  always: [],
  events: [
    On { happening: Press, control: keyboard.tap, actions: [Mark { into: taps }] },
    On { happening: Press, control: keyboard.fire, actions: [
      Play { clip: flash, copies: 2, length: Fixed { duration: 1s } },
    ] },
  ],
  graph: Graph {
    nodes: [LayerNode { layer: main, position: (0,0) }, RootNode { position: (1,0) }],
    edges: [Edge { from: layers.main, to: root }],
  },
}
"#;

fn files(show: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (ROOT.into(), format!("{SETUP}{show}")),
        ("library.donder".into(), SCRIPT.into()),
    ])
}

fn project(show: &str) -> ProjectSession {
    load_documents(&files(show)).unwrap()
}

#[test]
fn binding_rejects_conflicting_sources_and_wrong_destinations() {
    for text in [
        SEQUENCE.replace(
            "from: layers.main, to: dim.source",
            "from: dim, to: dim.source",
        ),
        SEQUENCE.replace("to: dim.source", "to: dim.unknown"),
        SEQUENCE.replace(
            "NodeParam { node: dim, param: amount }",
            "ClipParam { clip: driven, param: level }",
        ),
        LIVE.replace("happening: Press", "happening: Move"),
        LIVE.replace("Mark { into: taps }", "Mark { into: main }"),
    ] {
        assert!(
            load_documents(&files(&text)).is_err(),
            "unexpectedly admitted {text}"
        );
    }
}

fn pixel(b: &Built, events: &[Event], tick: u32, index: usize) -> [f32; 3] {
    observe(&b.program, events, Tick(tick), index)
        .unwrap()
        .0
        .map(|n| n.get().unwrap())
}

#[test]
fn application_arguments_marks_and_automation_have_distinct_bindings() {
    let mut session = project(SEQUENCE);
    let scene = session.find(Target::Sequence, "scene").unwrap();
    let b = session.program_unprepared(scene, &Selection::All).unwrap();
    assert_ne!(b.clips["driven"], b.clips["second"]);
    assert_eq!(b.clips.len(), 2);
    assert_eq!(pixel(&b, &[], 250_000, 2), [0.1875, 0.375, 0.]);
    assert_eq!(pixel(&b, &[], 500_000, 2), [0.25, 0.25, 0.5]);
    assert_eq!(pixel(&b, &[], 750_000, 2), [0.1875, 0.125, 0.25]);
    // The operator holds the zero endpoint. The second clip still has
    // its own literal and no driver from the first application.
    assert_eq!(pixel(&b, &[], 1_250_000, 2), [0.; 3]);
    let raw = donder_reference::retained(&b.program, &[], Tick(1_250_000), 2, 1).unwrap();
    assert_eq!(raw.0[0].get(), Some(0.75));
}

#[test]
fn selection_preserves_original_coordinates_route_order_and_unpatched_streams() {
    let mut session = project(SEQUENCE);
    let scene = session.find(Target::Sequence, "scene").unwrap();
    let board = session.find(Target::Controller, "board").unwrap();
    let port = |port| Output {
        controller: board,
        port,
    };
    let all = session.program_unprepared(scene, &Selection::All).unwrap();
    let bytes = |b: &Built| outputs(&b.program, &[], Tick(500_000)).unwrap();
    let full = bytes(&all);
    assert_eq!(
        full,
        [
            vec![64, 0, 128, 64, 32, 128],
            vec![64, 96, 128, 64, 64, 128],
            vec![0; 9]
        ]
    );
    let partial = session
        .program_unprepared(scene, &Selection::Ports(vec![port(2), port(1), port(2)]))
        .unwrap();
    assert_eq!(partial.outputs, [port(2), port(1)]);
    assert_eq!(bytes(&partial), [full[2].clone(), full[1].clone()]);
    let empty = session
        .program_unprepared(scene, &Selection::Controllers(vec![]))
        .unwrap();
    assert!(bytes(&empty).is_empty());
    assert!(
        session
            .project
            .outputs(&Selection::Ports(vec![port(3)]))
            .is_err()
    );
    assert!(
        session
            .project
            .outputs(&Selection::Controllers(vec![scene]))
            .is_err()
    );
}

#[test]
fn live_bindings_resolve_controls_velocity_and_mark_destination() {
    let mut session = project(LIVE);
    let jam = session.find(Target::Console, "jam").unwrap();
    let keyboard = session.find(Target::InputDevice, "keyboard").unwrap();
    let b = session.program_unprepared(jam, &Selection::All).unwrap();
    let press = |name: &str, value, tick| Event {
        tick: Tick(tick),
        edge: Edge::Press,
        value: Number::new(value),
        note: None,
        control: b.controls[&Link {
            id: keyboard,
            member: Some(MemberRef::Name(name.into())),
        }],
    };
    let fire = press("fire", 0.5, 100_000);
    let tap = press("tap", 1., 200_000);
    assert_ne!(fire.control, tap.control);
    assert_eq!(pixel(&b, &[fire], 150_000, 0), [0.5, 0., 0.]);
    assert_eq!(pixel(&b, &[fire, tap], 400_000, 0), [0.5, 0., 1.]);
    assert_eq!(pixel(&b, &[fire, tap], 1_100_000, 0), [0., 0., 0.]);
}

#[test]
fn layer_namespace_and_an_operator_named_layers_are_distinct() {
    let source = SEQUENCE.replace("dim", "layers");
    let mut session = project(&source);
    let id = session.find(Target::Sequence, "scene").unwrap();
    session.program_unprepared(id, &Selection::All).unwrap();
    let printed = donder_project_io::encode(&session).unwrap();
    assert!(printed[ROOT].contains("to: layers.source"));
    assert!(load_documents(&printed).is_ok());
}

#[test]
fn positive_timed_interval_with_identical_rounded_endpoints_is_rejected() {
    let source = SEQUENCE.replace(
        "start: 0s, duration: 1s",
        "start: 0.0000005s, duration: 0.0000005s",
    );
    let problems = load_documents(&files(&source)).err().unwrap();
    assert!(
        problems[0].message.contains("rounds to zero"),
        "{problems:?}"
    );
}
