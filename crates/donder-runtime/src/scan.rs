//! Scans: trails along each fixture's pixels, computed once per frame over a
//! whole input frame. A scan runs once per frame rather than once per strip,
//! so it stays in flash, outside the interpreter's instruction RAM.
use crate::dsl::{Contributions, STRIP, ScanQuery};
use crate::targets::TargetView;
use donder_language::Direction;
use donder_language::values::Color;

/// Scan the plan-target frame `input` into `output`.
#[inline(never)]
pub(crate) fn scan_frame(
    pixels: TargetView<'_>,
    query: &ScanQuery,
    body: &mut dyn Contributions,
    input: &[Color],
    output: &mut [Color],
) {
    let decay = query.decay;
    let forward = query.direction == Direction::Forward;
    let len = pixels.len();
    #[cfg(feature = "work-trace")]
    crate::trace::record(crate::trace::Event::Neighborhood(len));
    let mut black_term = [Color::BLACK];
    body.evaluate(&[Color::BLACK], &mut black_term);
    let black_out = black_term[0];
    let black_is_zero = black_out == Color::BLACK
        && black_out.red.is_sign_positive()
        && black_out.green.is_sign_positive()
        && black_out.blue.is_sign_positive();
    let finite_decay = decay.is_finite();
    let chunks = len.div_ceil(STRIP);
    let mut running = [0.0f32; 3];
    // Each pixel's index in its fixture, and the fixture's pixel count.
    let mut places = [(0usize, 0usize); STRIP];
    for step in 0..chunks {
        let chunk = if forward { step } else { chunks - 1 - step };
        let start = chunk * STRIP;
        let size = (len - start).min(STRIP);
        let colors = &input[start..start + size];
        let all_black = colors.iter().all(|&c| c == Color::BLACK);
        if all_black
            && black_is_zero
            && finite_decay
            && running == [0.0; 3]
            && running[0].is_sign_positive()
            && running[1].is_sign_positive()
            && running[2].is_sign_positive()
        {
            output[start..start + size].fill(Color::BLACK);
            continue;
        }
        // Use the output frame for the terms until the recurrence
        // consumes them. No second buffer or allocation is required.
        if all_black {
            output[start..start + size].fill(black_out);
        } else {
            body.evaluate(colors, &mut output[start..start + size]);
        }
        for (place, pixel) in places[..size].iter_mut().zip(pixels.iter_from(start)) {
            *place = (pixel.pixel_index, pixel.pixel_count);
        }
        for step in 0..size {
            let at = if forward { step } else { size - 1 - step };
            let (index, count) = places[at];
            let first = if forward {
                index == 0
            } else {
                index + 1 == count
            };
            if first {
                running = [0.0; 3];
            }
            let Color { red, green, blue } = output[start + at];
            for (value, channel) in running.iter_mut().zip([red, green, blue]) {
                *value = crate::sampling::real(*value * decay + channel);
            }
            let [red, green, blue] = running;
            output[start + at] = Color { red, green, blue };
        }
    }
}
