/// An `f32` this large has no fraction; an infinity or a NaN is not below
/// it either, and passes through unchanged.
const WHOLE: f32 = 8_388_608.0;

/// libm's `truncf`.
#[inline(always)]
fn trunc(value: f32) -> f32 {
    if value.abs() < WHOLE {
        // The cast drops the fraction and fits an `i32`; the sign is kept
        // for a result of zero, as -0.4 truncates to -0.0.
        ((value as i32) as f32).copysign(value)
    } else {
        value
    }
}

pub(super) use donder_language::sampling::round;
/// libm's `floorf`.
#[inline(always)]
pub(super) fn floor(value: f32) -> f32 {
    let whole = trunc(value);
    if whole > value { whole - 1.0 } else { whole }
}

/// libm's `ceilf`.
#[inline(always)]
pub(super) fn ceil(value: f32) -> f32 {
    let whole = trunc(value);
    if whole < value { whole + 1.0 } else { whole }
}

/// micromath's `cos`: its arithmetic in its order.
#[inline(always)]
pub(super) fn cos(value: f32) -> f32 {
    let mut x = value * (core::f32::consts::FRAC_1_PI / 2.0);
    // micromath's floor: the cast, lowered by one where it rounded up.
    let turn = x + 0.25;
    let mut whole = (turn as i32) as f32;
    if turn < whole {
        whole -= 1.0;
    }
    x -= 0.25 + whole;
    x *= 16.0 * (x.abs() - 0.5);
    x += 0.225 * x * (x.abs() - 1.0);
    donder_language::sampling::real(x)
}

/// micromath's `sin`: its cosine a quarter turn back.
#[inline(always)]
pub(super) fn sin(value: f32) -> f32 {
    cos(value - core::f32::consts::PI / 2.0)
}
