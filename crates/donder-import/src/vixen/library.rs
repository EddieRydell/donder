//! Vixen Curve.Points and ColorGradient.ColorPoint data contracts.
use super::{Error, Node};
use crate::setup::{Names, Setup};
use donder_model::data::{Curve, Gradient, GradientSpace, GradientStops};

fn number(n: &Node, field: &str) -> Result<f32, Error> {
    n.value(field)
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|x| x.is_finite())
        .ok_or_else(|| Error(format!("Invalid {field} in {}", n.name)))
}

pub(crate) fn curve(n: &Node) -> Result<Vec<(f32, f32)>, Error> {
    let points = n
        .child("Points")
        .ok_or_else(|| Error("Missing Vixen curve points".into()))?;
    let mut out = Vec::new();
    for p in points
        .descendants()
        .filter(|p| p.child("X").is_some() || p.child("Y").is_some())
    {
        out.push((number(p, "X")? / 100., number(p, "Y")? / 100.));
    }
    if out.is_empty() || out.iter().any(|(x, _)| !(0.0..=1.).contains(x)) {
        return Err(Error("Missing or out-of-range curve points".into()));
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(out)
}

pub(crate) fn color(n: &Node) -> Result<[u8; 3], Error> {
    if let Some(integer) = n.value("value").and_then(|v| v.parse::<i64>().ok())
        && n.value("knownColor").is_none_or(|x| x == "0")
    {
        let [_, r, g, b] = (integer as u32).to_be_bytes();
        return Ok([r, g, b]);
    }
    if let Some(key) = n.value("knownColor") {
        // System.Drawing.KnownColor fixed colors, Transparent (27) through
        // YellowGreen (167), from Color.FromKnownColor. System colors
        // depend on Windows theme settings and cannot be reproduced.
        const RGB: [u32; 141] = [
            0xffffff, 0xf0f8ff, 0xfaebd7, 0x00ffff, 0x7fffd4, 0xf0ffff, 0xf5f5dc, 0xffe4c4,
            0x000000, 0xffebcd, 0x0000ff, 0x8a2be2, 0xa52a2a, 0xdeb887, 0x5f9ea0, 0x7fff00,
            0xd2691e, 0xff7f50, 0x6495ed, 0xfff8dc, 0xdc143c, 0x00ffff, 0x00008b, 0x008b8b,
            0xb8860b, 0xa9a9a9, 0x006400, 0xbdb76b, 0x8b008b, 0x556b2f, 0xff8c00, 0x9932cc,
            0x8b0000, 0xe9967a, 0x8fbc8b, 0x483d8b, 0x2f4f4f, 0x00ced1, 0x9400d3, 0xff1493,
            0x00bfff, 0x696969, 0x1e90ff, 0xb22222, 0xfffaf0, 0x228b22, 0xff00ff, 0xdcdcdc,
            0xf8f8ff, 0xffd700, 0xdaa520, 0x808080, 0x008000, 0xadff2f, 0xf0fff0, 0xff69b4,
            0xcd5c5c, 0x4b0082, 0xfffff0, 0xf0e68c, 0xe6e6fa, 0xfff0f5, 0x7cfc00, 0xfffacd,
            0xadd8e6, 0xf08080, 0xe0ffff, 0xfafad2, 0xd3d3d3, 0x90ee90, 0xffb6c1, 0xffa07a,
            0x20b2aa, 0x87cefa, 0x778899, 0xb0c4de, 0xffffe0, 0x00ff00, 0x32cd32, 0xfaf0e6,
            0xff00ff, 0x800000, 0x66cdaa, 0x0000cd, 0xba55d3, 0x9370db, 0x3cb371, 0x7b68ee,
            0x00fa9a, 0x48d1cc, 0xc71585, 0x191970, 0xf5fffa, 0xffe4e1, 0xffe4b5, 0xffdead,
            0x000080, 0xfdf5e6, 0x808000, 0x6b8e23, 0xffa500, 0xff4500, 0xda70d6, 0xeee8aa,
            0x98fb98, 0xafeeee, 0xdb7093, 0xffefd5, 0xffdab9, 0xcd853f, 0xffc0cb, 0xdda0dd,
            0xb0e0e6, 0x800080, 0xff0000, 0xbc8f8f, 0x4169e1, 0x8b4513, 0xfa8072, 0xf4a460,
            0x2e8b57, 0xfff5ee, 0xa0522d, 0xc0c0c0, 0x87ceeb, 0x6a5acd, 0x708090, 0xfffafa,
            0x00ff7f, 0x4682b4, 0xd2b48c, 0x008080, 0xd8bfd8, 0xff6347, 0x40e0d0, 0xee82ee,
            0xf5deb3, 0xffffff, 0xf5f5f5, 0xffff00, 0x9acd32,
        ];
        let i = key.parse::<usize>().ok().and_then(|v| v.checked_sub(27));
        let value = i
            .and_then(|i| RGB.get(i))
            .ok_or_else(|| Error(format!("Unsupported known color {key}")))?;
        let [_, r, g, b] = value.to_be_bytes();
        return Ok([r, g, b]);
    }
    if n.child("R").is_some() {
        let byte = |key| {
            n.value(key)
                .and_then(|x| x.parse::<u8>().ok())
                .ok_or_else(|| Error(format!("Invalid color component {key}")))
        };
        return Ok([byte("R")?, byte("G")?, byte("B")?]);
    }
    // Vixen Common.Controls.ColorManagement.ColorModels.XYZ stores
    // tristimulus values relative to a D65 white with Y = 100.
    let (x, y, z) = (
        number(n, "_x")? / 100.,
        number(n, "_y")? / 100.,
        number(n, "_z")? / 100.,
    );
    // D65 XYZ to linear sRGB, followed by the sRGB transfer function.
    let rgb = [
        3.2406 * x - 1.5372 * y - 0.4986 * z,
        -0.9689 * x + 1.8758 * y + 0.0415 * z,
        0.0557 * x - 0.204 * y + 1.057 * z,
    ];
    Ok(rgb.map(|v| {
        let v = if v <= 0.0031308 {
            12.92 * v
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        };
        (255. * v.clamp(0., 1.)).round() as u8
    }))
}

pub(crate) fn gradient(n: &Node) -> Result<GradientStops, Error> {
    let mut stops = Vec::new();
    if let Some(colors) = n.child("_colors") {
        for p in colors.descendants().filter(|c| c.child("_color").is_some()) {
            stops.push((number(p, "_position")?, color(p.child("_color").unwrap())?));
        }
    }
    if stops.is_empty() || stops.iter().any(|(x, _)| !(0.0..=1.).contains(x)) {
        return Err(Error("Missing or out-of-range gradient stops".into()));
    }
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(GradientStops {
        space: GradientSpace::LinearRgb,
        stops,
    })
}

// CurveLibraryStaticData and ColorGradientLibraryStaticData dictionaries.
pub(super) fn load(modules: &Node, setup: &mut Setup) -> Result<(), Error> {
    let mut curves = Names::default();
    let mut gradients = Names::default();
    for lib in modules.descendants().filter(|m| {
        matches!(
            m.name.as_str(),
            "CurveLibraryStaticData" | "ColorGradientLibraryStaticData"
        )
    }) {
        for pair in super::entries(lib, "_library") {
            let key = pair
                .value("Key")
                .ok_or_else(|| Error("Missing library key".into()))?;
            let Some(value) = pair.child("Value") else {
                return Err(Error(format!("Missing library value for {key}")));
            };
            if lib.name == "CurveLibraryStaticData" {
                setup.curves.push((
                    curves.fresh(key),
                    Curve {
                        description: Some(key.into()),
                        points: curve(value)?,
                    },
                ));
            } else {
                let g = gradient(value)?;
                setup.gradients.push((
                    gradients.fresh(key),
                    Gradient {
                        description: Some(key.into()),
                        space: g.space,
                        stops: g.stops,
                    },
                ));
            }
        }
    }
    Ok(())
}
