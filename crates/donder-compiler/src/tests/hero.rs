//! Capacity gate for the actual Stanford Room controller wiring.
use crate::{Compiler, Target};
use donder_ir::Op;
use donder_model::{Output, Selection, data::Target as Object};
use donder_runtime::Player;
use donder_values::Tick;
use std::path::Path;

#[test]
fn stanford_hero_fits_classic_region() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/stanford_room");
    let mut session = donder_project_io::load(dir).unwrap();
    let show = session.find(Object::Sequence, "hero").unwrap();
    let controller = session.find(Object::Controller, "dig_quad").unwrap();
    let ports = vec![Output {
        controller,
        port: 0,
    }];
    let selected = Selection::Ports(ports.clone());
    let built = session.program_unprepared(show, &selected).unwrap();
    assert_eq!(built.outputs, ports);
    assert_eq!(built.clips.len(), 43);
    let full = session.program_unprepared(show, &Selection::All).unwrap();
    let output = full.outputs.iter().position(|p| p == &ports[0]).unwrap();
    let Op::Show(spec) = &full
        .program
        .definitions()
        .term(full.program.root())
        .unwrap()
        .op
    else {
        panic!()
    };
    let length = spec.duration.0;
    let mut desktop = Player::new(
        Compiler::default()
            .compile(&full.program, &Target::DESKTOP)
            .unwrap(),
    )
    .unwrap();
    for target in [Target::DESKTOP, Target::ESP32] {
        let mut compiler = Compiler::default();
        let image = compiler.compile(&built.program, &target);
        let e = compiler.evidence();
        let image = image.unwrap();
        let layout = image.layout();
        eprintln!(
            "hero {:?}: {} image bytes + {} workspace bytes = {} bytes",
            target.profile,
            layout.image_bytes(),
            layout.workspace_bytes(),
            layout.required()
        );
        assert_eq!(e.emissions, 1);
        assert_eq!(e.layout, Some(layout));
        assert_eq!(
            layout.required(),
            layout.image_bytes() + layout.workspace_bytes()
        );
        if matches!(target.profile, crate::Profile::ClassicEsp32) {
            layout.check_classic().unwrap();
            assert!(layout.required() <= 65_536);
            eprintln!("hero ClassicEsp32 {:?}", layout.parts());
            // Project the full desktop render at every sequence capture tick,
            // including the adjacent-microsecond pair and the reverse seek.
            let mut controller = Player::new(image).unwrap();
            let ticks = (0..32).map(|i| (u64::from(length) * i / 32) as u32).chain([
                length - 1,
                0,
                123_456,
                1_000_000,
                1_000_001,
                0,
            ]);
            for tick in ticks.map(Tick) {
                let frame = desktop.render(tick);
                let port = frame.ports().nth(output).unwrap();
                let selected = controller.render(tick);
                assert!(
                    selected.ports().flatten().eq(port),
                    "projected hero port at {tick:?}"
                );
            }
        }
    }
}
