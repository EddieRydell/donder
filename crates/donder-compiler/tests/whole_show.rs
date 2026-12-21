//! Compare the checked show directly with the player at arbitrary
//! microsecond queries. Recorded acceptance cases have their own suite.
use donder_compiler::{Compiler, Target};
use donder_model::{Selection, data::Target as Kind};
use donder_project_io::load;
use donder_runtime::Player;
use donder_values::Tick;

fn check(project: &str, name: &str, kind: Kind) {
    // Keep the two large house projects from competing for memory.
    static HOUSE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = (project == "rydell_house").then(|| {
        HOUSE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    });
    let mut session = load(format!("../../examples/{project}")).unwrap();
    let id = session.find(kind, name).unwrap();
    let built = session.program_unprepared(id, &Selection::All).unwrap();
    let program = &built.program;
    let count = program.definitions().pixels().len();
    eprintln!("{name}: {} clips, {count} pixels", built.clips.len());
    let mut compiler = Compiler::default();
    let image = compiler.compile(program, &Target::DESKTOP).unwrap();
    eprintln!("{name}: {:?}", image.layout());
    let mut player = Player::new(image).unwrap();
    for tick in [0, 123456, 1_000_001, 12_567_891, 69_500_001, 1_000_001, 0].map(Tick) {
        let frame = player.render(tick);
        assert_eq!(frame.output.iter().count(), count);
        for i in [0, count / 2, count - 1] {
            let expected = donder_reference::observe(program, &[], tick, i).unwrap();
            let color = frame.output.iter().nth(i).unwrap();
            for (channel, (a, b)) in color.0.into_iter().zip(expected.0).enumerate() {
                assert!(
                    match (a.get(), b.get()) {
                        (None, None) => true,
                        (Some(x), Some(y)) => (x - y).abs() <= 1. / 255. + 1e-5 * y.abs(),
                        _ => false,
                    },
                    "{name} {tick:?} pixel {i}, channel {channel}: player {a:?} reference {b:?}"
                );
            }
        }
    }
}
#[test]
fn layer_test() {
    check("starter", "layer_test", Kind::Sequence)
}
#[test]
fn jam() {
    check("starter", "jam", Kind::Console)
}
#[test]
fn hero() {
    check("stanford_room", "hero", Kind::Sequence)
}
#[test]
fn ding_dong() {
    check("rydell_house", "ding_dong_2026", Kind::Sequence)
}
#[test]
fn fireflies() {
    check("rydell_house", "fireflies_2026", Kind::Sequence)
}
