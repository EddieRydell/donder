//! Per-body equality saturation (`donder-esat`), constant data sampling,
//! and whole-show extraction.
mod cull;
pub(crate) mod dag_extract;
pub(crate) mod data;
pub(crate) mod extract;
pub(crate) mod search;

pub(crate) use donder_esat::{Band, Interval, Name};

#[cfg(test)]
mod tests {
    use crate::ir::{Arena, Op, normalize::normalize};
    use crate::optimize::search::{CompileBodyJob, compile_bodies_to_slots};
    use donder_language::{
        ir::{Binary, Context, Unary},
        values::Value,
    };

    #[test]
    fn search_selects_multiplication_for_a_square() {
        let mut arena = Arena::new();
        let x = arena.intern(Op::Context(Context::PixelX));
        let two = arena.const_val(Value::Float(2.0));
        let power = arena.intern(Op::Binary(Binary::Power, x, two));
        let root = normalize(&mut arena, power, true);
        assert_eq!(root, power);
        let mut state = None;
        let job = CompileBodyJob {
            root,
            finite_nonneg: false,
            env: crate::ir::EnvId(0),
            params: &[],
            inputs: 0,
            keep_all: true,
            bake: &[],
        };
        let slots = &compile_bodies_to_slots(&arena, &mut state, &[job])[0][0].1;
        let g = slots.view();
        let (Binary::Multiply, a, b) = g.binary(slots.root).expect("expected multiplication")
        else {
            panic!("expected Binary::Multiply");
        };
        assert_eq!(a, b);
        assert_eq!(g.form(a), super::Name::Context);
        assert_eq!(g.tag(a), super::Name::PixelX);
    }

    #[test]
    fn an_affine_identity_survives_a_discontinuous_consumer() {
        let mut arena = Arena::new();
        let idx = arena.intern(Op::Context(Context::PixelIndex));
        let x = arena.intern(Op::Unary(Unary::IntToFloat, idx));
        let two = arena.const_val(Value::Float(2.0));
        let three = arena.const_val(Value::Float(3.0));
        let one = arena.common.one;
        let t2 = arena.intern(Op::Binary(Binary::Multiply, x, two));
        let t3 = arena.intern(Op::Binary(Binary::Multiply, x, three));
        let sum = arena.intern(Op::Binary(Binary::Add, t2, t3));
        let ratio = arena.intern(Op::Binary(Binary::Divide, one, sum));
        let seeded = arena.intern(Op::Unary(Unary::Rand, sum));

        let mut state = None;
        let jobs = [
            CompileBodyJob {
                root: ratio,
                finite_nonneg: false,
                env: crate::ir::EnvId(0),
                params: &[],
                inputs: 0,
                keep_all: true,
                bake: &[],
            },
            CompileBodyJob {
                root: seeded,
                finite_nonneg: false,
                env: crate::ir::EnvId(0),
                params: &[],
                inputs: 0,
                keep_all: true,
                bake: &[],
            },
        ];
        let compiled = compile_bodies_to_slots(&arena, &mut state, &jobs);

        let ratio_slots = &compiled[0][0].1;
        let rg = ratio_slots.view();
        let (Binary::Divide, num, den) = rg.binary(ratio_slots.root).expect("expected divide")
        else {
            panic!("expected divide");
        };
        assert_eq!(rg.constant_value(num), Some(Value::Float(1.0)));
        let (Binary::Multiply, ma, mb) = rg.binary(den).expect("expected x * 5.0") else {
            panic!("expected multiply");
        };
        assert!(
            rg.constant_value(ma) == Some(Value::Float(5.0))
                || rg.constant_value(mb) == Some(Value::Float(5.0))
        );

        let seeded_slots = &compiled[1][0].1;
        let sg = seeded_slots.view();
        let (Unary::Rand, arg) = sg.unary(seeded_slots.root).expect("expected rand") else {
            panic!("expected rand");
        };
        let (Binary::Multiply, sa, sb) = sg.binary(arg).expect("expected x * 5.0") else {
            panic!("expected multiply");
        };
        assert!(
            sg.constant_value(sa) == Some(Value::Float(5.0))
                || sg.constant_value(sb) == Some(Value::Float(5.0))
        );
    }

    #[test]
    fn normalization_interns_both_operand_orders() {
        let mut arena = Arena::new();
        let x = arena.intern(Op::Context(Context::PixelIndex));
        let zero = arena.common.iz;
        let left = arena.intern(Op::Binary(Binary::Add, zero, x));
        let right = arena.intern(Op::Binary(Binary::Add, x, zero));
        assert_ne!(x, left);
        assert_ne!(left, right);
        assert_eq!(
            [left, right].map(|t| normalize(&mut arena, t, false)),
            [left, right]
        );
        assert_eq!(
            [left, right].map(|t| normalize(&mut arena, t, true)),
            [x, x]
        );
    }
}
