//! Scripts cross the public frontend boundary as checked library roots.
//! Import into an interleaved layout so scans cross strips and reset by fixture.
use crate::{Compiler, Rule, Target};
use donder_ir::{Builder, Op, Pixel, Show};
use donder_runtime::Player;
use donder_values::{Number, Tick};

#[track_caller]
fn compare(script: &str) {
    let library = donder_frontend::check(script).unwrap();
    let mut b = Builder::new(
        (0..37)
            .map(|p| Pixel {
                fixture: p % 2,
                local: p / 2,
                along: p / 2,
                strand: 0,
                position: [Number::new(p as f32); 3],
            })
            .collect(),
    )
    .unwrap();
    let roots = b.import(&library.ir).unwrap();
    let mut entries = Vec::new();
    for d in library.definitions {
        let args = b.add(Op::Tuple, entries).unwrap();
        entries = vec![b.add(Op::Apply, [roots[d.root], args]).unwrap()];
    }
    let show = Show {
        duration: Tick(1_000_000),
        rate: 50.try_into().unwrap(),
        outputs: vec![],
        routes: vec![],
        always: vec![],
        transitions: vec![],
    };
    let root = b.add(Op::Show(show), entries).unwrap();
    let program = b.finish(root).unwrap();
    let mut compiler = Compiler::default();
    let direct = compiler
        .run(&program, Target::DESKTOP, &Rule::DIRECT, false)
        .unwrap();
    let optimized = compiler.compile(&program, &Target::DESKTOP).unwrap();
    for image in [direct, optimized] {
        let mut player = Player::new(image).unwrap();
        for tick in [0, 19999, 20000, 500001, 123456, 0].map(Tick) {
            let frame = player.render(tick);
            assert_eq!(frame.output.iter().count(), 37);
            for (pixel, color) in frame.output.iter().enumerate() {
                let expected = donder_reference::observe(&program, &[], tick, pixel).unwrap();
                assert_eq!(color, expected, "pixel {pixel}, tick {tick:?}");
            }
        }
    }
}

#[test]
fn helper_enum_dispatch_and_guarded_tuple_winners() {
    compare(
        "
        enum Direction { Forward, Backward }
        fn score(i: int, direction: Direction) -> float {
            let center = match direction {
                Forward => pixel.index % 5,
                Backward => 4 - pixel.index % 5,
            };
            time - abs(i - center)
        }
        effect Peaks {
            sample {
                let (best, index) = max for i in 0..5 {
                    guard i != 2;
                    (score(i, Forward), i)
                };
                rgb(best, index, score(index, Backward))
            }
        }
    ",
    );
}

#[test]
fn operator_scans_an_authored_effect_in_fixture_order() {
    for direction in ["forward", "backward"] {
        compare(&format!(
            "
            effect Ramp {{
                sample {{ rgb(pixel.index + 1, time, pixel.x) }}
            }}
            operator Trail {{
                input source;
                sample {{
                    scan {direction} source decay 0.5 as light {{
                        light * (if red(light) > 2 {{ 0.25 }} else {{ 1.0 }})
                    }}
                }}
            }}
        "
        ));
    }
}
