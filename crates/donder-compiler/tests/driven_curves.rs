//! Load authored projects and compare each evaluator to hand-computed curve observations.
use donder_compiler::{Compiler, Target};
use donder_ir::{Edge, Event};
use donder_model::{
    Built, Selection,
    data::{Link, MemberRef, Target as Kind},
};
use donder_project_io::{ROOT, load_documents};
use donder_runtime::Player;
use donder_values::{Color, Number, Tick};
use std::collections::BTreeMap;

const SETUP: &str = r#"
import fx from <fx.donder>;
Project show { format:10, description:none, layout:stage, routes:[] }
Layout stage { description:none, root:[strip], items:[
    Fixture {name:strip, description:none, definition:line, transform:Transform {position:(0m,0m,0m), rotation:(0,0,0), scale:(1,1,1)}}
]}
FixtureDefinition line {description:none, shapes:[
    Shape {name:wire, diameter:0.01m, reverse:false, transform:Transform {position:(0m,0m,0m), rotation:(0,0,0), scale:(1,1,1)}, geometry:Line {length:1, count:2}}
]}
Curve shape {description:none,points:[(0,1),(1,0)]}
"#;
const SCENE: &str = r#"
Sequence demo {
    description:none, duration:4s, frame_rate:60, audio:none, marks:[],
    layers:[Layer {name:base, description:none, color:#ffffff, enabled:true}],
    clips:[
        Clip {name:ramp, description:none, target:strip, placement:Timed {start:1s,duration:2s},
            content:Automation {curve:Curve {points:[(0,0),(1,1)]}, bindings:[
                Bound {binding:ClipParam {clip:lit,param:level},window:(0,1)}
            ]}},
        Clip {name:lit, description:none, target:strip, placement:Timed {start:0.25s,duration:3.75s},
            content:Effect {layer:base, scope:WholeTarget, effect:fx.Lamps, params:{level:shape}}}
    ],
    graph:Graph {nodes:[LayerNode {layer:base,position:(0,0)}, RootNode {position:(1,1)}], edges:[Edge {from:layers.base,to:root}]}
}
"#;
const SCRIPT: &str = r#"
fn read_level(c: curve, x: float) -> float { c[x] }
effect Lamps {
    param level: curve in 0..1;
    sample {
        if pixel.index == 0 {
            rgb(read_level(level,0.125),read_level(level,0.875),read_level(level,0.0))
        } else {
            rgb(curve_integral(level,0.5),0.25 + 0.5 * curve_first_crossing(level,0.75),
                0.5 + 0.5 * curve_last_crossing(level,0.75,0.5))
        }
    }
}
"#;
fn files(show: &str, effect: &str) -> BTreeMap<String, String> {
    BTreeMap::from([
        (ROOT.into(), format!("{SETUP}{show}")),
        ("fx.donder".into(), effect.into()),
    ])
}
fn sequence(show: &str, effect: &str) -> Built {
    let mut project = load_documents(&files(show, effect)).unwrap();
    let id = project.find(Kind::Sequence, "demo").unwrap();
    project.program_unprepared(id, &Selection::All).unwrap()
}

fn verify(b: &Built, events: &[Event], cases: &[(u32, usize, [f32; 3])]) {
    let image = Compiler::default()
        .compile(&b.program, &Target::DESKTOP)
        .unwrap();
    let mut player = Player::new(image).unwrap();
    let mut prefix = 0;
    for &(time, pixel, expected) in cases {
        let tick = Tick(time);
        while let Some(e) = events.get(prefix).filter(|e| e.tick <= tick) {
            assert_eq!(e.edge, Edge::Press);
            player
                .apply(donder_runtime::Event {
                    tick: e.tick,
                    control: e.control.0,
                    edge: donder_runtime::Edge::Press,
                    note: e.note,
                    value: e.value,
                })
                .unwrap();
            prefix += 1;
        }
        let reference =
            donder_reference::observe(&b.program, &events[..prefix], tick, pixel).unwrap();
        let runtime = player.render(tick).output.get(pixel).unwrap();
        for (name, Color(actual)) in [("reference", reference), ("player", runtime)] {
            for (got, want) in actual.into_iter().zip(expected) {
                assert!(
                    got.get().is_some_and(|x| (x - want).abs() < 0.00001),
                    "{name} at {time}, pixel {pixel}: {actual:?} expected {expected:?}"
                );
            }
        }
    }
}

#[test]
fn external_curve_replaces_library_or_inline_points_and_shifts_all_queries() {
    // A 1–3 s ramp has shift (t-1)/2, independently of the effect's .25 s start.
    // Position .75 crosses once. Missing crossings contribute black to the layer.
    let samples = [
        (500_000, 0, [0., 0.625, 0.]),
        (500_000, 1, [0.03125, 0.75, 0.]),
        (1_500_000, 0, [0.375, 1., 0.25]),
        (1_500_000, 1, [0.25, 0.5, 0.75]),
        (2_000_000, 0, [0.625, 1., 0.5]),
        (2_000_000, 1, [0.375, 0.375, 0.625]),
        (2_500_000, 0, [0.875, 1., 0.75]),
        (2_500_000, 1, [0.46875, 0.25, 0.5]),
        (3_500_000, 0, [1.; 3]),
        (3_500_000, 1, [0.5, 0., 0.25]),
    ];
    for scene in [
        SCENE.to_owned(),
        SCENE.replace(
            "level:shape",
            "level:Curve {points:[(0.25,0.5),(0.75,0.125)]}",
        ),
    ] {
        verify(&sequence(&scene, SCRIPT), &[], &samples);
    }
}

#[test]
fn disjoint_windows_hold_the_gap_then_jump_and_use_the_whole_span() {
    // The later window appears first in the file. Its inverted and narrowed
    // binding maps the authored 0 -> 1 ramp onto 0.75 -> 0.5 in final units.
    let later = r#"Clip {name:later, description:none, target:strip, placement:Timed {start:2.5s,duration:0.5s},
        content:Automation {curve:Curve {points:[(0,0),(1,1)]}, bindings:[
          Bound {binding:ClipParam {clip:lit,param:level},window:(1,0.5)}]}},
        Clip {name:ramp"#;
    let show = SCENE
        .replace("start:1s,duration:2s", "start:0.5s,duration:1s")
        .replace("points:[(0,0),(1,1)]", "points:[(0.25,1),(0.75,0)]")
        .replace("Clip {name:ramp", later);
    let script = SCRIPT
        .replace("0..1", "0.25..0.75")
        .replace("level,0.875", "level,-0.125");
    // Span 2.5 s: offsets +/-0.125 query +/-0.3125 s around the playhead.
    verify(
        &sequence(&show, &script),
        &[],
        &[
            (500_000, 0, [0.6875, 0.75, 0.75]),
            (1_000_000, 0, [0.25, 0.75, 0.5]),
            (2_000_000, 0, [0.25; 3]),
            (2_500_000, 0, [0.59375, 0.25, 0.75]),
            (3_500_000, 0, [0.5; 3]),
        ],
    );
}

#[test]
fn a_node_driver_leaves_another_use_of_the_same_library_curve_unchanged() {
    let scene=SCENE
        .replace("ClipParam {clip:lit,param:level},window:(0,1)","NodeParam {node:gain,param:amount},window:(0.25,0.75)")
        .replace("RootNode", "OperatorNode {name:gain,operator:fx.Gain,params:{amount:shape},position:(0,1)}, RootNode")
        .replace("from:layers.base,to:root", "from:layers.base,to:gain.source},Edge {from:gain,to:root");
    let script = r#"
effect Lamps {
    param level: curve in 0..1;
    sample { rgb(level[0.0], level[0.5], level[1.0]) }
}
operator Gain {
    input source;
    param amount: curve in 0.25..0.75;
    sample { source * amount[0.25] }
}
"#;
    verify(
        &sequence(&scene, script),
        &[],
        &[
            (500_000, 0, [0.375, 0.1875, 0.]),
            (1_500_000, 0, [0.5, 0.25, 0.]),
            (2_500_000, 0, [0.625, 0.3125, 0.]),
        ],
    );
}

#[test]
fn external_driver_cannot_override_a_scalar_parameters_own_curve() {
    let scalar = "effect Lamps {param level: float in 0..1; sample {rgb(level,level,level)}}";
    for scene in [
        SCENE.to_owned(),
        SCENE.replace("level:shape", "level:Curve {points:[(0,0),(1,1)]}"),
    ] {
        let issues = load_documents(&files(&scene, scalar)).err().unwrap();
        assert!(
            issues
                .iter()
                .any(|i| i.message.contains("already follows its own curve")),
            "{issues:?}"
        );
    }
}

#[test]
fn set_is_shared_and_played_curves_are_flat_in_each_note_voice() {
    let console = r#"
InputDevice piano {
    description:none, driver:Midi {port:none},
    controls:[
        Button {name:keys,description:none,input:Notes {low:60,high:79,channel:none}},
        Button {name:pedal,description:none,input:ControlChange {number:64,channel:none}}
    ]
}
Console demo {
    description:none,frame_rate:100,marks:[],
    layers:[Layer {name:main,description:none,color:#50a0ff,enabled:true}],
    clips:[
        Clip {name:flash, description:none, target:strip, placement:Played {values:[
            PlayedValue {param:level,from:Velocity,window:(0.25,0.75)},
            PlayedValue {param:hue,from:PitchClass,window:(1,0)}
        ]}, content:Effect {layer:main,scope:WholeTarget,effect:fx.Lamps,params:{gate:shape,level:shape,hue:shape}}}
    ],
    always:[],events:[
        On {happening:Press,control:piano.keys,actions:[Play {clip:flash,copies:2,length:Fixed {duration:1s}}]},
        On {happening:Press,control:piano.pedal,actions:[Set {param:ClipParam {clip:flash,param:gate},window:(1,0.5)}]}
    ],
    graph:Graph {nodes:[LayerNode {layer:main,position:(0,0)}, RootNode {position:(1,0)}], edges:[Edge {from:layers.main,to:root}]}
}
"#;
    let script = r#"
effect Lamps {
    param gate: curve in 0.25..0.75;
    param level: curve in 0..1;
    param hue: curve in 0..1;
    sample {
        if pixel.index == 0 {
            rgb(gate[0.0],level[0.8],hue[-0.25])
        } else {
            rgb(curve_integral(level,0.5),0.5 + curve_first_crossing(gate,0.75),
                0.5 + curve_last_crossing(hue,0.25,1.0))
        }
    }
}
"#;
    let mut project = load_documents(&files(console, script)).unwrap();
    let id = project.find(Kind::Console, "demo").unwrap();
    let piano = project.find(Kind::InputDevice, "piano").unwrap();
    let built = project.program_unprepared(id, &Selection::All).unwrap();
    let press = |name: &str, tick, note, value| Event {
        tick: Tick(tick),
        note,
        value: Number::new(value),
        edge: Edge::Press,
        control: built.controls[&Link {
            id: piano,
            member: Some(MemberRef::Name(name.into())),
        }],
    };
    let events = [
        press("keys", 100_000, Some(69), 0.5),
        press("pedal", 300_000, None, 0.5),
        press("keys", 500_000, Some(60), 0.25),
    ];
    verify(
        &built,
        &events,
        &[
            (150_000, 0, [0.75, 0.5, 0.25]),
            (150_000, 1, [0.25, 0.5, 0.5]),
            (300_000, 0, [0.625, 0.5, 0.25]),
            (300_000, 1, [0.25, 0., 0.5]),
            (600_000, 0, [0.625, 0.5, 1.]),
            (1_200_000, 0, [0.625, 0.375, 1.]),
            (1_200_000, 1, [0.1875, 0., 0.]),
        ],
    );
}
