//! Vixen's Chase: a pulse that moves along the target's items as the chase
//! movement curve says, each item lit while the movement is over it plus the
//! pulse overlap. Pixel items become the library's Chase in its dwell
//! timing; items that are fixtures or groups of unequal size become a Pulse
//! clip per pulse. What Spin shares with it lives here too: which items an
//! effect runs over, its color handling, background level, and gradient
//! slices.

use super::{Context, Outcome};
use crate::vixen::sequence::clip::{ClipSpec, Value};
use crate::vixen::sequence::report::Drop;
use crate::vixen::sequence::targets::Targets;
use crate::vixen::sequence::tim::EffectNode;
use crate::vixen::sequence::values::{VixenCurve, WHITE, solid};
use donder_language::{
    values::Color, values::Curve, values::CurvePoint, values::Gradient, values::GradientStop,
};
use donder_model::FixtureId;
use std::collections::HashSet;
use std::time::Duration;

/// `ChaseColorHandling` and `SpinColorHandling`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ColorHandling {
    StaticColor,
    GradientThroughWholeEffect,
    GradientForEachPulse,
    ColorAcrossItems,
}

impl ColorHandling {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "StaticColor" => Self::StaticColor,
            "GradientThroughWholeEffect" => Self::GradientThroughWholeEffect,
            "GradientForEachPulse" => Self::GradientForEachPulse,
            "ColorAcrossItems" => Self::ColorAcrossItems,
            _ => return None,
        })
    }

    /// The library's `gradient_mode`.
    pub(super) fn mode(self) -> Value {
        Value::Option(match self {
            Self::StaticColor | Self::GradientForEachPulse => "PerPulse",
            Self::GradientThroughWholeEffect => "ThroughEffect",
            Self::ColorAcrossItems => "AcrossItems",
        })
    }
}

/// `TargetNodeSelection`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Selection {
    /// One chase across the items.
    Group,
    /// A chase within each item.
    Individual,
}

impl Selection {
    pub(super) fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Group" => Self::Group,
            "Individual" => Self::Individual,
            _ => return None,
        })
    }
}

/// The items of one chase, as Donder plays them.
pub(super) enum Items {
    /// `count` items of `group_size` consecutive pixels each, all of `target`.
    Pixels {
        target: FixtureId,
        group_size: usize,
        count: usize,
    },
    /// Items that are whole fixtures or groups, in chase order.
    Fixtures(Vec<FixtureId>),
}

/// Vixen's `GetNodesToRenderOn`: the leaves of `node`, or the nodes `depth`
/// levels of children below it; none there, the leaves.
fn render_nodes<'a>(targets: &Targets<'a>, node: &'a str, depth: i64) -> Vec<&'a str> {
    if depth <= 0 {
        return targets.leaves(node);
    }
    let mut level = vec![node];
    for _ in 0..depth {
        let mut seen = HashSet::new();
        level = level
            .iter()
            .flat_map(|node| targets.children(node).iter().map(String::as_str))
            .filter(|child| seen.insert(*child))
            .collect();
    }
    if level.is_empty() {
        targets.leaves(node)
    } else {
        level
    }
}

/// The chases a Chase or Spin runs on its target, by `DepthOfEffect` and
/// `TargetNodeSelection`: one across the items, or one within each item,
/// all at once. An item that is a group lights all its leaves as one.
pub(super) fn plan<'a>(
    cx: &mut Context<'a>,
    depth: i64,
    selection: Selection,
) -> Result<Vec<Items>, Drop> {
    let target = cx.target()?;
    let targets: &'a Targets<'a> = cx.targets;
    let effect: &'a EffectNode = cx.node;
    let node = effect.target.as_deref().ok_or(Drop::NotMapped)?;
    let chases: Vec<(&str, Vec<&str>)> = match selection {
        Selection::Group => vec![(node, render_nodes(targets, node, depth))],
        Selection::Individual => render_nodes(targets, node, depth)
            .into_iter()
            .map(|item| (item, render_nodes(targets, item, depth)))
            .collect(),
    };
    // Chases of one item each all light alike: the target's leaves as one item.
    if chases.len() > 1 && chases.iter().all(|(_, items)| items.len() == 1) {
        let lit: HashSet<&str> = chases
            .iter()
            .flat_map(|(_, items)| targets.leaves(items[0]))
            .collect();
        let all = targets.leaves(node);
        if lit.len() == all.len() && all.iter().all(|leaf| lit.contains(leaf)) {
            return Ok(vec![Items::Pixels {
                target,
                group_size: all.len().max(1),
                count: 1,
            }]);
        }
    }
    let mut plans = Vec::new();
    for (chase, items) in chases {
        let leaves = targets.leaves(chase);
        let item_leaves: Vec<Vec<&str>> = items.iter().map(|item| targets.leaves(item)).collect();
        let size = item_leaves.first().map_or(1, Vec::len);
        let even = item_leaves.iter().all(|item| item.len() == size)
            && item_leaves
                .iter()
                .flatten()
                .copied()
                .eq(leaves.iter().copied());
        let whole = cx.fixture(chase).ok();
        if let (true, Some(whole)) = (even && size > 0, whole) {
            plans.push(Items::Pixels {
                target: whole,
                group_size: size,
                count: items.len(),
            });
            continue;
        }
        let fixtures: Option<Vec<FixtureId>> =
            items.iter().map(|item| cx.fixture(item).ok()).collect();
        match (fixtures, whole) {
            (Some(fixtures), _) => plans.push(Items::Fixtures(fixtures)),
            (None, Some(whole)) => {
                cx.approximate("DepthOfEffect: items that are not fixtures or groups are chased pixel by pixel");
                plans.push(Items::Pixels {
                    target: whole,
                    group_size: 1,
                    count: leaves.len().max(1),
                });
            }
            (None, None) => cx.approximate(
                "TargetNodeSelection Individual: an item that is no fixture or group plays nothing",
            ),
        }
    }
    Ok(plans)
}

/// The gradient's color at `position`, its ends held past them.
pub(super) fn color_at(gradient: &Gradient, position: f64) -> Color {
    let stops = &gradient.stops;
    let position = position as f32;
    match stops.iter().position(|stop| stop.position >= position) {
        None => stops.last().map_or(Color::BLACK, |stop| stop.color),
        Some(0) => stops[0].color,
        Some(next) => {
            let (a, b) = (&stops[next - 1], &stops[next]);
            let t = (position - a.position) / (b.position - a.position);
            Color {
                red: a.color.red + (b.color.red - a.color.red) * t,
                green: a.color.green + (b.color.green - a.color.green) * t,
                blue: a.color.blue + (b.color.blue - a.color.blue) * t,
            }
        }
    }
}

/// The part of the gradient from `start` to `end` spread over 0..1, as
/// Vixen's `GetSubGradient`.
pub(super) fn slice(gradient: &Gradient, start: f64, end: f64) -> Gradient {
    if end <= start {
        return solid(color_at(gradient, start));
    }
    let mut stops = vec![GradientStop {
        position: 0.0,
        color: color_at(gradient, start),
    }];
    stops.extend(
        gradient
            .stops
            .iter()
            .filter(|stop| f64::from(stop.position) > start && f64::from(stop.position) < end)
            .map(|stop| GradientStop {
                position: ((f64::from(stop.position) - start) / (end - start)) as f32,
                color: stop.color,
            }),
    );
    stops.push(GradientStop {
        position: 1.0,
        color: color_at(gradient, end),
    });
    Gradient {
        space: gradient.space,
        stops,
    }
}

/// A level that holds over the whole clip.
pub(super) fn flat(level: f64) -> Value {
    let value = level as f32;
    Value::Curve(Curve {
        points: vec![
            CurvePoint {
                position: 0.0,
                value,
            },
            CurvePoint {
                position: 1.0,
                value,
            },
        ],
    })
}

pub(super) fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// `clip` moved to start `start` ms into the effect and last `length` ms,
/// cut at the effect's end.
pub(super) fn span(cx: &Context<'_>, mut clip: ClipSpec, start: f64, length: f64) -> ClipSpec {
    let end = (start + length).min(millis(cx.node.duration));
    clip.start = cx.node.start + Duration::from_secs_f64(start.max(0.0) / 1000.0);
    clip.duration = Duration::from_secs_f64((end - start.max(0.0)).max(0.0) / 1000.0);
    clip
}

/// `EnableDefaultLevel`: every item at `level` for the whole effect, in the
/// static color, the effect's gradient through the effect, or each item's
/// color across the items (Vixen's per-pulse gradient uses the static color).
pub(super) fn background(
    cx: &Context<'_>,
    plans: &[Items],
    handling: ColorHandling,
    gradient: &Gradient,
    static_color: Color,
    level: f64,
) -> Vec<ClipSpec> {
    let set = |target, color| {
        cx.clip(
            target,
            "SetLevel",
            vec![
                ("light_color", Value::Color(color)),
                ("intensity", Value::Float(level)),
            ],
        )
    };
    let mut clips = Vec::new();
    for plan in plans {
        let targets: Vec<FixtureId> = match plan {
            Items::Pixels { target, .. } => vec![*target],
            Items::Fixtures(fixtures) => fixtures.clone(),
        };
        match handling {
            ColorHandling::StaticColor | ColorHandling::GradientForEachPulse => {
                clips.extend(targets.into_iter().map(|target| set(target, static_color)));
            }
            ColorHandling::GradientThroughWholeEffect => {
                clips.extend(targets.into_iter().map(|target| {
                    cx.clip(
                        target,
                        "Pulse",
                        vec![
                            ("gradient", Value::Gradient(gradient.clone())),
                            ("pulse_shape", flat(level)),
                        ],
                    )
                }))
            }
            ColorHandling::ColorAcrossItems => match plan {
                Items::Pixels {
                    target, count: 1, ..
                } => clips.push(set(*target, color_at(gradient, 0.0))),
                // Item k shows the gradient at k / count: a chase whose pulse
                // is as wide as the target lasts the whole clip.
                Items::Pixels {
                    target,
                    group_size,
                    count,
                } => clips.push(cx.clip(
                    *target,
                    "Chase",
                    vec![
                        (
                            "gradient",
                            Value::Gradient(slice(
                                gradient,
                                0.0,
                                (*count as f64 - 1.0) / *count as f64,
                            )),
                        ),
                        ("gradient_mode", Value::Option("AcrossItems")),
                        ("pulse_overlap", Value::Float(*count as f64)),
                        ("chase_position", Value::Curve(ramp().normalized())),
                        ("pulse_shape", flat(level)),
                        ("group_size", Value::Int(*group_size as i64)),
                    ],
                )),
                Items::Fixtures(fixtures) => {
                    let count = fixtures.len() as f64;
                    clips.extend(fixtures.iter().enumerate().map(|(index, target)| {
                        set(*target, color_at(gradient, index as f64 / count))
                    }));
                }
            },
        }
    }
    clips
}

/// Vixen's ramp up, 0 to 100.
pub(super) fn ramp() -> VixenCurve {
    VixenCurve(vec![(0.0, 0.0), (100.0, 100.0)])
}

/// Whether a curve only rises or only falls.
fn monotonic(curve: &VixenCurve) -> bool {
    let mut xs: Vec<f64> = curve.0.iter().map(|(x, _)| x.clamp(0.0, 100.0)).collect();
    xs.sort_by(f64::total_cmp);
    let ys: Vec<f64> = xs.iter().map(|x| curve.at(*x)).collect();
    ys.windows(2).all(|pair| pair[0] <= pair[1]) || ys.windows(2).all(|pair| pair[0] >= pair[1])
}

/// One pulse of Vixen's chase loop: the item, its start and length in ms,
/// and the movement where the next item took over.
struct Pulse {
    item: usize,
    start: f64,
    length: f64,
    leaving: f64,
}

/// Vixen's chase loop (`Chase.cs` `DoRendering`): the item under the
/// movement at each step, a pulse for each item from when it takes over until
/// the next one does, plus the overlap.
fn pulses(movement: &VixenCurve, count: usize, duration: f64, overlap: f64) -> Vec<Pulse> {
    let chase = (duration - overlap).max(1.0);
    let step = (chase / count as f64 / 2.0).clamp(0.25, 2.0);
    let mut out = Vec::new();
    let mut current: Option<(usize, f64)> = None;
    let mut sample = 0_u64;
    loop {
        let t = sample as f64 * step;
        if t > duration {
            break;
        }
        sample += 1;
        let percent = t / chase * 100.0;
        let position = movement.at(percent);
        let item = ((position / 100.0 * count as f64) as usize).min(count - 1);
        if current.is_some_and(|(held, _)| held == item) {
            continue;
        }
        if let Some((held, start)) = current {
            out.push(Pulse {
                item: held,
                start,
                length: t - start + overlap,
                leaving: position,
            });
        }
        current = Some((item, t));
        if percent >= 100.0 {
            break;
        }
    }
    if let Some((item, start)) = current {
        out.push(Pulse {
            item,
            start,
            length: duration - start,
            leaving: movement.at(100.0),
        });
    }
    out
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let movement = cx.curve("ChaseMovement", ramp());
    let gradient = cx.gradient("ColorGradient");
    let handling = cx.choice(
        "ColorHandling",
        ColorHandling::StaticColor,
        ColorHandling::parse,
    );
    let default_level = cx.double("DefaultLevel", 0.0);
    let depth = cx.int("DepthOfEffect", 0);
    // Before EnableDefaultLevel existed a default level above zero applied.
    let enable_default = match cx.text("EnableDefaultLevel") {
        Some(_) => cx.boolean("EnableDefaultLevel", false),
        None => default_level > 0.0,
    };
    let extend_end = cx.boolean("ExtendPulseToEnd", false);
    let extend_start = cx.boolean("ExtendPulseToStart", false);
    let pulse = cx.curve("PulseCurve", ramp());
    let overlap = cx.int("PulseOverlap", 0) as f64;
    let static_color = cx.color("StaticColor", WHITE);
    let selection = cx.choice("TargetNodeSelection", Selection::Group, Selection::parse);
    let plans = plan(cx, depth, selection)?;

    let duration = millis(cx.node.duration);
    let shape = Value::Curve(pulse.normalized());
    let rising = movement.at(100.0) >= movement.at(0.0);
    if !monotonic(&movement)
        && plans
            .iter()
            .any(|plan| matches!(plan, Items::Pixels { count: 2.., .. }))
    {
        cx.approximate("ChaseMovement turning back: each pixel item pulses on its first pass only");
    }
    // The three gradient modes hold every segment of the pulse, the static
    // color only its first and last; Donder holds the first and last.
    if handling != ColorHandling::StaticColor {
        let mut breaks: Vec<f64> = pulse
            .0
            .iter()
            .map(|(x, _)| x.clamp(0.0, 100.0) / 100.0)
            .collect();
        if handling == ColorHandling::GradientForEachPulse {
            breaks.extend(gradient.stops.iter().map(|stop| f64::from(stop.position)));
        }
        let lit = |at: f64| {
            let level = pulse.at(at * 100.0) / 100.0;
            let color = if handling == ColorHandling::GradientForEachPulse {
                color_at(&gradient, at)
            } else {
                WHITE
            };
            [color.red, color.green, color.blue].map(|channel| f64::from(channel) * level)
        };
        let below = |held: [f64; 3], at: f64| {
            lit(at)
                .iter()
                .zip(held)
                .all(|(value, held)| *value <= held + 1e-6)
        };
        if extend_start
            && !breaks
                .iter()
                .filter(|at| **at < 1.0)
                .all(|at| below(lit(0.0), *at))
        {
            cx.approximate("ExtendPulseToStart: holds the pulse's first level, not each segment's");
        }
        if extend_end
            && !breaks
                .iter()
                .filter(|at| **at > 0.0)
                .all(|at| below(lit(1.0), *at))
        {
            cx.approximate("ExtendPulseToEnd: holds the pulse's last level, not each segment's");
        }
    }

    let mut clips = Vec::new();
    if enable_default && default_level > 0.0 {
        clips.extend(background(
            cx,
            &plans,
            handling,
            &gradient,
            static_color,
            default_level,
        ));
    }
    for plan in &plans {
        match plan {
            Items::Pixels {
                target, count: 1, ..
            } => {
                let colors = match handling {
                    ColorHandling::StaticColor => solid(static_color),
                    ColorHandling::GradientForEachPulse
                    | ColorHandling::GradientThroughWholeEffect => gradient.clone(),
                    ColorHandling::ColorAcrossItems => {
                        solid(color_at(&gradient, movement.at(100.0) / 100.0))
                    }
                };
                clips.push(cx.clip(
                    *target,
                    "Pulse",
                    vec![
                        ("gradient", Value::Gradient(colors)),
                        ("pulse_shape", shape.clone()),
                    ],
                ));
            }
            Items::Pixels {
                target,
                group_size,
                count,
            } => {
                let n = *count as f64;
                let colors = match handling {
                    ColorHandling::StaticColor => solid(static_color),
                    ColorHandling::GradientForEachPulse
                    | ColorHandling::GradientThroughWholeEffect => gradient.clone(),
                    // Vixen colors each item where the movement leaves it.
                    ColorHandling::ColorAcrossItems => {
                        let (first, last) = (movement.at(0.0), movement.at(100.0));
                        if (rising && (first > 0.0 || last < 100.0))
                            || (!rising && (first < 100.0 || last > 0.0))
                        {
                            cx.approximate("ColorAcrossItems: the end items' colors of a movement short of the ends");
                        }
                        if rising {
                            slice(&gradient, 1.0 / n, 1.0)
                        } else {
                            slice(&gradient, 0.0, (n - 1.0) / n)
                        }
                    }
                };
                // The overlap's share of the effect, as pixels of an even chase.
                let share = 1.0 - (duration - overlap).max(1.0) / duration;
                let pulse_overlap = 1.0 + share * (n - 1.0);
                if pulse_overlap > 100000.0 {
                    cx.approximate("PulseOverlap: wider than 100000 items");
                }
                clips.push(cx.clip(
                    *target,
                    "Chase",
                    vec![
                        ("gradient", Value::Gradient(colors)),
                        ("gradient_mode", handling.mode()),
                        ("pulse_overlap", Value::Float(pulse_overlap)),
                        ("chase_position", Value::Curve(movement.normalized())),
                        ("pulse_shape", shape.clone()),
                        ("dwell", Value::Bool(true)),
                        ("hold_before", Value::Bool(extend_start)),
                        ("hold_after", Value::Bool(extend_end)),
                        ("group_size", Value::Int(*group_size as i64)),
                    ],
                ));
            }
            Items::Fixtures(fixtures) => {
                for pulse_at in pulses(&movement, fixtures.len(), duration, overlap) {
                    let target = fixtures[pulse_at.item];
                    let (start, end) = (
                        pulse_at.start,
                        (pulse_at.start + pulse_at.length).min(duration),
                    );
                    let solid_color = match handling {
                        ColorHandling::StaticColor => Some(static_color),
                        ColorHandling::ColorAcrossItems => {
                            Some(color_at(&gradient, pulse_at.leaving / 100.0))
                        }
                        _ => None,
                    };
                    let colors = match (handling, solid_color) {
                        (_, Some(color)) => solid(color),
                        (ColorHandling::GradientThroughWholeEffect, None) => {
                            slice(&gradient, start / duration, end / duration)
                        }
                        _ => gradient.clone(),
                    };
                    let whole = cx.clip(
                        target,
                        "Pulse",
                        vec![
                            ("gradient", Value::Gradient(colors)),
                            ("pulse_shape", shape.clone()),
                        ],
                    );
                    clips.push(span(cx, whole, start, end - start));
                    // Holds before and after the pulse.
                    for (held, from, to, at) in [
                        (extend_start, 0.0, start, 0.0),
                        (extend_end, end, duration, 1.0),
                    ] {
                        let level = pulse.at(at * 100.0) / 100.0;
                        if !held || level <= 0.0 || to <= from {
                            continue;
                        }
                        let hold = match (handling, solid_color) {
                            (ColorHandling::GradientThroughWholeEffect, _) => cx.clip(
                                target,
                                "Pulse",
                                vec![
                                    (
                                        "gradient",
                                        Value::Gradient(slice(
                                            &gradient,
                                            from / duration,
                                            to / duration,
                                        )),
                                    ),
                                    ("pulse_shape", flat(level)),
                                ],
                            ),
                            (_, color) => cx.clip(
                                target,
                                "SetLevel",
                                vec![
                                    (
                                        "light_color",
                                        Value::Color(
                                            color.unwrap_or_else(|| color_at(&gradient, at)),
                                        ),
                                    ),
                                    ("intensity", Value::Float(level)),
                                ],
                            ),
                        };
                        clips.push(span(cx, hold, from, to - from));
                    }
                }
            }
        }
    }
    Ok(clips)
}
