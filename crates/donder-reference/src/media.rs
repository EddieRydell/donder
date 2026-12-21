use crate::{Interpreter, Query};
use donder_ir::{Analysis, Font, Image};
use donder_values::{Color, Number};

fn bilinear(x: f32, y: f32, pixel: impl Fn(i32, i32) -> f32) -> f32 {
    if !x.is_finite() || !y.is_finite() {
        return 0.;
    }
    let (x, y) = (x - 0.5, y - 0.5);
    let (i, j) = (x.floor() as i32, y.floor() as i32);
    let (a, b) = (x - i as f32, y - j as f32);
    let row = |k| pixel(i, k) * (1. - a) + pixel(i.saturating_add(1), k) * a;
    row(j) * (1. - b) + row(j.saturating_add(1)) * b
}
pub(super) fn image(image: &Image, frame: i32, x: f32, y: f32) -> Color {
    if image.frames.is_empty() {
        return Color::BLACK;
    }
    let pixels = &image.frames[frame.rem_euclid(image.frames.len() as i32) as usize];
    Color(std::array::from_fn(|channel| {
        Number::new(bilinear(x, y, |i, j| {
            if !(0..i32::from(image.width)).contains(&i)
                || !(0..i32::from(image.height)).contains(&j)
            {
                return 0.;
            }
            f32::from(pixels[j as usize * usize::from(image.width) + i as usize][channel]) / 255.
        }))
    }))
}
pub(super) fn line(font: &Font, text: &str, x: f32, y: f32) -> (f32, i32, f32) {
    let mut pen = 0.;
    let mut index = if x < 0. {
        -1
    } else {
        text.chars().count() as i32
    };
    let mut ink = 0.0f32;
    for (i, c) in text.chars().enumerate() {
        let Some(g) = font.glyphs.get(&c) else {
            continue;
        };
        let start = pen;
        pen += g.advance.get().unwrap();
        if x >= start && x < pen {
            index = i as i32
        }
        ink = ink.max(bilinear(x - start - g.left as f32, y, |i, j| {
            if !(0..i32::from(g.width)).contains(&i) || !(0..i32::from(font.height)).contains(&j) {
                return 0.;
            }
            f32::from(g.coverage[j as usize * usize::from(g.width) + i as usize]) / 255.
        }));
    }
    (pen, index, ink)
}

impl Interpreter<'_> {
    pub(super) fn audio(&self, q: Query, analysis: Analysis, band: i32, t: f32) -> f32 {
        let Some(a) = self.defs.audio().find(|a| a.analysis == analysis) else {
            return 0.;
        };
        let width = if let Analysis::Bands { count, .. } = analysis {
            usize::from(count)
        } else {
            1
        };
        let x = (t + donder_values::Tick(self.time.0 - q.age.0).seconds()) * a.rate.get() as f32;
        if band as usize >= width || !(0.0..(a.samples.len() / width) as f32).contains(&x) {
            return 0.;
        }
        let frame = x as usize;
        let offset = frame * width + band as usize;
        let first = a.samples[offset].get().unwrap();
        let next = a
            .samples
            .get(offset + width)
            .map_or(first, |n| n.get().unwrap());
        first + (next - first) * (x - frame as f32)
    }
}
