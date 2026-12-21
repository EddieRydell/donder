use super::*;
use crate::{Library, Parameter, Type, data};
use donder_ir::{Builder, Literal, Op};
use donder_values::{Kind, Scalar};

pub(crate) fn name(n: &str) -> Name {
    Name(n.into())
}
pub(crate) fn link(id: usize) -> Link {
    Link {
        id: Id(id),
        member: None,
    }
}
pub(crate) fn reference(id: usize, n: &str) -> Link {
    Link {
        id: Id(id),
        member: Some(MemberRef::Name(n.into())),
    }
}
pub(crate) fn project() -> Project {
    let mut project = Project::new(Id(0));
    let origin = Transform {
        position: (Distance(0), Distance(0), Distance(0)),
        rotation: (0., 0., 0.),
        scale: (1., 1., 1.),
    };
    let root = data::Project {
        format: crate::PROJECT_FORMAT_VERSION,
        description: None,
        layout: link(1),
        routes: vec![],
    };
    let layout = Layout {
        description: None,
        root: vec![name("strip")],
        items: vec![LayoutItem::Fixture {
            name: name("strip"),
            description: None,
            definition: link(2),
            transform: origin.clone(),
        }],
    };
    let fixture = FixtureDefinition {
        description: None,
        shapes: vec![Shape {
            name: name("line"),
            diameter: Distance(10_000),
            reverse: false,
            transform: origin,
            geometry: data::Geometry::Line {
                length: 2.,
                count: 4,
            },
        }],
    };
    for (i, d) in [
        Declaration::Project(root),
        Declaration::Layout(layout),
        Declaration::FixtureDefinition(fixture),
    ]
    .into_iter()
    .enumerate()
    {
        project.objects.insert(Id(i), Arc::new(d));
    }
    let mut b = Builder::new(vec![]).unwrap();
    let term = b.add(Op::Literal(Literal::Unit), []).unwrap();
    let library = Arc::new(Library {
        ir: b.definitions(vec![term]).unwrap(),
        variants: BTreeMap::new(),
    });
    for (id, operator) in [(4, false), (5, true)] {
        project.scripts.insert(
            Id(id),
            Definition {
                library: library.clone(),
                root: 0,
                operator,
                description: None,
                inputs: if operator {
                    vec![name("image")]
                } else {
                    vec![]
                },
                integrals: vec![],
                parameters: vec![Parameter {
                    name: name("count"),
                    description: None,
                    ty: Type::Scalar(Kind::Int),
                    range: Some((Scalar::Int(0), Scalar::Int(8))),
                    default: Some(Value::Integer(4)),
                    constraints: vec![],
                }],
            },
        );
    }
    project
}
fn graph() -> Graph {
    Graph {
        nodes: vec![Node::RootNode { position: (0., 0.) }],
        edges: vec![],
    }
}
fn layers() -> Vec<Layer> {
    vec![Layer {
        name: name("base"),
        description: None,
        color: [0; 3],
        enabled: true,
    }]
}
pub(crate) fn sequence() -> Sequence {
    Sequence {
        duration: Duration(1_000_000_000),
        frame_rate: 60,
        description: None,
        audio: None,
        marks: vec![],
        layers: layers(),
        graph: graph(),
        clips: vec![],
    }
}
pub(crate) fn effect(placement: Placement, params: Params) -> Arc<Clip> {
    Arc::new(Clip {
        name: name("glow"),
        description: None,
        target: reference(1, "strip"),
        placement,
        content: ClipContent::Effect {
            layer: reference(3, "base"),
            scope: Scope::WholeTarget,
            effect: link(4),
            params,
        },
    })
}
pub(crate) fn binding() -> Binding {
    Binding::ClipParam {
        clip: reference(3, "glow"),
        param: name("count"),
    }
}
pub(crate) fn timed(start: u64) -> Placement {
    Placement::Timed {
        start: Duration(start),
        duration: Duration(1000),
    }
}
pub(crate) fn admit(p: &mut Project, decl: Declaration) -> Result<(), Problem> {
    p.objects.insert(Id(3), Arc::new(decl));
    p.validate()
}
#[test]
fn clock_boundaries_and_frame_budget() {
    assert!(length(Duration(499)).is_err());
    assert_eq!(Duration(500).micros(), 1);
    assert_eq!(Duration(1499).micros(), 1);
    assert!(clock(Duration(u32::MAX as u64 * 1000 + 499)).is_ok());
    assert!(clock(Duration(u32::MAX as u64 * 1000 + 500)).is_err());
    assert!(clock(Duration(u64::MAX)).is_err());
    let mut p = project();
    let mut s = sequence();
    s.frame_rate = 250000;
    admit(&mut p, Declaration::Sequence(s.clone())).unwrap();
    s.duration.0 += 1;
    assert!(admit(&mut p, Declaration::Sequence(s)).is_err());
}
#[test]
fn disconnected_graph_still_checks_ports_parameters_and_acyclicity() {
    let mut p = project();
    let mut s = sequence();
    let node = |params| Node::OperatorNode {
        name: name("dim"),
        operator: link(5),
        params,
        position: (0., 0.),
    };
    s.graph.nodes.push(node(vec![]));
    admit(&mut p, Declaration::Sequence(s.clone())).unwrap();
    for v in [Value::Float(3.), Value::Integer(9)] {
        s.graph.nodes[1] = node(vec![(name("count"), v)]);
        assert!(admit(&mut p, Declaration::Sequence(s.clone())).is_err());
    }
    s.graph.nodes[1] = node(vec![]);
    for (port, error) in [("wrong", "operator input"), ("image", "Cyclic")] {
        s.graph.edges = vec![Edge {
            from: reference(3, "dim"),
            to: Link {
                id: Id(3),
                member: Some(MemberRef::Port("dim".into(), port.into())),
            },
        }];
        assert!(
            admit(&mut p, Declaration::Sequence(s.clone()))
                .unwrap_err()
                .message
                .contains(error)
        );
    }
}
#[test]
fn adjacent_drivers_are_valid_overlaps_and_double_drivers_are_not() {
    let mut p = project();
    let mut s = sequence();
    let curve = InlineCurve::Curve {
        points: vec![(0., 0.), (0., 1.), (1., 0.)],
    };
    let automation = |n, start| {
        Arc::new(Clip {
            name: name(n),
            description: None,
            target: reference(1, "strip"),
            placement: timed(start),
            content: ClipContent::Automation {
                curve: curve.clone(),
                bindings: vec![Bound {
                    binding: binding(),
                    window: (1., 0.),
                }],
            },
        })
    };
    s.clips = vec![
        effect(timed(0), vec![]),
        automation("first", 0),
        automation("second", 1000),
    ];
    admit(&mut p, Declaration::Sequence(s.clone())).unwrap();
    s.clips[2] = automation("second", 999);
    assert!(admit(&mut p, Declaration::Sequence(s.clone())).is_err());
    s.clips.pop();
    s.clips[0] = effect(timed(0), vec![(name("count"), Value::Curve(curve))]);
    assert!(admit(&mut p, Declaration::Sequence(s)).is_err());
}
#[test]
fn omni_midi_and_control_kind_rules() {
    let mut p = project();
    let notes = |n, channel| InputControl::Button {
        name: name(n),
        description: None,
        input: ButtonInput::Notes {
            low: 30,
            high: 50,
            channel,
        },
    };
    let mut device = InputDevice {
        description: None,
        driver: InputDriver::Midi { port: None },
        controls: vec![notes("a", Some(1)), notes("b", Some(2))],
    };
    p.objects
        .insert(Id(6), Arc::new(Declaration::InputDevice(device.clone())));
    let mut console = Console {
        description: None,
        frame_rate: 60,
        marks: vec![],
        layers: layers(),
        graph: graph(),
        always: vec![],
        clips: vec![effect(
            Placement::Played {
                values: vec![PlayedValue {
                    param: name("count"),
                    window: (0., 1.),
                    from: PlayedQuantity::PitchClass,
                }],
            },
            vec![],
        )],
        events: vec![On {
            happening: Happening::Press,
            control: reference(6, "a"),
            actions: vec![Action::Play {
                clip: reference(3, "glow"),
                copies: 2,
                length: PlayLength::Fixed {
                    duration: Duration(2000),
                },
            }],
        }],
    };
    admit(&mut p, Declaration::Console(console.clone())).unwrap();
    console.events[0].happening = Happening::Move;
    assert!(admit(&mut p, Declaration::Console(console.clone())).is_err());
    console.events[0].happening = Happening::Press;
    console.events[0].actions.push(Action::Set {
        param: binding(),
        window: (0., 1.),
    });
    assert!(admit(&mut p, Declaration::Console(console)).is_err());
    device.controls.push(notes("c", None));
    assert!(inputs::device(&p, Id(6), &device).is_err());
}
#[test]
fn next_uses_port_order_not_declaration_order_and_preserves_route_identity() {
    let mut p = project();
    let controller = Controller {
        description: None,
        protocol: Protocol::E131 {
            sender_name: "test".into(),
            bind_address: "0.0.0.0".into(),
            priority: 100,
            mode: E131Mode::Multicast,
            start_universe: 1,
            universes: 1,
            channels: 12,
            fseq_channel: None,
            ports: ["one", "two"]
                .map(|n| Port {
                    name: n.into(),
                    description: None,
                })
                .to_vec(),
        },
    };
    p.objects
        .insert(Id(6), Arc::new(Declaration::Controller(controller)));
    let route = |port: &str, start| Route {
        target: reference(1, "strip"),
        pixels: Some(PixelSpan { start, count: 2 }),
        reverse: true,
        controller: link(6),
        port: port.into(),
        start: RouteStart::Next,
        encoding: Encoding::Rgb { order: (1, 0, 2) },
        gamma: 1.,
        brightness: 1.,
        dither: false,
    };
    let mut root = p.settings().unwrap().clone();
    root.routes = vec![route("two", 2), route("one", 0)];
    p.objects
        .insert(Id(0), Arc::new(Declaration::Project(root.clone())));
    p.validate().unwrap();
    let routes = p.routes().unwrap();
    assert_eq!(routes[0].pixels, [3, 2]);
    assert_eq!((routes[0].channel, routes[1].channel), (6, 0));
    root.routes[0].start = RouteStart::Channel { channel: 5 };
    p.objects
        .insert(Id(0), Arc::new(Declaration::Project(root)));
    assert!(p.validate().is_err());
}

#[test]
fn authoring_keeps_full_unordered_mark_labels_but_checks_their_end() {
    let mut p = project();
    let mut s = sequence();
    let times = vec![
        MarkTime(Duration(2000), Duration(0), Some("line".repeat(50))),
        MarkTime(Duration(1000), Duration(2000), None),
    ];
    s.marks.push(MarkCollection {
        name: name("lyrics"),
        description: None,
        color: [1; 3],
        times: times.clone(),
    });
    admit(&mut p, Declaration::Sequence(s.clone())).unwrap();
    let Declaration::Sequence(loaded) = p.get(Id(3)).unwrap() else {
        panic!()
    };
    assert_eq!(loaded.marks[0].times, times);
    s.marks[0].times[1].1 = s.duration;
    assert!(admit(&mut p, Declaration::Sequence(s)).is_err());
}
