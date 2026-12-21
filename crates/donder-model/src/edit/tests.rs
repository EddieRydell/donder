use super::*;
use crate::validate::tests::{admit, binding, effect, link, name, project, reference, sequence};

fn clips(p: &Project) -> &[Arc<Clip>] {
    let Declaration::Sequence(s) = p.get(Id(3)).unwrap() else {
        panic!()
    };
    &s.clips
}
fn at(m: Member) -> Site {
    Site::member(Id(3), m)
}
fn glow() -> Site {
    at(Member::Clip("glow".into()))
}
fn curve() -> InlineCurve {
    InlineCurve::Curve {
        points: vec![(0., 0.), (1., 1.)],
    }
}

#[test]
fn console_operator_driver_changes_repair_only_the_untouched_side() {
    let mut p = project();
    let mut seq = sequence();
    seq.graph.nodes.push(Node::OperatorNode {
        name: name("wash"),
        operator: link(5),
        params: vec![],
        position: (0., 0.),
    });
    let binding = Binding::NodeParam {
        node: reference(3, "wash"),
        param: name("count"),
    };
    let bound = Bound {
        binding: binding.clone(),
        window: (0., 1.),
    };
    p.objects.insert(
        Id(6),
        Arc::new(Declaration::InputDevice(InputDevice {
            description: None,
            driver: InputDriver::Keyboard,
            controls: vec![InputControl::Button {
                name: name("cue"),
                description: None,
                input: ButtonInput::Key {
                    code: KeyCode::KeyC,
                },
            }],
        })),
    );
    let mut event = On {
        happening: Happening::Press,
        control: reference(6, "cue"),
        actions: vec![],
    };
    let console = Console {
        description: None,
        frame_rate: 60,
        marks: vec![],
        layers: seq.layers,
        graph: seq.graph,
        clips: vec![Arc::new(Clip {
            name: name("drive"),
            description: None,
            target: reference(1, "strip"),
            placement: Placement::Timed {
                start: Duration(0),
                duration: Duration(10000),
            },
            content: ClipContent::Automation {
                curve: curve(),
                bindings: vec![bound.clone()],
            },
        })],
        always: vec![],
        events: vec![event.clone()],
    };
    admit(&mut p, Declaration::Console(console)).unwrap();
    event.actions.push(Action::Set {
        param: binding,
        window: (0., 1.),
    });
    let insert = |item| Edit::Insert {
        owner: Id(3),
        index: None,
        item,
    };
    let set = Edit::Put(at(Member::Event(0)), Item::Event(event.clone()));
    let automate = insert(Item::Binding("drive".into(), bound));
    let action = insert(Item::Action(0, event.actions[0].clone()));
    let remove = Edit::Remove(at(Member::Event(0)));
    assert!(p.clone().apply(&[action.clone(), remove.clone()]).is_err());
    let mut empty = event.clone();
    empty.actions.clear();
    let prepend = Edit::Insert {
        owner: Id(3),
        index: Some(0),
        item: Item::Event(empty.clone()),
    };
    // Inserting earlier in the list moves the prior action to event 1.
    assert!(
        p.clone()
            .apply(&[action.clone(), prepend, Edit::Remove(at(Member::Event(1)))])
            .is_err()
    );
    let mut shifted = p.clone();
    shifted
        .apply(&[insert(Item::Event(event.clone()))])
        .unwrap();
    // After removing event 0, its successor is untouched and can give way.
    let changes = shifted.apply(&[remove, automate.clone()]).unwrap();
    assert_eq!(changes.repairs[0].site, at(Member::Action(0, 0)));
    let mut moved = p.clone();
    moved.apply(&[insert(Item::Event(empty))]).unwrap();
    assert!(
        moved
            .apply(&[
                action,
                Edit::Move(at(Member::Event(0)), 1),
                Edit::Put(
                    at(Member::Action(1, 0)),
                    Item::Action(1, event.actions[0].clone())
                )
            ])
            .is_err()
    );
    for (i, edit) in [set.clone(), insert(Item::Event(event))]
        .into_iter()
        .enumerate()
    {
        let mut candidate = p.clone();
        let plan = candidate.apply(&[edit]).unwrap();
        assert!(plan.needs_approval());
        assert_eq!(plan.repairs.len(), 1);
        assert_eq!(plan.repairs[0].site, at(Member::Binding("drive".into(), 0)));
        assert!(
            candidate
                .clone()
                .apply(&[automate.clone(), set.clone()])
                .is_err()
        );
        let plan = candidate.apply(std::slice::from_ref(&automate)).unwrap();
        assert!(plan.needs_approval());
        assert_eq!(plan.repairs.len(), 1);
        assert_eq!(plan.repairs[0].site, at(Member::Action(i, 0)));
        candidate.validate().unwrap();
    }
}

#[test]
fn replacing_a_parent_cannot_discard_explicit_edits_to_its_children() {
    let p = show();
    let drive = at(Member::Clip("drive".into()));
    let change = Edit::Put(
        at(Member::Binding("drive".into(), 0)),
        Item::Binding(
            "drive".into(),
            Bound {
                binding: binding(),
                window: (0.1, 0.9),
            },
        ),
    );
    let replace = Edit::Put(drive.clone(), Item::Clip((*clips(&p)[1]).clone()));
    assert!(p.clone().apply(&[change.clone(), replace.clone()]).is_err());
    assert!(p.clone().apply(&[replace, change]).is_err());
    let mut p = p;
    let insert = |item| Edit::Insert {
        owner: Id(3),
        index: None,
        item,
    };
    p.apply(&[insert(Item::Marks(MarkCollection {
        name: name("cue"),
        description: None,
        color: [255; 3],
        times: vec![],
    }))])
    .unwrap();
    let put = insert(Item::Mark(
        "cue".into(),
        MarkTime(Duration(1000), Duration(500), None),
    ));
    let group = at(Member::Marks("cue".into()));
    assert!(p.apply(&[put, Edit::Remove(group)]).is_err());
}
fn show() -> Project {
    let mut p = project();
    let mut s = sequence();
    s.clips = vec![
        effect(
            Placement::Timed {
                start: Duration(0),
                duration: Duration(10000),
            },
            vec![],
        ),
        Arc::new(Clip {
            name: name("drive"),
            description: None,
            target: reference(1, "strip"),
            placement: Placement::Timed {
                start: Duration(0),
                duration: Duration(10000),
            },
            content: ClipContent::Automation {
                curve: curve(),
                bindings: vec![Bound {
                    binding: binding(),
                    window: (0., 1.),
                }],
            },
        }),
    ];
    admit(&mut p, Declaration::Sequence(s)).unwrap();
    p
}
#[test]
fn ordering_shares_even_the_moved_clip_with_the_accepted_snapshot() {
    let original = show();
    let mut candidate = original.clone();
    candidate.apply(&[Edit::Move(glow(), 1)]).unwrap();
    assert!(Arc::ptr_eq(&clips(&candidate)[1], &clips(&original)[0]));
    assert!(Arc::ptr_eq(&clips(&candidate)[0], &clips(&original)[1]));
}
#[test]
fn candidate_isolated_and_disjoint_changes_compose() {
    let original = show();
    let mut candidate = original.clone();
    let changes = candidate
        .apply(&[
            Edit::Parameter(glow(), name("count"), Some(Value::Integer(7))),
            Edit::Move(glow(), 1),
            Edit::Describe(glow(), Some("First".into())),
            Edit::Retime {
                site: glow(),
                start: Duration(10000),
                duration: Duration(20000),
                stretch: false,
            },
        ])
        .unwrap();
    assert_eq!(changes.touched, BTreeSet::from([Id(3)]));
    let current = clips(&candidate);
    assert_eq!(current[1].description.as_deref(), Some("First"));
    assert!(
        matches!(&current[1].content,ClipContent::Effect{params,..} if params==&vec![(name("count"),Value::Integer(7))])
    );
    assert!(Arc::ptr_eq(&current[0], &clips(&original)[1]));
    assert!(Arc::ptr_eq(
        &original.objects[&Id(2)],
        &candidate.objects[&Id(2)]
    ));
    assert_eq!(clips(&original)[0].description, None);
    let e = Edit::Describe(glow(), None);
    assert!(candidate.apply(&[e.clone(), e]).is_err());
}
#[test]
fn dangling_bindings_are_forgotten_and_lost_compatibility_needs_approval() {
    let mut p = show();
    let changes = p.apply(&[Edit::Remove(glow())]).unwrap();
    assert!(!changes.needs_approval());
    assert!(
        matches!(&clips(&p)[0].content,ClipContent::Automation{bindings,..} if bindings.is_empty())
    );
    let own = Edit::Parameter(glow(), name("count"), Some(Value::Curve(curve())));
    let mut p = show();
    assert!(
        p.apply(std::slice::from_ref(&own))
            .unwrap()
            .needs_approval()
    );
    let site = at(Member::Binding("drive".into(), 0));
    let explicit = Edit::Put(
        site,
        Item::Binding(
            "drive".into(),
            Bound {
                binding: binding(),
                window: (1., 0.),
            },
        ),
    );
    assert!(show().apply(&[own, explicit]).is_err());
}
#[test]
fn split_only_crops_curves_that_drive_values_over_clip_time() {
    let mut p = project();
    p.objects.insert(
        Id(6),
        Arc::new(Declaration::Curve(Curve {
            description: None,
            points: vec![(0., 0.), (1., 1.)],
        })),
    );
    let definition = p.scripts.get_mut(&Id(4)).unwrap();
    for key in ["lookup", "shape"] {
        definition.parameters.push(crate::Parameter {
            name: name(key),
            description: None,
            ty: crate::Type::Resource(crate::ResourceKind::Curve),
            default: None,
            range: None,
            constraints: vec![],
        });
    }
    let mut seq = sequence();
    seq.clips.push(effect(
        Placement::Timed {
            start: Duration(0),
            duration: Duration(10000),
        },
        vec![
            (name("count"), Value::CurveRef(link(6))),
            (name("lookup"), Value::CurveRef(link(6))),
            (name("shape"), Value::Curve(curve())),
        ],
    ));
    admit(&mut p, Declaration::Sequence(seq)).unwrap();
    p.apply(&[Edit::Split {
        site: glow(),
        at: Duration(2500),
        name: "right".into(),
    }])
    .unwrap();
    let halves = clips(&p);
    for (clip, a, b) in [(&halves[0], 0., 0.25), (&halves[1], 0.25, 1.)] {
        let ClipContent::Effect { params, .. } = &clip.content else {
            panic!()
        };
        assert_eq!(
            params[0].1,
            Value::Curve(InlineCurve::Curve {
                points: vec![(0., a), (1., b)]
            })
        );
        assert_eq!(params[1].1, Value::CurveRef(link(6)));
        assert_eq!(params[2].1, Value::Curve(curve()));
    }
}

#[test]
fn split_on_an_automation_step_preserves_the_incoming_segment_and_hold() {
    for (at_ns, knot) in [(5000, 0.5), (3000, 0.3)] {
        let mut p = show();
        let site = at(Member::Clip("drive".into()));
        let mut clip = (*clips(&p)[1]).clone();
        let ClipContent::Automation { curve, .. } = &mut clip.content else {
            panic!()
        };
        *curve = InlineCurve::Curve {
            points: vec![(0., 0.), (knot, 0.), (knot, 1.), (1., 1.)],
        };
        p.apply(&[Edit::Put(site.clone(), Item::Clip(clip))])
            .unwrap();
        p.apply(&[Edit::Split {
            site,
            at: Duration(at_ns),
            name: "later".into(),
        }])
        .unwrap();
        let points = |i: usize| {
            let ClipContent::Automation {
                curve: InlineCurve::Curve { points },
                ..
            } = &clips(&p)[i].content
            else {
                panic!()
            };
            points
        };
        assert_eq!(points(1), &[(0., 0.), (1., 0.), (1., 1.)]);
        assert_eq!(points(2), &[(0., 1.), (1., 1.)]);
    }
}

#[test]
fn splitting_effect_and_automation_preserves_timing_and_bindings() {
    let mut p = show();
    p.apply(&[
        Edit::Split {
            site: glow(),
            at: Duration(5000),
            name: "right".into(),
        },
        Edit::Split {
            site: at(Member::Clip("drive".into())),
            at: Duration(5000),
            name: "later".into(),
        },
    ])
    .unwrap();
    let c = clips(&p);
    assert_eq!(c.len(), 4);
    for (item, start, end) in [(&c[2], 0., 0.5), (&c[3], 0.5, 1.)] {
        let ClipContent::Automation {
            curve: InlineCurve::Curve { points },
            bindings,
        } = &item.content
        else {
            panic!()
        };
        assert_eq!(points, &[(0., start), (1., end)]);
        assert_eq!(bindings.len(), 2);
        assert!(
            matches!(&bindings[1].binding,Binding::ClipParam{clip,..} if clip.name()==Some("right"))
        );
    }
}
#[test]
fn fixture_rename_updates_implicit_and_explicit_sites_then_removal_cascades() {
    let mut p = show();
    let changes = p
        .apply(&[Edit::Rename(
            Site::member(Id(1), Member::Fixture("strip".into())),
            "line".into(),
        )])
        .unwrap();
    assert_eq!(changes.touched, BTreeSet::from([Id(1), Id(3)]));
    assert_eq!(p.layout().unwrap().root[0], name("line"));
    assert_eq!(clips(&p)[1].target, reference(1, "line"));
    let plan = p.apply(&[Edit::Remove(Site::object(Id(2)))]).unwrap();
    assert!(plan.needs_approval());
    assert!(clips(&p).is_empty());
    assert!(p.layout().unwrap().items.is_empty());
}
#[test]
fn graph_port_and_layer_references_are_typed() {
    let mut p = project();
    let mut s = sequence();
    let layer = Link {
        id: Id(3),
        member: Some(MemberRef::Layer("base".into())),
    };
    s.graph.nodes.extend([
        Node::LayerNode {
            layer: reference(3, "base"),
            position: (0., 0.),
        },
        Node::OperatorNode {
            name: name("base"),
            operator: link(5),
            params: vec![],
            position: (0., 0.),
        },
    ]);
    s.graph.edges.push(Edge {
        from: layer.clone(),
        to: Link {
            id: Id(3),
            member: Some(MemberRef::Port("base".into(), "image".into())),
        },
    });
    admit(&mut p, Declaration::Sequence(s)).unwrap();
    p.apply(&[Edit::Rename(
        at(Member::Node(MemberRef::Name("base".into()))),
        "blur".into(),
    )])
    .unwrap();
    assert!(p.references(Id(3)).iter().any(|r| r.link == layer));
    assert!(
        p.references(Id(3))
            .iter()
            .any(|r| r.link.member == Some(MemberRef::Port("blur".into(), "image".into())))
    );
    let plan = p
        .apply(&[Edit::Remove(at(Member::Node(MemberRef::Name(
            "blur".into(),
        ))))])
        .unwrap();
    assert!(!plan.needs_approval());
    assert!(
        !p.references(Id(3))
            .iter()
            .any(|r| r.kind == Target::NodeInput)
    );
}

#[test]
fn controller_port_rename_and_capacity_shrink() {
    let mut p = project();
    let port = DonderPort {
        name: "x".into(),
        description: None,
        output: 1,
        slots: 12,
    };
    p.objects.insert(
        Id(6),
        Arc::new(Declaration::Controller(Controller {
            description: None,
            protocol: Protocol::Donder {
                device: "123abc456def".into(),
                ports: vec![port],
            },
        })),
    );
    let route = Route {
        target: reference(1, "strip"),
        pixels: None,
        reverse: true,
        controller: link(6),
        port: "x".into(),
        start: RouteStart::Next,
        encoding: Encoding::Rgb { order: (0, 1, 2) },
        gamma: 1.,
        brightness: 1.,
        dither: false,
    };
    p.apply(&[Edit::Insert {
        owner: Id(0),
        index: None,
        item: Item::Route(route),
    }])
    .unwrap();
    p.apply(&[Edit::Rename(
        Site::member(Id(6), Member::Port("x".into())),
        "y".into(),
    )])
    .unwrap();
    let site = Site::member(Id(6), Member::Port("y".into()));
    let changes = p
        .apply(&[Edit::Put(
            site,
            Item::DonderPort(DonderPort {
                name: "y".into(),
                description: None,
                output: 1,
                slots: 6,
            }),
        )])
        .unwrap();
    assert!(changes.needs_approval());
    assert_eq!(p.settings().unwrap().routes[0].port, "y");
    assert_eq!(p.routes().unwrap()[0].pixels, vec![1, 0]);
}
