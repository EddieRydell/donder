//! Sharing a search result for identical effect arguments must preserve each
//! invocation's own observations and every independently addressable clip.
use crate::{Compiler, Rule, Target};
use donder_ir::{
    Builder, ClipId, Clock, Domain, Literal, Mark, Observation, Op, Pixel, Program, Resource,
    Scope, Show,
};
use donder_machine::{Instruction, Origin, Read};
use donder_runtime::Player;
use donder_values::{Color, Number, Primitive, Scalar, Tick};

const BASE: u32 = 60_608_932;
const CLIPS: usize = 32;
const DURATION: Tick = Tick(31_250);
const MARK: u32 = BASE + 750_000;
const PIXELS: usize = 4;

fn start(i: usize) -> Tick {
    // The last two clips are distinct instances with identical windows.
    Tick(BASE + 20_000 * i.min(CLIPS - 2) as u32)
}
fn masked(i: usize) -> bool {
    !i.is_multiple_of(3) || i >= CLIPS - 2
}

fn program(dynamic_gate: bool) -> (Program, Vec<ClipId>) {
    let mut b = Builder::new(
        (0..PIXELS as u32)
            .map(|local| Pixel {
                fixture: 0,
                local,
                position: [Number::ZERO; 3],
                strand: 0,
                along: local,
            })
            .collect(),
    )
    .unwrap();
    let all = b.target(vec![vec![0, 1, 2, 3]]).unwrap();
    let subset = b.target(vec![vec![0, 2]]).unwrap();
    let marks = [BASE, BASE + 250_000, MARK].map(|time| Mark {
        time: Tick(time),
        duration: Tick(0),
        text: String::new(),
    });
    let resource = b.asset(Resource::Marks(marks.into())).unwrap();
    let arg = b.add(Op::Literal(Literal::Resource(resource)), []).unwrap();
    let param = b.binder(b.ty(arg).unwrap().clone()).unwrap();
    let captured = b.add(Op::Var(param), []).unwrap();
    let time = b.add(Op::Observe(Observation::Time), []).unwrap();
    let index = b
        .add(Op::Literal(Literal::Scalar(Scalar::Int(2))), [])
        .unwrap();
    let at = b
        .add(Op::Observe(Observation::MarkAt), [captured, index])
        .unwrap();
    let last = b
        .add(Op::Observe(Observation::MarkLastIndex), [captured, time])
        .unwrap();
    let number = b.add(Op::Prim(Primitive::Float), [last]).unwrap();
    let rgb = b.add(Op::Prim(Primitive::Rgb), [at, time, number]).unwrap();
    let domain = Domain::signal();
    let pixel = b.binder(domain.index_type()).unwrap();
    let signal = b.add(Op::Tabulate(domain, pixel), [rgb]).unwrap();
    let effect = b.add(Op::Lambda(param), [signal]).unwrap();
    let enabled = if dynamic_gate {
        let cutoff = b
            .add(
                Op::Literal(Literal::Scalar(Scalar::Float(Number::new(61.)))),
                [],
            )
            .unwrap();
        b.add(Op::Prim(Primitive::Less), [time, cutoff]).unwrap()
    } else {
        b.add(Op::Literal(Literal::Scalar(Scalar::Bool(true))), [])
            .unwrap()
    };
    let mut clips = vec![enabled];
    let mut ids = Vec::new();
    for i in 0..CLIPS {
        let signal = b.add(Op::Apply, [effect, arg]).unwrap();
        let id = b.clip_id();
        let target = if masked(i) { subset } else { all };
        let clock = Clock::Timed {
            start: start(i),
            duration: DURATION,
        };
        clips.push(
            b.add(Op::Clip(id, target, Scope::WholeTarget, clock), [signal])
                .unwrap(),
        );
        ids.push(id);
    }
    let [first, second] = [clips[1], clips[2]];
    let layer = b.add(Op::Layer, clips).unwrap();
    let root = b
        .add(
            Op::Show(Show {
                duration: Tick(90_000_000),
                rate: 50.try_into().unwrap(),
                outputs: vec![],
                routes: vec![],
                transitions: vec![],
                always: vec![],
            }),
            [layer, first, second],
        )
        .unwrap();
    (b.finish(root).unwrap(), ids)
}

fn expected(t: Tick, pixel: usize, clips: impl Iterator<Item = usize>) -> Color {
    clips
        .filter(|&i| {
            (!masked(i) || pixel.is_multiple_of(2))
                && (start(i).0..start(i).0 + DURATION.0).contains(&t.0)
        })
        .map(|i| {
            Color(
                [
                    (MARK - start(i).0) as f32 / 1_000_000.,
                    (t.0 - start(i).0) as f32 / 1_000_000.,
                    if t.0 >= BASE + 250_000 { 1. } else { 0. },
                ]
                .map(Number::new),
            )
        })
        .fold(Color::BLACK, Color::lighten)
}

#[test]
fn timed_passes_keep_clocks_and_target_masks_across_shared_effects() {
    let (p, ids) = program(false);
    let mut compiler = Compiler::default();
    let direct = compiler
        .run(&p, Target::DESKTOP, &Rule::DIRECT, false)
        .unwrap();
    assert!(
        !direct
            .instructions()
            .any(|op| matches!(op, Instruction::BeginClip(..)))
    );
    let batched = compiler.compile(&p, &Target::DESKTOP).unwrap();
    let gates: Vec<_> = batched
        .instructions()
        .filter_map(|op| match op {
            Instruction::BeginClip(t, d, column) => Some((t, d, column.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(
        gates,
        (0..CLIPS)
            .map(|i| (start(i), DURATION, masked(i)))
            .collect::<Vec<_>>()
    );
    let clocks: Vec<_> = compiler
        .evidence()
        .steps
        .iter()
        .filter_map(|s| {
            if let Some(Instruction::Inspect(q)) = s.instruction
                && q.operation == Read::MarkAt
            {
                Some((s.scope.clip, q.origin))
            } else {
                None
            }
        })
        .collect();
    let expected_clocks: Vec<_> = (0..CLIPS)
        .chain([0, 1])
        .map(|i| (Some(ids[i]), Origin::Timed(start(i), DURATION)))
        .collect();
    assert_eq!(clocks, expected_clocks);
    let mut players = [direct, batched].map(|image| Player::new(image).unwrap());
    let times = (0..CLIPS)
        .flat_map(|i| {
            let s = start(i).0;
            [s - 1, s, s + DURATION.0 - 1, s + DURATION.0]
        })
        .chain([BASE + 249_999, BASE + 250_000, BASE]);
    for t in times.map(Tick) {
        let wanted = |pixel| expected(t, pixel, 0..CLIPS);
        for pixel in 0..PIXELS {
            assert_eq!(
                donder_reference::observe(&p, &[], t, pixel).unwrap(),
                wanted(pixel)
            );
        }
        for player in &mut players {
            assert!(
                player.render(t).output.iter().eq((0..PIXELS).map(wanted)),
                "render at {t:?}"
            );
            for entry in 0..2 {
                let sample = player.sample(entry, t).unwrap();
                let clip = (0..PIXELS).map(|pixel| expected(t, pixel, [entry].into_iter()));
                assert!(sample.iter().eq(clip), "retained clip {entry} at {t:?}");
            }
        }
    }
}

#[test]
fn runtime_layer_guard_cannot_be_erased_by_timed_passes() {
    let (p, _) = program(true);
    let image = Compiler::default().compile(&p, &Target::DESKTOP).unwrap();
    assert!(
        !image
            .instructions()
            .any(|op| matches!(op, Instruction::BeginClip(..)))
    );
    let mut player = Player::new(image).unwrap();
    for t in [Tick(60_999_900), Tick(61_000_000), Tick(61_000_100)] {
        let wanted = if t.0 < 61_000_000 {
            expected(t, 0, 0..CLIPS)
        } else {
            Color::BLACK
        };
        assert_eq!(donder_reference::observe(&p, &[], t, 0).unwrap(), wanted);
        assert_eq!(player.render(t).output.get(0), Some(wanted));
    }
}
