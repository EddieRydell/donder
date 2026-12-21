use super::*;
use crate::Workspace;
use crate::dto::{GuiEdit, GuiField, GuiMember, GuiSite, GuiValue};
use donder_project_io::{ROOT, create, load, load_documents};

#[test]
fn new_shows_use_owned_documents_and_clipboard_marks_survive_rename_and_reload() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("lights");
    create(&dir, [1, 2, 3]).unwrap();
    let mut s = load(&dir).unwrap();
    let first = project(&s).unwrap();
    assert_eq!(first.sequences.len(), 1);
    project_edit(
        &mut s,
        ProjectGuiEdit::AddSequence {
            name: first.new_sequence_name.clone(),
            initial_color: "#1100ff".into(),
        },
    )
    .unwrap();
    project_edit(
        &mut s,
        ProjectGuiEdit::AddConsole {
            name: "live".into(),
            initial_color: "#010203".into(),
        },
    )
    .unwrap();
    let owner = s.find(Target::Sequence, &first.new_sequence_name).unwrap();
    let console = s.find(Target::Console, "live").unwrap();
    let Declaration::Console(c) = s.project.get(console).unwrap() else {
        panic!()
    };
    assert_eq!(c.graph.edges[0].to, link(console, MemberRef::Root));
    assert_eq!(c.layers[0].color, [1, 2, 3]);
    s.apply(&[Edit::Insert {
        owner,
        index: None,
        item: Item::Marks(d::MarkCollection {
            name: d::Name("beats".into()),
            description: None,
            color: [10, 20, 30],
            times: vec![d::MarkTime(
                d::Duration(2000),
                d::Duration(1000),
                Some("beat".into()),
            )],
        }),
    }])
    .unwrap();
    let copy = s
        .export_clipboard(owner, &[], &[("beats".into(), 0)])
        .unwrap();
    s.paste_clipboard(owner, &copy, d::Duration(5000), &[])
        .unwrap();
    s.rename(owner, "evening".into()).unwrap();
    assert_eq!(
        s.find_address("sequences/evening.data.donder", "evening"),
        Some(owner)
    );
    s.save().unwrap();
    let mut reopened = load(&dir).unwrap();
    let p = project(&reopened).unwrap();
    assert_eq!((p.sequences.len(), p.consoles.len()), (2, 1));
    let id = reopened.find(Target::Sequence, "evening").unwrap();
    reopened.demand(id).unwrap();
    let Declaration::Sequence(seq) = reopened.project.get(id).unwrap() else {
        panic!()
    };
    assert_eq!(seq.layers[0].color, [17, 0, 255]);
    assert_eq!(
        seq.graph.edges[0].from,
        link(id, MemberRef::Layer("default".into()))
    );
    assert_eq!(
        seq.marks[0].times[1],
        d::MarkTime(d::Duration(5000), d::Duration(1000), Some("beat".into()))
    );
}

fn session() -> ProjectSession {
    load_documents(&BTreeMap::from([(ROOT.into(),r#"
        Project show { format: 10, description: none, layout: plan, routes: [] }
        Layout plan { description: none, root: [row], items: [
          Group { name: row, description: none, members: [lamp] },
          Fixture { name: lamp, description: none, definition: line, transform: Transform { position: (0m, 0m, 0m), rotation: (0,0,0), scale: (1,1,1) } }
        ] }
        FixtureDefinition line { description: none, shapes: [
          Shape { name: wire, diameter: 0.02m, reverse: false, transform: Transform { position: (0m, 0m, 0m), rotation: (0,0,0), scale: (1,1,1) }, geometry: Line { length: 1, count: 3 } }
        ] }
    "#.into())])).unwrap()
}

fn refused(w: &Workspace, edit: GuiEdit) -> GuiSite {
    let batch = [edit];
    let revision = w.revision().to_owned();
    let error = w
        .gui_edits(&revision, &batch)
        .err()
        .expect("expected edit to fail");
    assert_eq!(w.revision(), revision);
    w.gui_problem(&batch, &error)
        .site
        .expect("specific form field")
}
#[test]
fn draft_problems_address_the_form_row_even_before_an_object_exists() {
    let w = Workspace::new(session());
    let control = |id, name: &str| GuiInputControl {
        id,
        name: name.into(),
        description: None,
        kind: GuiInputControlKind::Button,
        input: GuiControlInput::Key {
            code: "KeyR".into(),
        },
    };
    let site = refused(
        &w,
        GuiEdit::Project {
            edit: ProjectGuiEdit::AddInputDevice {
                name: "remote".into(),
                driver: GuiInputDriver::Keyboard,
                controls: vec![control(8, "one"), control(3, "two")],
            },
        },
    );
    assert_eq!(site.member, Some(GuiMember::Control { id: 3 }));
    assert_eq!(site.field, GuiField::Input);
    let port = |id| SetupControllerPort {
        id,
        name: "1".into(),
        description: None,
        donder: None,
    };
    let create = |destination: &str| GuiEdit::Project {
        edit: ProjectGuiEdit::AddController {
            name: "desk".into(),
            config: SetupControllerConfig::ArtNet {
                bind_address: "0.0.0.0:6454".into(),
                destination: destination.into(),
                broadcast: true,
                universes: SetupUniverses {
                    start: 0,
                    count: 2,
                    channels: 512,
                },
                fseq_channel: None,
            },
            ports: vec![port(7), port(4)],
        },
    };
    let site = refused(&w, create("127.0.0.1:6454"));
    assert_eq!(site.member, Some(GuiMember::Port { id: 4 }));
    assert_eq!(site.field, GuiField::Name);
    let site = refused(&w, create("missing-port"));
    assert_eq!(site.member, None);
    assert_eq!(site.field, GuiField::Destination);
    assert!(w.session().find(Target::Controller, "desk").is_none());
}

#[test]
fn rejected_route_fields_preserve_identity_and_leave_the_patch_unchanged() {
    let mut s = session();
    project_edit(
        &mut s,
        ProjectGuiEdit::AddController {
            name: "porch".into(),
            config: SetupControllerConfig::Donder {
                device: "0123456789ab".into(),
            },
            ports: vec![SetupControllerPort {
                id: 1,
                name: "A".into(),
                description: None,
                donder: Some(SetupDonderOutput {
                    output: 1,
                    slot_count: 12,
                }),
            }],
        },
    )
    .unwrap();
    let output = patch(&s).unwrap().controllers.remove(0);
    let mut route = GuiPixelRoute {
        id: 43,
        fixture: 2,
        controller: output.source_ref,
        port: 1,
        start: GuiRouteStart::Next,
        pixels: None,
        encoding: GuiRouteEncoding::Rgb { order: [0, 1, 2] },
        reverse: false,
        gamma: 0.,
        brightness: 1.,
        dither: false,
    };
    let root = s.project.root;
    let mut w = Workspace::new(s);
    w.set_focus(crate::Focus {
        object: Some(root),
        ..Default::default()
    })
    .unwrap();
    let check = |r: &GuiPixelRoute, field| {
        let edit = GuiEdit::Put {
            sites: vec![GuiSite {
                member: None,
                object: None,
                field: GuiField::Whole,
            }],
            value: GuiValue::Routes {
                routes: vec![r.clone()],
            },
        };
        let site = refused(&w, edit);
        assert_eq!(site.member, Some(GuiMember::Route { id: 43 }));
        assert_eq!(site.field, field);
    };
    check(&route, GuiField::Gamma);
    route.gamma = 1.;
    route.pixels = Some(GuiPixelSpan { start: 2, count: 2 });
    check(&route, GuiField::Pixels);
    route.pixels = None;
    route.start = GuiRouteStart::Channel { channel: 5 };
    check(&route, GuiField::FirstChannel);
    route.port = 0;
    check(&route, GuiField::Port);
    assert!(patch(w.session()).unwrap().routes.is_empty());
}

#[test]
fn changing_protocol_preserves_routes_and_recomputes_channel_labels() {
    let mut s = session();
    let mut port = SetupControllerPort {
        id: 1,
        name: "roof".into(),
        description: Some("east".into()),
        donder: Some(SetupDonderOutput {
            output: 4,
            slot_count: 8,
        }),
    };
    project_edit(
        &mut s,
        ProjectGuiEdit::AddController {
            name: "stage".into(),
            config: SetupControllerConfig::Donder {
                device: "abcdef012345".into(),
            },
            ports: vec![port.clone()],
        },
    )
    .unwrap();
    let id = s.find(Target::Controller, "stage").unwrap();
    s.apply(&[Edit::Describe(Site::object(id), Some("outdoors".into()))])
        .unwrap();
    let view = controller(&s, id).unwrap();
    assert_eq!(view.controller.ports, [port.clone()]);
    let route = GuiPixelRoute {
        id: 1,
        fixture: 2,
        pixels: None,
        reverse: false,
        controller: view.controller.source_ref,
        port: 1,
        start: GuiRouteStart::Next,
        encoding: GuiRouteEncoding::Channels {
            colors: vec!["#ff0000".into(), "#0000ff".into()],
        },
        gamma: 1.0,
        brightness: 1.0,
        dither: false,
    };
    patch_edit(&mut s, vec![route.clone()]).unwrap();
    assert_eq!(
        patch(&s).unwrap().placements[0].place,
        RoutePlace::Port {
            port: "roof".into(),
            first: 1,
            last: 6
        }
    );
    port.donder = None;
    let config = SetupControllerConfig::ArtNet {
        bind_address: "0.0.0.0:6454".into(),
        destination: "255.255.255.255:6454".into(),
        broadcast: true,
        universes: SetupUniverses {
            start: 0,
            count: 1,
            channels: 12,
        },
        fseq_channel: None,
    };
    controller_edit(&mut s, id, config.clone(), vec![port]).unwrap();
    let view = controller(&s, id).unwrap();
    assert_eq!(view.description.as_deref(), Some("outdoors"));
    assert_eq!(view.controller.config, config);
    let doc = patch(&s).unwrap();
    assert_eq!(doc.routes, [route]);
    assert_eq!(
        doc.placements[0].place,
        RoutePlace::Universes {
            first_universe: 0,
            first_channel: 1,
            last_universe: 0,
            last_channel: 6
        }
    );
}

#[test]
fn renamed_axis_rewrites_console_events_and_deleting_it_needs_approval() {
    let mut s = session();
    let mut control = GuiInputControl {
        id: 1,
        name: "slider".into(),
        description: None,
        kind: GuiInputControlKind::Axis,
        input: GuiControlInput::AddressRange {
            path: "/slider".into(),
            argument: 1,
            low: -5.,
            high: 5.,
        },
    };
    let driver = GuiInputDriver::Osc { port: 9000 };
    project_edit(
        &mut s,
        ProjectGuiEdit::AddInputDevice {
            name: "remote".into(),
            driver: driver.clone(),
            controls: vec![control.clone()],
        },
    )
    .unwrap();
    project_edit(
        &mut s,
        ProjectGuiEdit::AddConsole {
            name: "desk".into(),
            initial_color: "#010101".into(),
        },
    )
    .unwrap();
    let id = s.find(Target::InputDevice, "remote").unwrap();
    let owner = s.find(Target::Console, "desk").unwrap();
    s.apply(&[Edit::Insert {
        owner,
        index: None,
        item: Item::Event(d::On {
            happening: d::Happening::Move,
            control: link(id, MemberRef::Name("slider".into())),
            actions: vec![],
        }),
    }])
    .unwrap();
    control.name = "fader".into();
    input_device_edit(&mut s, id, driver.clone(), vec![control.clone()]).unwrap();
    assert_eq!(input_device(&s, id).unwrap().device.controls, [control]);
    let Declaration::Console(c) = s.project.get(owner).unwrap() else {
        panic!()
    };
    assert_eq!(c.events[0].control.name(), Some("fader"));
    let changes = input_device_edit(&mut s, id, driver, vec![]).unwrap();
    assert!(changes.needs_approval());
    assert_eq!(
        changes.repairs[0].site,
        Site::member(owner, Member::Event(0))
    );
}

#[test]
fn route_placement_follows_physical_port_across_swap_reorder_and_delete() {
    let mut s = session();
    let config = SetupControllerConfig::E131 {
        sender_name: "Test".into(),
        bind_address: "0.0.0.0".into(),
        priority: 100,
        destination: None,
        universes: SetupUniverses {
            start: 50,
            count: 2,
            channels: 6,
        },
        fseq_channel: Some(7),
    };
    let port = |id, name: &str| SetupControllerPort {
        id,
        name: name.into(),
        description: Some("wire".into()),
        donder: None,
    };
    project_edit(
        &mut s,
        ProjectGuiEdit::AddController {
            name: "front".into(),
            config: config.clone(),
            ports: vec![port(1, "a"), port(2, "b")],
        },
    )
    .unwrap();
    let id = s.find(Target::Controller, "front").unwrap();
    let view = controller(&s, id).unwrap().controller;
    assert_eq!(view.config, config);
    let route = GuiPixelRoute {
        id: 1,
        fixture: 2,
        pixels: Some(GuiPixelSpan { start: 1, count: 2 }),
        reverse: true,
        controller: view.source_ref,
        port: 1,
        start: GuiRouteStart::Channel { channel: 4 },
        encoding: GuiRouteEncoding::Rgb { order: [1, 0, 2] },
        gamma: 2.2,
        brightness: 0.5,
        dither: true,
    };
    patch_edit(&mut s, vec![route.clone()]).unwrap();
    let outputs = patch(&s).unwrap();
    assert_eq!(outputs.routes, [route]);
    assert_eq!(
        outputs.placements[0].place,
        RoutePlace::Universes {
            first_universe: 50,
            first_channel: 5,
            last_universe: 51,
            last_channel: 4
        }
    );
    controller_edit(&mut s, id, config.clone(), vec![port(2, "a"), port(1, "b")]).unwrap();
    assert_eq!(s.project.settings().unwrap().routes[0].port, "b");
    assert_eq!(patch(&s).unwrap().routes[0].port, 2);
    let mut w = Workspace::new(s);
    let remove = |s: &mut ProjectSession, _: &mut crate::Focus| {
        controller_edit(s, id, config.clone(), vec![port(1, "a")])
    };
    let proposal = w.propose(w.revision(), remove).unwrap();
    assert_eq!(proposal.repairs().len(), 1);
    assert!(w.accept(proposal, false).is_err());
    assert_eq!(patch(w.session()).unwrap().routes.len(), 1);
    w.accept(w.propose(w.revision(), remove).unwrap(), true)
        .unwrap();
    assert!(patch(w.session()).unwrap().routes.is_empty());
    w.undo().unwrap();
    assert_eq!(patch(w.session()).unwrap().routes[0].port, 2);
}

#[test]
fn driver_edits_preserve_control_metadata_and_reject_duplicate_midi_ranges() {
    let mut s = session();
    let mut control = GuiInputControl {
        id: 1,
        name: "tap".into(),
        description: Some("cue".into()),
        kind: GuiInputControlKind::Button,
        input: GuiControlInput::Key {
            code: "KeyQ".into(),
        },
    };
    project_edit(
        &mut s,
        ProjectGuiEdit::AddInputDevice {
            name: "keyboard".into(),
            driver: GuiInputDriver::Keyboard,
            controls: vec![control.clone()],
        },
    )
    .unwrap();
    let id = s.find(Target::InputDevice, "keyboard").unwrap();
    let view = input_device(&s, id).unwrap();
    assert!(view.key_codes.contains(&"KeyQ".to_owned()));
    assert_eq!(view.device.controls[0], control);
    control.input = GuiControlInput::Notes {
        low: 40,
        high: 52,
        channel: None,
    };
    control.name = "piano".into();
    let midi = GuiInputDriver::Midi {
        port: Some("keys".into()),
    };
    input_device_edit(&mut s, id, midi.clone(), vec![control.clone()]).unwrap();
    assert_eq!(project(&s).unwrap().input_devices[0].controls[0], control);
    let mut other = control.clone();
    other.id = 2;
    other.name = "upper".into();
    other.input = GuiControlInput::Notes {
        low: 52,
        high: 65,
        channel: Some(1),
    };
    let w = Workspace::new(s);
    assert!(
        w.propose(w.revision(), |s, _| input_device_edit(
            s,
            id,
            midi,
            vec![control, other]
        ))
        .is_err()
    );
    assert_eq!(
        input_device(w.session(), id).unwrap().device.controls.len(),
        1
    );
}
