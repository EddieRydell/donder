use donder_machine::{Channels, Colors, Executable, Record, Wiring};
use donder_values::{Color, Tick};

fn custom(rgb: [f32; 3], c: Color) -> f32 {
    let [r, g, b] = c.0.map(|n| n.get().expect("admitted coefficients"));
    if r == g && g == b {
        return rgb[0].max(rgb[1]).max(rgb[2]) * r;
    }
    let mut level = 1.0f32;
    for (value, coefficient) in rgb.into_iter().zip([r, g, b]) {
        if coefficient > 0.0 {
            level = level.min(value / coefficient);
        }
    }
    level
}

fn byte(route: &Wiring<'_>, value: f32, threshold: u32) -> u32 {
    let x = 255.0 * value.clamp(0., 1.);
    let level = if route.patch.corrected {
        let i = x as u8;
        let a = route.level(i);
        let b = route.level(i.saturating_add(1));
        (a as f32 + (b - a) as f32 * (x - i as f32)) as u32
    } else {
        (x * 256.) as u32
    };
    (level + threshold) >> 8
}

pub(super) fn pack<B: AsRef<[u8]>>(
    program: &Executable<B>,
    output: Colors<'_>,
    time: Tick,
    packed: &mut [u32],
) {
    packed.fill(0);
    for record in program.routing() {
        let Record::Route(w) = record else { continue };
        let p = w.patch;
        let port = program
            .ports()
            .nth(p.output as usize)
            .expect("admitted port");
        let mut cursor = port.start + p.offset as usize;
        let frame = p.dither.map(|rate| time.wrapping_frame(rate));
        for (pixel, phase) in w.pixels() {
            let rgb = output
                .get(pixel as usize)
                .expect("admitted pixel")
                .0
                .map(|v| v.get().unwrap_or(0.));
            let threshold = if let Some(frame) = frame {
                [16, 144, 80, 208, 48, 176, 112, 240]
                    [(frame.wrapping_add(phase.wrapping_mul(5)) & 7) as usize]
            } else {
                128
            };
            let mut write = |value| {
                let word = &mut packed[cursor / 4];
                let shift = (cursor % 4) * 8;
                *word = (*word & !(255 << shift)) | (byte(&w, value, threshold) << shift);
                cursor += 1;
            };
            match p.channels {
                Channels::Rgb(order) => {
                    for i in order {
                        write(rgb[i as usize]);
                    }
                }
                Channels::Rgbw(order) => {
                    let [r, g, b] = rgb;
                    let white = r.min(g).min(b);
                    let values = [r - white, g - white, b - white, white];
                    for i in order {
                        write(values[i as usize]);
                    }
                }
                Channels::Custom(colors, count) => {
                    for &color in &colors[..count as usize] {
                        write(custom(rgb, color));
                    }
                }
            }
        }
    }
}
