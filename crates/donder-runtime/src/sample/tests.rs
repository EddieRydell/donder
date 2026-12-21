use crate::{Event, Player};
use donder_machine::{
    CONTROL_WORDS, Command, Edge, Encoder, Instruction as I, Kernel, LayoutBuilder, Origin, Pack,
    Query,
    Read::{self, CurveAt, CurveFirstCrossing, CurveIntegral, CurveLastCrossing},
    Setup, Source, Width,
};
use donder_values::{Kind, Number, Primitive, Scalar, Tick};

const AXIS: u32 = CONTROL_WORDS;
const VOICE: u32 = 2 * CONTROL_WORDS;
const PLAYED: Origin = Origin::Played(VOICE);
const TIMED: Origin = Origin::Timed(Tick(1_000_000), Tick(12_000_000));

#[derive(Clone, Copy)]
enum Curve {
    Static,
    Timeline,
    Axis,
    Velocity,
    PitchClass,
}

impl Curve {
    fn pack(self, pack: &mut Pack<'_>) {
        let points = [
            (Number::ZERO, Number::ZERO),
            (Number::new(0.5), Number::new(1.)),
            (Number::new(1.), Number::ZERO),
        ];
        match self {
            Self::Static => pack.curve(&points).unwrap(),
            Self::Timeline => pack
                .timeline_curve(Tick(4_000_000), Tick(4_000_000), &points)
                .unwrap(),
            Self::Axis => {}
            Self::Velocity => pack.played_curve(false, 2., -2.).unwrap(),
            Self::PitchClass => pack.played_curve(true, 0., 1.).unwrap(),
        }
    }

    // Measure, encode, admit and execute a real image. The red component
    // preserves missing values, negative crossings and the sign of zero.
    fn read(
        self,
        origin: Origin,
        time: Tick,
        operation: Read,
        x: f32,
        before: Option<f32>,
    ) -> Number {
        let mut size = Pack::default();
        self.pack(&mut size);
        let source = if matches!(self, Self::Axis) {
            Source::Axis(AXIS)
        } else {
            Source::Data {
                offset: 0,
                words: size.words(),
            }
        };
        let mut ops = alloc::vec![
            I::Setup(Setup::Control { slot: 0, id: 1 }),
            I::Setup(Setup::Control { slot: AXIS, id: 2 }),
            I::Setup(Setup::Pool {
                slot: VOICE,
                copies: 1
            }),
            I::Setup(Setup::On {
                source: 0,
                target: AXIS,
                edge: Edge::Press,
                command: Command::Set(Number::ZERO, Number::new(2.))
            }),
            I::Setup(Setup::On {
                source: 0,
                target: VOICE,
                edge: Edge::Press,
                command: Command::Play {
                    copies: 1,
                    short: Tick(20_000_000),
                    long: Tick(20_000_000),
                    axis: None
                }
            }),
            I::Load(Scalar::Float(Number::new(x))),
        ];
        if let Some(t) = before {
            ops.push(I::Load(Scalar::Float(Number::new(t))))
        }
        ops.extend([
            I::Inspect(Query {
                operation,
                source,
                origin,
            }),
            I::Load(Scalar::Float(Number::ZERO)),
            I::Load(Scalar::Float(Number::ZERO)),
            I::Apply(Kernel::new(Primitive::Rgb, &[Kind::Float; 3]).unwrap()),
            I::Paint(Width::One),
        ]);
        let mut layout = LayoutBuilder::new(1, 100.try_into().unwrap());
        for &op in &ops {
            layout.push(op).unwrap();
        }
        let mut encoder = Encoder::new(layout.finish().unwrap());
        for op in ops {
            encoder.push(op);
        }
        let mut payload = Pack::encoding(&mut encoder);
        self.pack(&mut payload);
        assert_eq!(payload.words(), size.words());
        let mut player = Player::new(encoder.finish().unwrap()).unwrap();
        player
            .apply(Event {
                control: 1,
                tick: Tick(0),
                edge: Edge::Press,
                value: Number::new(0.25),
                note: Some(66),
            })
            .unwrap();
        player.render(time).output.get(0).unwrap().0[0]
    }
}

#[test]
fn timeline_reads_are_relative_to_absolute_time() {
    let now = Tick(6_000_000);
    for origin in [TIMED, PLAYED] {
        let read = |op, x, limit| Curve::Timeline.read(origin, now, op, x, limit);
        assert_eq!(read(CurveAt, 0., None), Number::new(1.));
        assert_eq!(read(CurveIntegral, 0.25, None), Number::new(0.1875));
        assert_eq!(read(CurveIntegral, -0.25, None), Number::new(-0.1875));
        assert_eq!(read(CurveFirstCrossing, 0.5, None), Number::new(0.25));
        assert_eq!(read(CurveLastCrossing, 0.5, Some(0.)), Number::new(-0.25));
        assert_eq!(read(CurveLastCrossing, 0.5, Some(-0.5)), Number::MISSING);
        assert_eq!(
            read(CurveLastCrossing, 0.5, Some(-0.25)),
            Number::new(-0.25)
        );
        assert_eq!(read(CurveLastCrossing, 0.5, Some(0.25)), Number::new(0.25));
        assert_eq!(read(CurveFirstCrossing, 1., None), Number::ZERO);
    }
    assert_eq!(
        Curve::Timeline.read(PLAYED, Tick(0), CurveFirstCrossing, 0.5, None),
        Number::new(1.25)
    );
    assert_eq!(
        Curve::Timeline.read(PLAYED, Tick(8_000_000), CurveFirstCrossing, 0.5, None),
        Number::MISSING
    );
    assert_eq!(
        Curve::Static.read(TIMED, now, CurveAt, 0., None),
        Number::ZERO
    );
    assert_eq!(
        Curve::Static.read(TIMED, now, CurveFirstCrossing, 0., None),
        Number::ZERO
    );
    assert_eq!(
        Curve::Static.read(TIMED, now, CurveLastCrossing, 0.5, Some(0.)),
        Number::MISSING
    );
}

#[test]
fn live_curves_match_one_point_samples() {
    for (curve, origin, value) in [
        (Curve::Axis, TIMED, 0.5),
        (Curve::Axis, PLAYED, 0.5),
        (Curve::Velocity, PLAYED, 1.),
        (Curve::PitchClass, PLAYED, 0.5),
        (Curve::Velocity, TIMED, 2.),
        (Curve::PitchClass, TIMED, 0.),
    ] {
        let read = |op, x, limit| curve.read(origin, Tick(6_000_000), op, x, limit);
        assert_eq!(read(CurveAt, 3., None), Number::new(value));
        assert_eq!(read(CurveAt, f32::NAN, None), Number::MISSING);
        assert_eq!(read(CurveIntegral, -2., None), Number::new(-2. * value));
        assert_eq!(read(CurveFirstCrossing, value, None), Number::ZERO);
        assert_eq!(read(CurveFirstCrossing, value + 1., None), Number::MISSING);
        assert_eq!(read(CurveLastCrossing, value, Some(0.)), Number::ZERO);
        assert_eq!(read(CurveLastCrossing, value, Some(-1.)), Number::MISSING);
    }
}
