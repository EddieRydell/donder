//! Interval bounds, opcode alphabet, and AOT-compiled `oatlog` equality
//! saturation (`search_engine`). All lexical analysis, normalization, binding,
//! and post-search passes live directly on [`crate::ir::Arena`].
mod bounds;
pub(crate) mod data;
pub(crate) mod search;
mod search_engine;
mod symbol;

pub(crate) use bounds::{Band, Interval};
pub(crate) use symbol::{Name, code};

#[cfg(test)]
mod tests {
    use crate::ir::{Arena, Op, normalize::normalize};
    use crate::optimize::native::search::optimize_bodies;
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
        let product = arena.intern(Op::Binary(Binary::Multiply, x, x));
        let root = normalize(&mut arena, power, true);
        assert_eq!(root, power);
        let selected = optimize_bodies(&mut arena, &[root])[0];
        assert_eq!(selected, product);
    }

    #[test]
    fn an_affine_identity_survives_a_discontinuous_consumer() {
        let mut arena = Arena::new();
        let idx = arena.intern(Op::Context(Context::PixelIndex));
        let x = arena.intern(Op::Unary(Unary::IntToFloat, idx));
        let two = arena.const_val(Value::Float(2.0));
        let three = arena.const_val(Value::Float(3.0));
        let five = arena.const_val(Value::Float(5.0));
        let one = arena.common.one;
        let t2 = arena.intern(Op::Binary(Binary::Multiply, x, two));
        let t3 = arena.intern(Op::Binary(Binary::Multiply, x, three));
        let sum = arena.intern(Op::Binary(Binary::Add, t2, t3));
        let scaled = arena.intern(Op::Binary(Binary::Multiply, x, five));
        let ratio = arena.intern(Op::Binary(Binary::Divide, one, sum));
        let seeded = arena.intern(Op::Unary(Unary::Rand, sum));

        let selected = optimize_bodies(&mut arena, &[ratio, seeded]);
        assert_eq!(
            selected[0],
            arena.intern(Op::Binary(Binary::Divide, one, scaled))
        );
        assert_eq!(selected[1], arena.intern(Op::Unary(Unary::Rand, scaled)));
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
