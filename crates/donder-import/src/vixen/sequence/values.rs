//! Values as a Vixen sequence stores them: .NET `TimeSpan`s, `System.Drawing`
//! colors, curves of 0..100 over 0..100, and color gradients of CIE XYZ
//! points, read into Donder's own times, colors, curves and gradients.

use crate::vixen::contract;
use crate::xml::Element;
use donder_language::{
    values::Color, values::Curve, values::CurvePoint, values::Gradient, values::GradientSpace,
    values::GradientStop,
};
use std::time::Duration;

/// Full white light.
pub(crate) const WHITE: Color = Color {
    red: 1.0,
    green: 1.0,
    blue: 1.0,
};

/// A value the file holds that is not one of its type's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct BadValue {
    pub(crate) field: String,
    pub(crate) value: String,
}

fn bad(field: &str, value: &str) -> BadValue {
    BadValue {
        field: field.to_string(),
        value: value.to_string(),
    }
}

/// An `xs:duration` such as `PT4M9.835S`. Negative durations, which Vixen
/// writes only for editor state, are not times of a show.
pub(crate) fn duration(text: &str) -> Option<Duration> {
    let rest = text.trim().strip_prefix('P')?;
    let (days, time) = match rest.split_once('T') {
        Some((days, time)) => (days, time),
        None => (rest, ""),
    };
    let mut seconds = 0.0_f64;
    let mut number = String::new();
    for (part, units) in [
        (days, &[('D', 86_400.0)][..]),
        (time, &[('H', 3_600.0), ('M', 60.0), ('S', 1.0)][..]),
    ] {
        for character in part.chars() {
            if character.is_ascii_digit() || character == '.' {
                number.push(character);
                continue;
            }
            let scale = units.iter().find(|(unit, _)| *unit == character)?.1;
            seconds += number.parse::<f64>().ok()? * scale;
            number.clear();
        }
        if !number.is_empty() {
            return None;
        }
    }
    seconds
        .is_finite()
        .then(|| Duration::from_secs_f64(seconds))
}

/// The `TimeSpan` field `name`.
pub(crate) fn time(element: &Element, name: &str) -> Result<Duration, BadValue> {
    let text = contract::text(element, name).unwrap_or_default();
    duration(text).ok_or_else(|| bad(name, text))
}

/// The web colors .NET names, in `System.Drawing.KnownColor` order from
/// `AliceBlue` (28) to `YellowGreen` (167).
const WEB_COLORS: [u32; 140] = [
    0xF0F8FF, 0xFAEBD7, 0x00FFFF, 0x7FFFD4, 0xF0FFFF, 0xF5F5DC, 0xFFE4C4, 0x000000, 0xFFEBCD,
    0x0000FF, 0x8A2BE2, 0xA52A2A, 0xDEB887, 0x5F9EA0, 0x7FFF00, 0xD2691E, 0xFF7F50, 0x6495ED,
    0xFFF8DC, 0xDC143C, 0x00FFFF, 0x00008B, 0x008B8B, 0xB8860B, 0xA9A9A9, 0x006400, 0xBDB76B,
    0x8B008B, 0x556B2F, 0xFF8C00, 0x9932CC, 0x8B0000, 0xE9967A, 0x8FBC8F, 0x483D8B, 0x2F4F4F,
    0x00CED1, 0x9400D3, 0xFF1493, 0x00BFFF, 0x696969, 0x1E90FF, 0xB22222, 0xFFFAF0, 0x228B22,
    0xFF00FF, 0xDCDCDC, 0xF8F8FF, 0xFFD700, 0xDAA520, 0x808080, 0x008000, 0xADFF2F, 0xF0FFF0,
    0xFF69B4, 0xCD5C5C, 0x4B0082, 0xFFFFF0, 0xF0E68C, 0xE6E6FA, 0xFFF0F5, 0x7CFC00, 0xFFFACD,
    0xADD8E6, 0xF08080, 0xE0FFFF, 0xFAFAD2, 0xD3D3D3, 0x90EE90, 0xFFB6C1, 0xFFA07A, 0x20B2AA,
    0x87CEFA, 0x778899, 0xB0C4DE, 0xFFFFE0, 0x00FF00, 0x32CD32, 0xFAF0E6, 0xFF00FF, 0x800000,
    0x66CDAA, 0x0000CD, 0xBA55D3, 0x9370DB, 0x3CB371, 0x7B68EE, 0x00FA9A, 0x48D1CC, 0xC71585,
    0x191970, 0xF5FFFA, 0xFFE4E1, 0xFFE4B5, 0xFFDEAD, 0x000080, 0xFDF5E6, 0x808000, 0x6B8E23,
    0xFFA500, 0xFF4500, 0xDA70D6, 0xEEE8AA, 0x98FB98, 0xAFEEEE, 0xDB7093, 0xFFEFD5, 0xFFDAB9,
    0xCD853F, 0xFFC0CB, 0xDDA0DD, 0xB0E0E6, 0x800080, 0xFF0000, 0xBC8F8F, 0x4169E1, 0x8B4513,
    0xFA8072, 0xF4A460, 0x2E8B57, 0xFFF5EE, 0xA0522D, 0xC0C0C0, 0x87CEEB, 0x6A5ACD, 0x708090,
    0xFFFAFA, 0x00FF7F, 0x4682B4, 0xD2B48C, 0x008080, 0xD8BFD8, 0xFF6347, 0x40E0D0, 0xEE82EE,
    0xF5DEB3, 0xFFFFFF, 0xF5F5F5, 0xFFFF00, 0x9ACD32,
];

/// The first web color's `KnownColor` number.
const FIRST_WEB_COLOR: usize = 28;

fn from_rgb(rgb: u32) -> Color {
    Color::from_bytes([(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8])
}

/// A `System.Drawing.Color`: an ARGB value (`state` 2) or a known color
/// (`state` 1). Vixen's lights ignore alpha. The system colors of the
/// Windows theme (`ActiveBorder` and the like) have no fixed value.
pub(crate) fn drawing_color(element: &Element, name: &str) -> Result<Color, BadValue> {
    let field = contract::field(element, name).ok_or_else(|| bad(name, ""))?;
    let number =
        |part: &str| contract::text(field, part).and_then(|text| text.trim().parse::<i64>().ok());
    let state = number("state").unwrap_or_default();
    if state & 2 != 0 {
        let value = number("value").ok_or_else(|| bad(name, "value"))?;
        return Ok(from_rgb(value as u32 & 0xFF_FFFF));
    }
    if state & 1 != 0 {
        let known = number("knownColor").unwrap_or_default();
        // Transparent, 27, is black light.
        if known == 27 {
            return Ok(Color::BLACK);
        }
        return usize::try_from(known)
            .ok()
            .and_then(|known| known.checked_sub(FIRST_WEB_COLOR))
            .and_then(|index| WEB_COLORS.get(index))
            .map(|rgb| from_rgb(*rgb))
            .ok_or_else(|| bad(name, &known.to_string()));
    }
    // An empty color is black.
    Ok(Color::BLACK)
}

/// A point of a 0..100 by 0..100 curve.
fn point_pairs(curve: &Element) -> Vec<(f64, f64)> {
    contract::field(curve, "Points")
        .map(|points| {
            points
                .children("PointPair")
                .filter_map(|pair| {
                    let x = contract::text(pair, "X")?.trim().parse::<f64>().ok()?;
                    let y = contract::text(pair, "Y")?.trim().parse::<f64>().ok()?;
                    Some((x, y))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A Vixen curve: values 0..100 over 0..100, linear between its points and
/// extrapolated past its ends, held to 0..100.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct VixenCurve(pub(crate) Vec<(f64, f64)>);

impl VixenCurve {
    pub(crate) fn flat(value: f64) -> Self {
        Self(vec![(0.0, value), (100.0, value)])
    }

    /// The curve at `x` in 0..100, as Vixen's `Curve.GetValue` reads it.
    pub(crate) fn at(&self, x: f64) -> f64 {
        let points = &self.0;
        let x = x.clamp(0.0, 100.0);
        let value = match points.as_slice() {
            [] => 100.0,
            [only] => only.1,
            _ => {
                let after = points
                    .iter()
                    .position(|(px, _)| *px >= x)
                    .unwrap_or(points.len() - 1)
                    .max(1);
                let (x0, y0) = points[after - 1];
                let (x1, y1) = points[after];
                if y0 == y1 || x1 == x0 {
                    y1
                } else {
                    y0 + (y1 - y0) * (x - x0) / (x1 - x0)
                }
            }
        };
        if value.is_nan() {
            100.0
        } else {
            value.clamp(0.0, 100.0)
        }
    }

    /// Whether every point has one value.
    pub(crate) fn constant(&self) -> Option<f64> {
        let first = self.at(0.0);
        self.0
            .iter()
            .all(|(_, y)| y.clamp(0.0, 100.0) == first)
            .then_some(first)
    }

    /// The curve normalized to 0..1 over 0..1, with its ends where Vixen
    /// reads them.
    pub(crate) fn normalized(&self) -> Curve {
        let mut points: Vec<(f64, f64)> = self
            .0
            .iter()
            .filter(|(x, _)| (0.0..=100.0).contains(x))
            .map(|(x, _)| (*x, self.at(*x)))
            .collect();
        // Donder curves need strictly increasing positions: of points at
        // one position, the first holds.
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        points.dedup_by(|later, earlier| later.0 <= earlier.0);
        if points.first().is_none_or(|(x, _)| *x > 0.0) {
            points.insert(0, (0.0, self.at(0.0)));
        }
        if points.last().is_none_or(|(x, _)| *x < 100.0) {
            points.push((100.0, self.at(100.0)));
        }
        Curve {
            points: points
                .into_iter()
                .map(|(x, y)| CurvePoint {
                    position: (x / 100.0) as f32,
                    value: (y / 100.0) as f32,
                })
                .collect(),
        }
    }

    /// The curve's values mapped by `map`, sampled at its own points.
    pub(crate) fn mapped(&self, map: impl Fn(f64) -> f64) -> Self {
        Self(self.0.iter().map(|(x, y)| (*x, map(*y))).collect())
    }
}

/// The curve field `name`; a missing curve reads as `default`.
pub(crate) fn curve(element: &Element, name: &str, default: VixenCurve) -> VixenCurve {
    match contract::field(element, name) {
        Some(curve) => {
            let points = point_pairs(curve);
            if points.len() < 2 {
                default
            } else {
                VixenCurve(points)
            }
        }
        None => default,
    }
}

/// CIE XYZ (×100, D65) to 8-bit sRGB, as Vixen's `XYZ.ToRGB`.
fn xyz(x: f64, y: f64, z: f64) -> [u8; 3] {
    let linear = [
        0.032406 * x - 0.015372 * y - 0.004986 * z,
        -0.009689 * x + 0.018758 * y + 0.000415 * z,
        0.000557 * x - 0.002040 * y + 0.010570 * z,
    ];
    linear.map(|value| {
        let encoded = if value > 0.0031308 {
            1.055 * value.powf(1.0 / 2.4) - 0.055
        } else {
            12.92 * value
        };
        (encoded.clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

/// A Vixen color gradient as Donder stops: its points sorted, a point
/// whose focus is off center preceded by the halfway color at its focus,
/// interpolated in 8-bit sRGB as Vixen interpolates them.
pub(crate) fn gradient(element: &Element, name: &str) -> Result<Gradient, BadValue> {
    let Some(field) = contract::field(element, name) else {
        return Ok(solid(WHITE));
    };
    gradient_of(field).ok_or_else(|| bad(name, "color points"))
}

/// The gradient in `field`, a `ColorGradient`.
pub(crate) fn gradient_of(field: &Element) -> Option<Gradient> {
    let mut points: Vec<(f64, f64, [u8; 3])> = contract::field(field, "_colors")
        .map(|colors| {
            colors
                .children("ColorPoint")
                .filter_map(|point| {
                    let number = |element: &Element, name: &str| {
                        contract::text(element, name)?.trim().parse::<f64>().ok()
                    };
                    let color = contract::field(point, "_color")?;
                    Some((
                        number(point, "_position")?.clamp(0.0, 1.0),
                        number(point, "_focus").unwrap_or(0.5),
                        xyz(
                            number(color, "_x")?,
                            number(color, "_y")?,
                            number(color, "_z")?,
                        ),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if points.is_empty() {
        return None;
    }
    points.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut stops: Vec<(f64, [u8; 3])> = Vec::new();
    for (index, &(position, focus, color)) in points.iter().enumerate() {
        if index > 0 && focus != 0.5 {
            let (previous, _, before) = points[index - 1];
            let middle = std::array::from_fn(|channel| {
                ((u16::from(before[channel]) + u16::from(color[channel])) / 2) as u8
            });
            stops.push((previous + (position - previous) * focus, middle));
        }
        stops.push((position, color));
    }
    Some(Gradient {
        space: GradientSpace::LinearRgb,
        stops: stops
            .into_iter()
            .map(|(position, color)| GradientStop {
                position: position as f32,
                color: Color::from_bytes(color),
            })
            .collect(),
    })
}

/// A gradient of one color.
pub(crate) fn solid(color: Color) -> Gradient {
    Gradient {
        space: GradientSpace::LinearRgb,
        stops: vec![GradientStop {
            position: 0.0,
            color,
        }],
    }
}

/// A gradient and its level curve: a `GradientLevelPair`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GradientLevel {
    pub(crate) gradient: Gradient,
    pub(crate) level: VixenCurve,
}

/// The list field `name` of `GradientLevelPair`s.
pub(crate) fn gradient_levels(
    element: &Element,
    name: &str,
) -> Result<Vec<GradientLevel>, BadValue> {
    let Some(list) = contract::field(element, name) else {
        return Ok(Vec::new());
    };
    list.children("GradientLevelPair")
        .map(|pair| {
            Ok(GradientLevel {
                gradient: gradient(pair, "ColorGradient")?,
                level: curve(pair, "Curve", VixenCurve::flat(100.0)),
            })
        })
        .collect()
}

/// The list field `name` of `ColorGradient`s.
pub(crate) fn gradients(element: &Element, name: &str) -> Result<Vec<Gradient>, BadValue> {
    let Some(list) = contract::field(element, name) else {
        return Ok(Vec::new());
    };
    list.children("ColorGradient")
        .map(|gradient| gradient_of(gradient).ok_or_else(|| bad(name, "color points")))
        .collect()
}
