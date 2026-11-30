//! Vixen's Fire effect: the library's Fire on Vixen's Strings layout, which
//! Fire always uses, burning from the same edge of its buffer (Bottom is
//! pixel 0 of a Vertical string). Vixen redraws random flames every frame;
//! the library's flames rise smoothly instead.

use super::plasma::{orientation, present};
use super::{Context, Outcome};
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::values::VixenCurve;

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let target = cx.target()?;
    let height = cx.curve("Height", VixenCurve::flat(50.0));
    // Old files hold a 0..100 HueShift instead of its curve.
    let old_hue_shift = cx.int("HueShift", 0) as f64;
    let hue_shift = if present(cx, "HueShiftCurve") {
        cx.curve("HueShiftCurve", VixenCurve::flat(0.0))
    } else {
        VixenCurve::flat(old_hue_shift)
    };
    let level = cx.curve("LevelCurve", VixenCurve::flat(100.0));
    let location = cx.choice("Location", "Bottom", |name| match name {
        "Bottom" => Some("Bottom"),
        "Top" => Some("Top"),
        "Left" => Some("Left"),
        "Right" => Some("Right"),
        _ => None,
    });
    let orientation = orientation(cx);
    let positioning = cx.positioning(orientation);
    if positioning == Value::Option("Locations") {
        cx.approximate(
            "TargetPositioning Locations: Vixen's Fire draws only Strings; played by location",
        );
    }
    cx.approximate("Fire: smooth rising flames, not Vixen's per-frame random flicker");
    Ok(vec![cx.clip(
        target,
        "Fire",
        vec![
            ("location", Value::Option(location)),
            ("height", Value::follow(&height, |v| v / 100.0)),
            ("hue_shift", Value::follow(&hue_shift, |v| v / 100.0)),
            ("intensity", Value::follow(&level, |v| v / 100.0)),
            ("positioning", positioning),
        ],
    )])
}
