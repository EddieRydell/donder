use super::commands::OutputTestTarget;
use super::*;
use donder_output::{Pattern, TestTarget};

fn project() -> ProjectSession {
    donder_project_io::load_documents(&BTreeMap::from([(donder_project_io::ROOT.into(),r#"
        Project show { format: 10, description: none, layout: plan, routes: [
            Route { target: lamp, pixels: PixelSpan { start: 0, count: 2 }, reverse: false, controller: lamp, port: "A", start: Next, encoding: Rgb { order: (0,1,2) }, gamma: 1, brightness: 1, dither: false },
            Route { target: lamp, pixels: PixelSpan { start: 2, count: 1 }, reverse: true, controller: lamp, port: "A", start: Next, encoding: Rgb { order: (0,1,2) }, gamma: 1, brightness: 1, dither: false },
        ] }
        Controller lamp { description: none, protocol: ArtNet { bind_address: "0.0.0.0:6454", destination: "127.0.0.1:6454", mode: Unicast, start_universe: 1, universes: 1, channels: 12, fseq_channel: none, ports: [Port {name:"A", description:none}] } }
        Layout plan { description: none, root: [lamp], items: [
          Fixture { name: lamp, description: none, definition: line, transform: Transform { position: (0m, 0m, 0m), rotation: (0,0,0), scale: (1,1,1) } }
        ] }
        FixtureDefinition line { description: none, shapes: [
          Shape { name: wire, diameter: 0.02m, reverse: false, transform: Transform { position: (0m, 0m, 0m), rotation: (0,0,0), scale: (1,1,1) }, geometry: Line { length: 1, count: 3 } }
        ] }
        InputDevice keyboard {
            description: none, driver: Keyboard, controls: [
              Button { name: free, description: none, input: Key { code: KeyA } },
              Button { name: beat, description: none, input: Key { code: KeyB } },
            ]
        }
        Console concert {
            description: none, frame_rate: 40,
            marks: [MarkCollection { name: taps, description: none, color: #ffffff, times: [] }],
            layers: [Layer {name: main, description: none, color: #ffffff, enabled: true}],
            clips: [], always: [], events: [
              On { happening: Press, control: keyboard.beat, actions: [Mark { into: taps }] }
            ],
            graph: Graph {
              nodes: [LayerNode { layer: main, position: (0,0) }, RootNode { position: (100,0) }],
              edges: [Edge { from: layers.main, to: root }]
            }
        }
    "#.into())])).unwrap()
}

#[test]
fn console_claims_only_referenced_keys_and_replays_the_prefix_with_output_off() {
    let session = Arc::new(project());
    let id = session
        .find(donder_model::data::Target::Console, "concert")
        .unwrap();
    let prepared = crate::prepare(session, id).unwrap();
    let mut live = Live::default();
    live.start(id);
    live.sync(&prepared).unwrap();
    let generation = live.generation;
    assert_eq!(live.performance.as_ref().unwrap().keys(), ["KeyB"]);
    live.key("KeyA", true);
    live.key("KeyB", true);
    live.key("KeyB", true);
    live.tick(None).unwrap();
    assert_eq!(live.events().len(), 1);
    live.sync(&prepared).unwrap();
    assert_eq!(live.generation, generation);
    assert_eq!(live.engine.as_ref().unwrap().applied, 1);
    live.release();
    live.tick(None).unwrap();
    assert_eq!(live.engine.as_ref().unwrap().applied, 2);
    assert!(live.streams.is_none());
    live.switch_to(id);
    assert!(live.ready());
    live.switch_to(Id(id.0 + 1));
    assert!(!live.ready());
}
#[test]
fn tests_resolve_without_sockets_even_when_controller_and_fixture_names_match() {
    let s = project();
    let id = s
        .find(donder_model::data::Target::Controller, "lamp")
        .unwrap();
    let layout = s.project.settings().unwrap().layout.id;
    let raw = OutputTestTarget::Channels {
        start_channel: 4,
        channel_count: 8,
    }
    .resolve(&s, id)
    .unwrap();
    assert_eq!(raw, TestTarget::ControllerChannels(id, 4..12));
    let item = OutputTestTarget::LayoutItem { item: 1 }
        .resolve(&s, layout)
        .unwrap();
    assert_eq!(item, TestTarget::LayoutItem("lamp".into()));
    let route = OutputTestTarget::Route { route: 2 }
        .resolve(&s, s.project.root)
        .unwrap();
    assert_eq!(route, TestTarget::Route(1));
    for target in [raw, item, route] {
        Test::new(&s.project, Pattern::Chase, &[(target, true)]).unwrap();
    }
    assert!(
        Test::new(
            &s.project,
            Pattern::Order,
            &[(TestTarget::ControllerChannels(id, 3..13), false)]
        )
        .is_err()
    );
    assert!(
        OutputTestTarget::Route { route: 1 }
            .resolve(&s, id)
            .is_err()
    );
}
#[test]
fn cancellation_and_reset_drop_waiters_and_keep_output_opt_in() {
    fn assert_send<T: Send>() {}
    assert_send::<Live>();
    let mut live = Live::default();
    let rx = live.sources.learn(1, Driver::Osc { port: 1234 });
    live.sources.cancel(2);
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    live.sources.cancel(1);
    assert!(matches!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    let learning = live.sources.learn(3, Driver::Osc { port: 1234 });
    live.start(Id(1));
    assert!(matches!(
        learning.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    ));
    assert!(!live.active());
    live.enable(true);
    let start = live.epoch();
    let generation = live.generation;
    live.reset();
    assert_ne!(live.epoch(), start);
    assert_ne!(live.generation, generation);
    assert!(!live.active());
    assert!(live.performing().is_none());
    assert!(live.events().is_empty());
}

#[test]
fn controller_failure_publishes_once_and_clears_when_disarmed() {
    let mut live = Live::default();
    live.enable(true);
    let report = || donder_output::Failure {
        output: Output {
            controller: Id(4),
            port: 0,
        },
        error: std::io::Error::other("Interface unavailable"),
    };
    live.record(vec![report()]);
    assert!(live.take_changed());
    live.record(vec![report()]);
    assert!(!live.take_changed());
    let status = live.snapshot();
    assert!(matches!(status.state, LiveOutputState::Error));
    assert_eq!(
        status.controllers[0].last_error.as_deref(),
        Some("Controller 4: Interface unavailable")
    );
    live.enable(false);
    assert!(live.snapshot().controllers.is_empty());
}
