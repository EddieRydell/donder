//! Vixen's old Nutcracker effect: one of twenty sub-effects drawn on the
//! target's strings, x the string and y the pixel along it from the string's
//! first element (Horizontal swaps them), stepped at 20 frames a second with
//! `State = frame * Speed`. Each sub-effect plays as the standard library's
//! likeness, at Nutcracker's rates over Donder's continuous time.

use super::{Context, Outcome};
use crate::vixen::contract;
use crate::vixen::sequence::clip::Value;
use crate::vixen::sequence::report::Drop;
use crate::vixen::sequence::values::{self, BadValue, WHITE};
use crate::xml::Element;
use donder_language::{
    values::Color, values::Curve, values::CurvePoint, values::Gradient, values::GradientSpace,
    values::GradientStop,
};
use donder_model::FixtureId;

/// Nutcracker's frame, in seconds.
const FRAME: f64 = 0.05;

/// `NutcrackerEffects.Effects`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    Bars,
    Butterfly,
    ColorWash,
    Fire,
    Fireworks,
    Garlands,
    Life,
    Meteors,
    Movie,
    Picture,
    PictureTile,
    Snowflakes,
    Snowstorm,
    Spirals,
    Spirograph,
    Text,
    Tree,
    Twinkles,
    Curtain,
    Glediator,
}

impl Effect {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "Bars" => Self::Bars,
            "Butterfly" => Self::Butterfly,
            "ColorWash" => Self::ColorWash,
            "Fire" => Self::Fire,
            "Fireworks" => Self::Fireworks,
            "Garlands" => Self::Garlands,
            "Life" => Self::Life,
            "Meteors" => Self::Meteors,
            "Movie" => Self::Movie,
            "Picture" => Self::Picture,
            "PictureTile" => Self::PictureTile,
            "Snowflakes" => Self::Snowflakes,
            "Snowstorm" => Self::Snowstorm,
            "Spirals" => Self::Spirals,
            "Spirograph" => Self::Spirograph,
            "Text" => Self::Text,
            "Tree" => Self::Tree,
            "Twinkles" => Self::Twinkles,
            "Curtain" => Self::Curtain,
            "Glediator" => Self::Glediator,
            _ => return None,
        })
    }
}

/// `NutcrackerEffects.PreviewType`: the editor's preview only.
#[derive(Clone, Copy)]
enum PreviewType {
    None,
    Tree90,
    Tree180,
    Tree270,
    Tree360,
    Arch,
    HorizontalLine,
    VerticalLine,
    Grid,
    Cane,
}

impl PreviewType {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "None" => Self::None,
            "Tree90" => Self::Tree90,
            "Tree180" => Self::Tree180,
            "Tree270" => Self::Tree270,
            "Tree360" => Self::Tree360,
            "Arch" => Self::Arch,
            "HorizontalLine" => Self::HorizontalLine,
            "VerticalLine" => Self::VerticalLine,
            "Grid" => Self::Grid,
            "Cane" => Self::Cane,
            _ => return None,
        })
    }
}

/// What every sub-effect reads.
struct Nut {
    target: FixtureId,
    /// State units a frame.
    speed: f64,
    /// The buffer's width and height in cells.
    w: f64,
    h: f64,
    /// The active palette colors in slot order; White when none is active.
    palette: Vec<Color>,
    /// The effect's length in seconds.
    duration: f64,
    fit_to_time: bool,
    seed: f64,
    positioning: Value,
}

impl Nut {
    fn count(&self) -> usize {
        self.palette.len()
    }

    /// `Palette.GetColor(i)`: White past the active colors.
    fn color(&self, index: usize) -> Color {
        self.palette.get(index).copied().unwrap_or(WHITE)
    }

    fn flat(&self) -> Value {
        Value::Gradients(
            self.palette
                .iter()
                .map(|color| values::solid(*color))
                .collect(),
        )
    }
}

pub(super) fn map(cx: &mut Context<'_>) -> Outcome {
    let data = contract::field(cx.data, "NutcrackerData").unwrap_or(cx.data);
    let seed = seed(cx.text("ModuleInstanceId").unwrap_or_default());
    let mut cx = Context {
        effect: cx.effect.clone(),
        data,
        node: cx.node,
        targets: cx.targets,
        names: cx.names,
        frame: cx.frame,
        marks: cx.marks,
        profile: cx.profile,
        project: cx.project,
        version: cx.version,
        audio: cx.audio.as_deref_mut(),
        report: &mut *cx.report,
    };
    let cx = &mut cx;
    let effect = cx.choice("CurrentEffect", Effect::Bars, Effect::parse);
    match cx.choice("PreviewType", PreviewType::Tree180, PreviewType::parse) {
        PreviewType::None
        | PreviewType::Tree90
        | PreviewType::Tree180
        | PreviewType::Tree270
        | PreviewType::Tree360
        | PreviewType::Arch
        | PreviewType::HorizontalLine
        | PreviewType::VerticalLine
        | PreviewType::Grid
        | PreviewType::Cane => {}
    }
    // The editor's preview pixel size.
    let _ = cx.int("PixelSize", 2);
    let speed = cx.int("Speed", 5) as f64;
    let horizontal = match cx.text("StringOrienation") {
        None | Some("Vertical") => false,
        Some("Horizontal") => true,
        Some(other) => {
            let other = other.to_string();
            cx.unreadable(BadValue {
                field: "StringOrienation".into(),
                value: other,
            });
            false
        }
    };
    let fit_to_time = cx.boolean("FitToTime", false);
    let palette = palette(cx);
    if effect == Effect::Life {
        let _ = (cx.int("Life_CellsToStart", 50), cx.int("Life_Type", 1));
        return Err(Drop::Life);
    }
    if effect == Effect::Movie {
        let _ = cx.text("Movie_DataPath");
        let _ = (
            cx.int("Movie_PlaybackSpeed", 0),
            cx.int("Movie_MovementDirection", 0),
        );
        return Err(Drop::Video);
    }
    let target = cx.target()?;
    let orientation = if horizontal { "Horizontal" } else { "Vertical" };
    let strings = cx
        .target_node()
        .map(|node| cx.targets.strings(node))
        .unwrap_or_default();
    let string_count = strings.len() as f64;
    let string_length = strings
        .iter()
        .map(|(_, leaves)| leaves.len())
        .max()
        .unwrap_or(0) as f64;
    let (w, h) = if horizontal {
        (string_length, string_count)
    } else {
        (string_count, string_length)
    };
    let duration = cx.node.duration.as_secs_f64();
    // No whole frame, or no strings: Nutcracker draws nothing.
    if (duration / FRAME).floor() <= 0.0 || w < 1.0 || h < 1.0 {
        return Err(Drop::Dark);
    }
    let nut = Nut {
        target,
        speed,
        w,
        h,
        palette,
        duration,
        fit_to_time,
        seed,
        positioning: cx.positioning(orientation),
    };
    match effect {
        Effect::Bars => bars(cx, &nut),
        Effect::Butterfly => butterfly(cx, &nut),
        Effect::ColorWash => color_wash(cx, &nut),
        Effect::Fire => fire(cx, &nut),
        Effect::Fireworks => fireworks(cx, &nut),
        Effect::Garlands => garlands(cx, &nut),
        Effect::Meteors => meteors(cx, &nut),
        Effect::Snowflakes => snowflakes(cx, &nut),
        Effect::Snowstorm => snowstorm(cx, &nut),
        Effect::Spirals => spirals(cx, &nut),
        Effect::Spirograph => spirograph(cx, &nut),
        Effect::Text => text(cx, &nut),
        Effect::Tree => tree(cx, &nut),
        Effect::Twinkles => twinkles(cx, &nut),
        Effect::Curtain => curtain(cx, &nut),
        Effect::Picture => picture(cx, &nut),
        Effect::PictureTile => picture_tile(cx, &nut),
        Effect::Glediator => glediator(cx, &nut),
        Effect::Life | Effect::Movie => unreachable!("dropped above"),
    }
}

/// A random seed from the effect's instance id.
fn seed(id: &str) -> f64 {
    let hash = id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    (hash % 1_000_000) as f64
}

/// The `Palette`: six colors and whether each is active.
fn palette(cx: &mut Context<'_>) -> Vec<Color> {
    const DEFAULT: [(u32, bool); 6] = [
        (0xFF0000, true),
        (0x008000, true),
        (0x0000FF, false),
        (0xFFFF00, false),
        (0x000000, false),
        (0xFFFFFF, false),
    ];
    let Some(palette) = contract::field(cx.data, "Palette") else {
        return DEFAULT
            .iter()
            .filter(|(_, active)| *active)
            .map(|(rgb, _)| Color::from_bytes([(rgb >> 16) as u8, (rgb >> 8) as u8, *rgb as u8]))
            .collect();
    };
    let colors: Vec<&Element> = contract::field(palette, "_colors")
        .map(|list| list.children("Color").collect())
        .unwrap_or_default();
    let active: Vec<&Element> = contract::field(palette, "_colorsActive")
        .map(|list| list.children("boolean").collect())
        .unwrap_or_default();
    let mut out = Vec::new();
    for (color, active) in colors.iter().zip(&active) {
        match active.text.trim() {
            "true" => {}
            "false" => continue,
            other => {
                let other = other.to_string();
                cx.unreadable(BadValue {
                    field: "Palette._colorsActive".into(),
                    value: other,
                });
                continue;
            }
        }
        match drawing_color(color) {
            Ok(color) => out.push(color),
            Err(error) => cx.unreadable(error),
        }
    }
    if colors.len() != active.len() {
        cx.unreadable(BadValue {
            field: "Palette".into(),
            value: format!("{} colors, {} flags", colors.len(), active.len()),
        });
    }
    if out.is_empty() {
        out.push(WHITE);
    }
    out
}

/// A copy of `element`, which the color reader takes by its parent.
fn copy(element: &Element) -> Element {
    Element {
        name: element.name.clone(),
        attributes: element.attributes.clone(),
        children: element.children.iter().map(copy).collect(),
        text: element.text.clone(),
    }
}

/// One `System.Drawing.Color` of a list. A named color that is not a known
/// one (`state` 8) has its ARGB value.
fn drawing_color(color: &Element) -> Result<Color, BadValue> {
    let state = contract::text(color, "state")
        .and_then(|text| text.trim().parse::<i64>().ok())
        .unwrap_or_default();
    if state & 3 == 0 && state != 0 {
        let value = contract::text(color, "value")
            .and_then(|text| text.trim().parse::<i64>().ok())
            .unwrap_or_default();
        if value == 0 {
            return Err(BadValue {
                field: "Palette".into(),
                value: format!("state {state}"),
            });
        }
        let rgb = value as u32;
        return Ok(Color::from_bytes([
            (rgb >> 16) as u8,
            (rgb >> 8) as u8,
            rgb as u8,
        ]));
    }
    let holder = Element {
        name: String::new(),
        attributes: Vec::new(),
        children: vec![copy(color)],
        text: String::new(),
    };
    values::drawing_color(&holder, &color.name)
}

fn stops(stops: impl IntoIterator<Item = (f64, Color)>) -> Gradient {
    Gradient {
        space: GradientSpace::LinearRgb,
        stops: stops
            .into_iter()
            .map(|(position, color)| GradientStop {
                position: position as f32,
                color,
            })
            .collect(),
    }
}

/// `GetMultiColorBlend` as a gradient: the active colors evenly from 0 to 1,
/// or with `circular` from 0 to (count - 1) / count and the first again at 1.
fn blend(nut: &Nut, circular: bool) -> Gradient {
    let count = nut.count();
    if count <= 1 {
        return values::solid(nut.color(0));
    }
    let span = if circular { count } else { count - 1 } as f64;
    let mut list: Vec<(f64, Color)> = nut
        .palette
        .iter()
        .enumerate()
        .map(|(k, color)| (k as f64 / span, *color))
        .collect();
    if circular {
        list.push((1.0, nut.color(0)));
    }
    stops(list)
}

/// The active colors as equal hard bands from 0 to 1.
fn bands(nut: &Nut) -> Gradient {
    let count = nut.count() as f64;
    stops(
        nut.palette
            .iter()
            .enumerate()
            .flat_map(|(k, color)| [(k as f64 / count, *color), ((k + 1) as f64 / count, *color)]),
    )
}

fn mix(a: Color, b: Color, t: f64) -> Color {
    let t = t as f32;
    Color {
        red: a.red + (b.red - a.red) * t,
        green: a.green + (b.green - a.green) * t,
        blue: a.blue + (b.blue - a.blue) * t,
    }
}

/// The part of `gradient` from 0 to `end`, stretched over 0..1.
fn head(gradient: &Gradient, end: f64) -> Gradient {
    let mut list: Vec<(f64, Color)> = Vec::new();
    for pair in gradient.stops.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        let (pa, pb) = (f64::from(a.position), f64::from(b.position));
        if pa <= end {
            list.push((pa / end, a.color));
        }
        if pa < end && pb > end {
            list.push((1.0, mix(a.color, b.color, (end - pa) / (pb - pa))));
        }
    }
    if let Some(last) = gradient.stops.last()
        && f64::from(last.position) <= end
    {
        list.push((f64::from(last.position) / end, last.color));
    }
    stops(list)
}

fn curve(points: impl IntoIterator<Item = (f64, f64)>) -> Curve {
    Curve {
        points: points
            .into_iter()
            .map(|(position, value)| CurvePoint {
                position: position as f32,
                value: value as f32,
            })
            .collect(),
    }
}

fn clip(
    cx: &Context<'_>,
    nut: &Nut,
    effect: &'static str,
    params: Vec<(&'static str, Value)>,
) -> Outcome {
    Ok(vec![cx.clip(nut.target, effect, params)])
}

/// Bars: `Bars_PaletteRepeat` bars per palette color moving 5 * Speed cells a
/// second, or a bar at a time (Speed bars a second) in the alternate
/// directions.
fn bars(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let repeat = cx.int("Bars_PaletteRepeat", 1);
    let direction = cx.int("Bars_Direction", 1);
    let highlight = cx.boolean("Bars_Highlight", false);
    let show_3d = cx.boolean("Bars_3D", false);
    let (name, horizontal, alternate) = match direction {
        0 => ("Up", false, false),
        1 => ("Down", false, false),
        2 => ("Expand", false, false),
        3 => ("Compress", false, false),
        4 => ("Left", true, false),
        5 => ("Right", true, false),
        6 => ("HorizontalExpand", true, false),
        7 => ("HorizontalCompress", true, false),
        8 => ("AlternateUp", false, true),
        9 => ("AlternateDown", false, true),
        10 => ("AlternateLeft", true, true),
        11 => ("AlternateRight", true, true),
        other => {
            cx.unreadable(BadValue {
                field: "Bars_Direction".into(),
                value: other.to_string(),
            });
            ("Up", false, false)
        }
    };
    let bars = (repeat * nut.count() as i64).max(1) as f64;
    let length = if horizontal { nut.w } else { nut.h };
    // A pass moves the bars the grid's length.
    let (motion, speed) = if alternate {
        ("Speed", nut.speed / bars)
    } else if nut.fit_to_time {
        ("Iterations", 0.0)
    } else {
        ("Speed", 5.0 * nut.speed / length)
    };
    clip(
        cx,
        nut,
        "Bars",
        vec![
            ("colors", nut.flat()),
            ("direction", Value::Option(name)),
            ("bar_type", Value::Option("Flat")),
            ("motion", Value::Option(motion)),
            ("iterations", Value::Float(1.0 / repeat.max(1) as f64)),
            ("speed", Value::Float(speed)),
            ("repeat", Value::Int(repeat)),
            ("rotation", Value::Float(0.0)),
            ("highlight", Value::Bool(highlight)),
            ("highlight_size", Value::Float(0.0)),
            ("show_3d", Value::Bool(show_3d)),
            ("intensity", Value::Float(1.0)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Butterfly: style 1 turns its phase 0.2 * Speed radians a second; styles 2
/// and 3 zoom in and out every 20 / Speed seconds.
fn butterfly(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let colors = cx.int("Butterfly_Colors", 1);
    let style = cx.int("Butterfly_Style", 1);
    let chunks = cx.int("Butterfly_BkgrdChunks", 1);
    let skip = cx.int("Butterfly_BkgrdSkip", 2);
    let direction = cx.int("Butterfly_Direction", 0);
    if chunks > 1 && skip == 0 {
        // A division by zero: Nutcracker draws nothing.
        return Err(Drop::Dark);
    }
    let (kind, speed) = match style {
        1 => {
            let rate = 0.2 * nut.speed / 0.48;
            (
                "Type1",
                if direction == 1 {
                    50.0 + rate
                } else {
                    50.0 - rate
                },
            )
        }
        2 | 3 => {
            cx.approximate("Butterfly_Style 2/3: zoom peaks at half the height");
            (
                if style == 2 { "Type2" } else { "Type3" },
                50.0 - nut.speed / 3.2,
            )
        }
        _ => {
            // Every cell has value 0: the first color, or off when chunked.
            if chunks > 1 {
                return Err(Drop::Dark);
            }
            let color = if colors == 0 {
                Color {
                    red: 1.0,
                    green: 0.0,
                    blue: 0.0,
                }
            } else {
                nut.color(0)
            };
            return clip(
                cx,
                nut,
                "SetLevel",
                vec![
                    ("light_color", Value::Color(color)),
                    ("intensity", Value::Float(1.0)),
                ],
            );
        }
    };
    if colors == 0 {
        cx.approximate("Butterfly_Colors rainbow: hues past red held, not wrapped");
    }
    clip(
        cx,
        nut,
        "Butterfly",
        vec![
            ("gradient", Value::Gradient(blend(nut, false))),
            ("butterfly_type", Value::Option(kind)),
            (
                "color_scheme",
                Value::Option(if colors == 0 { "Rainbow" } else { "Gradient" }),
            ),
            ("motion", Value::Option("Speed")),
            ("speed", Value::Float(speed)),
            ("repeat", Value::Int(1)),
            ("background_chunks", Value::Int(chunks.max(1))),
            ("background_skips", Value::Int(skip.max(1))),
            ("use_base_color", Value::Bool(false)),
            ("intensity", Value::Float(1.0)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Color Wash: one palette color every 10 / Speed seconds, blending back to
/// the first, held after `(colors - 1) * ColorWash_Count` colors when the
/// count is under 10; fades on value only, peaked at the buffer's center.
fn color_wash(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let count = cx.int("ColorWash_Count", 1);
    let horizontal_fade = cx.boolean("ColorWash_FadeHorizontal", false);
    let vertical_fade = cx.boolean("ColorWash_FadeVertical", false);
    let colors = nut.count();
    // Cycling forever: the circular blend, one color every 10 / Speed seconds.
    let cycling = count >= 10 && colors > 1 && nut.speed > 0.0;
    let gradient = if cycling {
        blend(nut, true)
    } else if colors <= 1 || nut.speed <= 0.0 {
        values::solid(nut.color(0))
    } else {
        // The stops of the wash over the clip, one a color.
        let step = 10.0 / nut.speed / nut.duration;
        let hold = (count < 10).then(|| (colors as i64 - 1) * count.max(0));
        let mut list: Vec<(f64, Color)> = Vec::new();
        let mut k: i64 = 0;
        loop {
            let position = k as f64 * step;
            list.push((position, nut.color(k as usize % colors)));
            if hold == Some(k) {
                // `blend(count % 2)`: the first color, or the last.
                let held = if count % 2 == 0 {
                    nut.color(0)
                } else {
                    nut.color(colors - 1)
                };
                list.push((position, held));
                break;
            }
            if position >= 1.0 {
                break;
            }
            k += 1;
        }
        // Cut at the clip's end.
        if let [.., before, last] = list.as_slice()
            && last.0 > 1.0
            && before.0 < 1.0
        {
            let at_end = mix(before.1, last.1, (1.0 - before.0) / (last.0 - before.0));
            list.pop();
            list.push((1.0, at_end));
        }
        list.retain(|(position, _)| *position <= 1.0);
        stops(list)
    };
    clip(
        cx,
        nut,
        "Colorwash",
        vec![
            ("gradient", Value::Gradient(gradient)),
            ("wash_type", Value::Option("Center")),
            (
                "motion",
                Value::Option(if cycling { "Speed" } else { "Iterations" }),
            ),
            ("iterations", Value::Float(1.0)),
            ("speed", Value::Float(5.0 * nut.speed / colors as f64)),
            ("horizontal_fade", Value::Bool(horizontal_fade)),
            ("vertical_fade", Value::Bool(vertical_fade)),
            ("shimmer", Value::Bool(false)),
            ("intensity", Value::Float(1.0)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Fire: burns from each string's first pixel, dying out at about
/// `Fire_Height / 95` of the buffer, hue shifted by `Fire_Hue` percent; it
/// ignores Speed.
fn fire(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let height = match cx.int("Fire_Height", 50) {
        ..1 => 50,
        height => height,
    };
    let hue = cx.int("Fire_Hue", 0).max(0);
    if hue > 0 {
        cx.approximate("Fire_Hue: shifts every hue, held at 1, not only past red, wrapping");
    }
    cx.approximate("Fire: smooth flames, not redrawn at random every frame");
    clip(
        cx,
        nut,
        "Fire",
        vec![
            // From each string's first pixel, or the first string when
            // Horizontal.
            ("location", Value::Option("Bottom")),
            (
                "height",
                Value::Float((height as f64 / 95.0).clamp(0.01, 1.0)),
            ),
            ("hue_shift", Value::Float(hue as f64 / 100.0)),
            ("intensity", Value::Float(1.0)),
            ("random_seed", Value::Float(nut.seed)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a.abs() } else { gcd(b, a % b) }
}

/// Fireworks: a burst every `101 - Fireworks_Explosions` state units, its
/// `Fireworks_Particles` particles flying up to `Fireworks_Velocity` cells a
/// frame and fading out over `Fireworks_Fade / 2` frames.
fn fireworks(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let explosions = cx.int("Fireworks_Explosions", 5);
    let particles = cx.int("Fireworks_Particles", 20);
    let velocity = cx.int("Fireworks_Velocity", 50) as f64;
    let fade = cx.int("Fireworks_Fade", 50) as f64;
    let spread = |size: f64| (0.75 * size) as i64 - (0.25 * size) as i64;
    if spread(nut.w) == 0 || spread(nut.h) == 0 || fade <= 0.0 || particles <= 0 {
        return Err(Drop::Dark);
    }
    let period = 101 - explosions;
    let period = if period < 1 {
        cx.approximate("Fireworks_Explosions: over 100 played as 100");
        1
    } else {
        period
    };
    let speed = nut.speed as i64;
    let interval = if speed <= 0 {
        cx.approximate("Fireworks Speed 0: a still burst every frame, played as moving bursts");
        1
    } else {
        period / gcd(speed, period)
    };
    let frames = (nut.duration / FRAME).floor();
    let bursts = (frames / interval as f64).ceil();
    if bursts > 100.0 {
        cx.approximate("Fireworks_Explosions: over 100 bursts played as 100");
    }
    if particles > 100 {
        cx.approximate("Fireworks_Particles: over 100 played as 100");
    }
    // Life in frames, then cells into the library's units.
    let life = fade / 2.0;
    let unit = if nut.positioning == Value::Option("Locations") {
        100.0 / nut.w.max(nut.h)
    } else {
        1.0
    };
    cx.approximate("Fireworks: bursts spaced evenly with jitter, particles drawn as arcs");
    clip(
        cx,
        nut,
        "Fireworks",
        vec![
            ("colors", nut.flat()),
            ("color_type", Value::Option("Standard")),
            ("source", Value::Option("RandomExplosions")),
            ("explosion_marks", Value::Marks(None)),
            ("explosions", Value::Int(bursts as i64)),
            ("random_reach", Value::Bool(false)),
            ("reach", Value::Float(velocity * life * unit)),
            ("random_particles", Value::Bool(false)),
            ("particles", Value::Int(particles)),
            ("particle_life", Value::Float(FRAME * life)),
            ("fall", Value::Float(4e-5 * life * life * life / 3.0 * unit)),
            ("intensity", Value::Float(1.0)),
            ("random_seed", Value::Float(nut.seed)),
        ],
    )
}

/// Garlands: rings falling at 5 * Speed cells a second toward each string's
/// first pixel, stacking from its far end, the stack clearing every
/// `0.2 * H * spacing / Speed` seconds.
fn garlands(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let kind = cx.int("Garland_Type", 1);
    let spacing = cx.int("Garland_Spacing", 1);
    let kind = match kind {
        0 => "Type0",
        1 => "Type1",
        2 => "Type2",
        3 => "Type3",
        4 => "Type4",
        other => {
            cx.unreadable(BadValue {
                field: "Garland_Type".into(),
                value: other.to_string(),
            });
            "Type1"
        }
    };
    let donder_spacing = (spacing - 1) as f64 / 0.19;
    if !(0.0..=100.0).contains(&donder_spacing) {
        cx.approximate("Garland_Spacing: outside 1..20 held");
    }
    // The library's Up stacks ring 0 at the far end of each string and drops
    // the rings toward its first pixel, `speed` rows a second.
    clip(
        cx,
        nut,
        "Garlands",
        vec![
            ("colors", nut.flat()),
            ("direction", Value::Option("Up")),
            ("garland_type", Value::Option(kind)),
            ("motion", Value::Option("Speed")),
            ("speed", Value::Float(5.0 * nut.speed)),
            ("spacing", Value::Float(donder_spacing)),
            ("intensity", Value::Float(1.0)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Meteors: `W * Meteor_Count / 100` new meteors a frame falling toward each
/// string's first pixel at 5 * (Speed + 1) cells a second, tails
/// `Meteor_TrailLength` percent of the height fading out behind them.
fn meteors(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let colors = match cx.int("Meteor_Colors", 1) {
        ..0 => 1,
        colors => colors,
    };
    let count = match cx.int("Meteor_Count", 10) {
        ..1 => 10,
        count => count,
    };
    let trail = match cx.int("Meteor_TrailLength", 8) {
        ..1 => 8,
        trail => trail,
    };
    let (color_type, gradients) = match colors {
        0 => {
            cx.approximate("Meteor_Colors rainbow: a hue a meteor, not a sparkle a pixel");
            ("Rainbow", nut.flat())
        }
        1 => (
            "Range",
            Value::Gradients(vec![
                values::solid(nut.color(0)),
                values::solid(nut.color(1)),
            ]),
        ),
        2 => ("Palette", nut.flat()),
        // An unset color: black meteors.
        _ => return Err(Drop::Dark),
    };
    let new = (nut.w as i64 * count / 100) as f64;
    if new <= 0.0 {
        return Err(Drop::Dark);
    }
    let tail_length = (trail - 1) as f64 / 0.99;
    let length = 1.0 + tail_length.min(100.0) * 0.99;
    let tail = (if nut.h < 10.0 {
        length / 10.0
    } else {
        nut.h * length / 100.0
    })
    .max(1.0);
    let speed = 2.5 * (nut.speed + 1.0);
    let span = nut.w + nut.h + tail;
    let slots = (10.0 * new * span / speed - 1.0) / 1.99;
    if slots > 100.0 {
        cx.approximate("Meteor_Count: more meteors than the library's 100 count");
    }
    if speed > 100.0 {
        cx.approximate("Speed: faster than the library's Meteors");
    }
    cx.approximate("Meteors: enter from the edge, not anywhere in the upper part");
    clip(
        cx,
        nut,
        "Meteors",
        vec![
            ("colors", gradients),
            ("tail_taper", Value::Curve(curve([(0.0, 1.0), (1.0, 0.0)]))),
            (
                "ground_level",
                Value::Curve(curve([(0.0, 0.0), (1.0, 0.0)])),
            ),
            ("ground_color", Value::Gradient(values::solid(Color::BLACK))),
            ("color_type", Value::Option(color_type)),
            ("meteor_effect", Value::Option("Falling")),
            ("direction", Value::Int(180)),
            ("speed", Value::Float(speed)),
            ("speed_variation", Value::Float(0.0)),
            ("count", Value::Float(slots)),
            ("tail_length", Value::Float(tail_length)),
            ("random_brightness", Value::Bool(false)),
            ("intensity", Value::Float(1.0)),
            ("random_seed", Value::Float(nut.seed)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Snowflakes: `Snowflakes_Max` flakes in a wrapping field, two copies of it
/// drifting down and sideways at 2 * Speed and Speed cells a second.
fn snowflakes(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let max = cx.int("Snowflakes_Max", 0);
    let kind = cx.int("Snowflakes_Type", 0);
    if max <= 0 || nut.h <= 3.0 {
        return Err(Drop::Dark);
    }
    // The flake kind, and its arms' reach in cells.
    let (flake, reach) = match kind {
        0 => {
            cx.approximate("Snowflakes_Type random: from nine kinds, not five");
            ("Random", 2.0)
        }
        1 => ("Single", 0.0),
        2 => ("Five", 1.0),
        3 => {
            cx.approximate("Snowflakes_Type 3: vertical only");
            ("Three", 1.0)
        }
        4 => ("Nine", 2.0),
        5 => ("Thirteen", 2.0),
        // No shape.
        _ => return Err(Drop::Dark),
    };
    let span = nut.w + nut.h + 4.0 * reach;
    let count = (2.0 * max as f64 * span / nut.h - 1.0) / 0.99;
    if count > 100.0 {
        cx.approximate("Snowflakes_Max: more flakes than the library's 100 count");
    }
    cx.approximate("Snowflakes: random trips, not a fixed wrapping field");
    clip(
        cx,
        nut,
        "Snowflakes",
        vec![
            (
                "outer_colors",
                Value::Gradients(vec![values::solid(nut.color(1))]),
            ),
            (
                "inner_colors",
                Value::Gradients(vec![values::solid(nut.color(0))]),
            ),
            ("flake_type", Value::Option(flake)),
            ("color_type", Value::Option("Palette")),
            (
                "snowflake_effect",
                Value::Variant(
                    "RandomDirection",
                    vec![
                        ("min_direction", Value::Int(153)),
                        ("max_direction", Value::Int(207)),
                    ],
                ),
            ),
            (
                "speed",
                Value::Float(((0.559 * nut.speed - 1.0) / 0.59).max(0.0)),
            ),
            ("speed_variation", Value::Float(0.0)),
            ("count", Value::Float(count)),
            ("random_brightness", Value::Bool(false)),
            ("snow_build_up", Value::Bool(false)),
            ("intensity", Value::Float(1.0)),
            ("random_seed", Value::Float(nut.seed)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Snowstorm: flakes on random walks trailing `Snowstorm_TrailLength` points,
/// in colors between the first two palette colors.
fn snowstorm(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let flakes = cx.int("Snowstorm_MaxFlakes", 10);
    let trail = cx.int("Snowstorm_TrailLength", 10);
    let area = nut.w * nut.h;
    let items = (area as i64 * flakes / 2000 + 1) as f64;
    let tail = (area as i64 * trail / 2000 + 2) as f64;
    cx.approximate("Snowstorm: random walks played as drifting meteors");
    // Each item steps one cell, or two for every third item, with
    // probability Speed / 20 a frame: about 1.33 * Speed cells a second.
    let speed = (1.33 * nut.speed / 2.0).min(100.0);
    let span = nut.w + nut.h + tail;
    let count = (items * span / nut.h.max(nut.w) - 1.0) / 1.99;
    clip(
        cx,
        nut,
        "Meteors",
        vec![
            (
                "colors",
                Value::Gradients(vec![
                    values::solid(nut.color(0)),
                    values::solid(nut.color(1)),
                ]),
            ),
            ("tail_taper", Value::Curve(curve([(0.0, 1.0), (1.0, 0.0)]))),
            (
                "ground_level",
                Value::Curve(curve([(0.0, 0.0), (1.0, 0.0)])),
            ),
            ("ground_color", Value::Gradient(values::solid(Color::BLACK))),
            ("color_type", Value::Option("Range")),
            ("meteor_effect", Value::Option("Falling")),
            ("direction", Value::Int(180)),
            ("speed", Value::Float(speed)),
            ("speed_variation", Value::Float(speed / 2.0)),
            ("count", Value::Float(count)),
            (
                "tail_length",
                Value::Float((100.0 * tail / nut.h - 1.0) / 0.99),
            ),
            ("random_brightness", Value::Bool(false)),
            ("intensity", Value::Float(1.0)),
            ("random_seed", Value::Float(nut.seed)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Spirals: `colors * Spirals_PaletteRepeat` strands twisting
/// `Spirals_Rotation` strings over the height, shifting 2 * Speed *
/// `Spirals_Direction` strings a second.
fn spirals(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let repeat = match cx.int("Spirals_PaletteRepeat", 1) {
        0 => 1,
        repeat => repeat,
    };
    let direction = cx.int("Spirals_Direction", 1);
    let rotation = cx.int("Spirals_Rotation", 20) as f64;
    let thickness = cx.int("Spirals_Thickness", 60);
    let blend_colors = cx.boolean("Spirals_Blend", false);
    let show_3d = cx.boolean("Spirals_3D", false);
    let count = nut.count() as i64 * repeat;
    if (nut.w as i64) < count {
        cx.approximate("Spirals: more spirals than strings");
    }
    let direction_name = match direction.signum() {
        1 => "Forward",
        -1 => "Backwards",
        _ => "None",
    };
    // The library leans its strands `rotation * 3 - 150` strings over the
    // height, as Nutcracker's `Spirals_Rotation`.
    let twist = (rotation + 150.0) / 3.0;
    if !(0.0..=100.0).contains(&twist) {
        cx.approximate("Spirals_Rotation: outside -150..150 held");
    }
    // Nutcracker's 3D is bright at a strand's low side unless the twist is
    // negative; the library's unless it runs Backwards.
    if show_3d && ((rotation < 0.0) != (direction_name != "Backwards")) {
        cx.approximate("Spirals_3D: bright side follows the direction");
    }
    let cycles = 2.0 * nut.speed * direction.abs() as f64 * nut.duration / nut.w;
    if cycles > 1000.0 {
        cx.approximate("Spirals Speed: over 1000 turns a clip held");
    }
    let colors = if blend_colors {
        Value::Gradients(vec![blend(nut, false); nut.count()])
    } else {
        nut.flat()
    };
    clip(
        cx,
        nut,
        "Spiral",
        vec![
            ("colors", colors),
            ("motion", Value::Option("Iterations")),
            ("direction", Value::Option(direction_name)),
            ("iterations", Value::Float(cycles)),
            ("repeat", Value::Int(repeat)),
            ("rotation", Value::Float(twist)),
            // The library's strands are `w / count * (1 + thickness * 0.99) / 100 + 1` wide.
            ("thickness", Value::Float((thickness - 1) as f64 / 0.99)),
            ("grow", Value::Bool(false)),
            ("shrink", Value::Bool(false)),
            ("blend", Value::Bool(blend_colors)),
            ("show_3d", Value::Bool(show_3d)),
            ("intensity", Value::Float(1.0)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Spirograph: 360 points of a hypotrochoid, its window turning 20 * Speed
/// degrees a second.
fn spirograph(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let outer = match cx.int("Spirograph_ROuter", 20) {
        ..1 => 20,
        value => value,
    };
    let inner = match cx.int("Spirograph_RInner", 10) {
        ..1 => 10,
        value => value,
    };
    let distance = match cx.int("Spirograph_Distance", 30) {
        ..1 => 30,
        value => value,
    };
    let animate = cx.boolean("Spirograph_Animate", false);
    // Nutcracker picks the color by distance from the center over W cells;
    // the library over its color range.
    let range = (nut.w - 1.0) / 1.99;
    if range > 100.0 {
        cx.approximate("Spirograph: color bands by distance approximate");
    }
    clip(
        cx,
        nut,
        "Spirograph",
        vec![
            ("colors", nut.flat()),
            ("color_type", Value::Option("Standard")),
            ("outer_circle_radius", Value::Float(outer as f64)),
            ("inner_circle_radius", Value::Float(inner as f64)),
            ("speed", Value::Float(20.0 * nut.speed)),
            ("distance", Value::Float((distance - 1) as f64 / 0.99)),
            ("color_range", Value::Float(range)),
            ("spirograph_range", Value::Float(19.0 / 2.99)),
            ("animate", Value::Bool(animate)),
            ("intensity", Value::Float(1.0)),
            ("random_seed", Value::Float(nut.seed)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Text: up to four lines in one font, line i in palette color i, scrolling
/// 2.5 * Speed pixels a second.
fn text(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let top = cx.int("Text_Top", 5) as f64;
    // Unused by Nutcracker.
    let _ = (cx.int("Text_Left", 5), cx.int("Text_TextRotation", 0));
    let lines: Vec<String> = ["Text_Line1", "Text_Line2", "Text_Line3", "Text_Line4"]
        .iter()
        .map(|name| cx.text(name).unwrap_or_default().to_string())
        .collect();
    let direction = cx.int("Text_Direction", 0);
    let center_stop = cx.boolean("Text_CenterStop", false);
    let font =
        contract::field(cx.data, "Text_Font").and_then(|font| contract::field(font, "FontValue"));
    let points = font
        .and_then(|font| contract::text(font, "Size"))
        .and_then(|size| size.trim().parse::<f64>().ok())
        .unwrap_or(8.0);
    let _ = font.and_then(|font| contract::text(font, "Name"));
    let movement = match direction {
        0 => "Left",
        1 => "Right",
        2 => "Up",
        3 => "Down",
        _ => "None",
    };
    let line_px = points * 96.0 / 72.0 * 1.15;
    let used: Vec<(usize, &String)> = lines
        .iter()
        .enumerate()
        .filter(|(_, line)| !line.is_empty())
        .collect();
    if used.is_empty() {
        return Err(Drop::Dark);
    }
    cx.approximate("Text: the library's font, lines placed and timed approximately");
    let count = (used.last().map_or(0, |(index, _)| *index) + 1) as f64;
    let block = line_px * count;
    let widest = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0) as f64
        * 0.55
        * line_px;
    let vertical = direction == 2 || direction == 3;
    let travel = if vertical {
        nut.h + block
    } else {
        nut.w + widest
    };
    let offset_top = block / 2.0 - top * block / 100.0;
    Ok(used
        .into_iter()
        .map(|(index, line)| {
            let center = offset_top + (index as f64 + 0.5) * line_px;
            cx.clip(
                nut.target,
                "Text",
                vec![
                    ("message", Value::Text(line.clone())),
                    ("gradient", Value::Gradient(values::solid(nut.color(index)))),
                    ("movement", Value::Option(movement)),
                    (
                        "speed",
                        Value::Float(2.5 * nut.speed * nut.duration / travel),
                    ),
                    ("center_stop", Value::Bool(center_stop)),
                    ("size", Value::Float(line_px / nut.h)),
                    (
                        "y_offset",
                        Value::Float(((nut.h / 2.0 - center) / nut.h).clamp(-1.0, 1.0)),
                    ),
                    ("intensity", Value::Float(1.0)),
                ],
            )
        })
        .collect())
}

/// Tree: `Tree_Branches` bands of the first color darkening up each band,
/// with a rainbow zigzag garland drawn branch by branch.
fn tree(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let branches = match cx.int("Tree_Branches", 5) {
        0 => 5,
        value => value,
    };
    let _ = branches;
    cx.approximate("Tree: played as a color wash of the first color");
    clip(
        cx,
        nut,
        "SetLevel",
        vec![
            ("light_color", Value::Color(nut.color(0))),
            ("intensity", Value::Float(1.0)),
        ],
    )
}

/// Twinkles: a lattice of `Twinkles_Count` percent of the cells, each pulsing
/// back to back every `Twinkles_Steps` state units with a fixed random phase
/// and palette color; Strobe flashes each for one frame at random.
fn twinkles(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let mut count = cx.int("Twinkles_Count", 50);
    let steps = cx.int("Twinkles_Steps", 30);
    let strobe = cx.boolean("Twinkles_Strobe", false);
    if count < 2 {
        count = 10;
    }
    if steps < 2 {
        count = 30;
    }
    let cells = (nut.w * nut.h) as i64;
    let lights = (cells as f64 * count as f64 / 100.0).round() as i64;
    let step = if lights > 0 { cells / lights } else { 1 }.max(1);
    let period = steps.max(2) as f64;
    let (pulse_ms, coverage) = if strobe {
        (1000.0 * FRAME, 0.5 / period)
    } else {
        (1000.0 * FRAME * period / nut.speed, 0.5)
    };
    if !strobe && pulse_ms > 60000.0 {
        cx.approximate("Twinkles Speed: still or slow levels played as 60 s pulses");
    }
    let several = nut.count() > 1;
    if strobe && several {
        cx.approximate("Twinkles_Strobe: flash colors fixed per light");
    }
    cx.approximate("Twinkles: a random share of the lights, not a lattice");
    let (handling, gradient) = if several {
        (Value::Option("GradientPerPulse"), bands(nut))
    } else {
        (
            Value::Variant(
                "SingleColor",
                vec![("static_color", Value::Color(nut.color(0)))],
            ),
            values::solid(nut.color(0)),
        )
    };
    clip(
        cx,
        nut,
        "Twinkle",
        vec![
            ("color_handling", handling),
            ("gradient", Value::Gradient(gradient)),
            ("minimum_level", Value::Float(0.0)),
            ("maximum_level", Value::Float(1.0)),
            ("average_pulse_time_ms", Value::Float(pulse_ms)),
            ("pulse_time_variation", Value::Float(0.0)),
            ("average_coverage", Value::Float(coverage)),
            ("individual_elements", Value::Bool(true)),
            ("random_seed", Value::Float(nut.seed)),
            ("lit_share", Value::Float(1.0 / step as f64)),
            ("random_colors", Value::Bool(several)),
        ],
    )
}

/// Curtain: opens or closes from an edge once every 10 / Speed seconds, a
/// swag hanging past its edge.
fn curtain(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let edge = cx.int("Curtain_Edge", 0);
    let kind = cx.int("Curtain_Effect", 0);
    let swag = match cx.int("Curtain_SwagWidth", 0) {
        ..1 => 3,
        swag => swag,
    };
    let repeat = cx.boolean("Curtain_Repeat", false);
    // The library measures Left and Bottom from the last column and row, as
    // Nutcracker's edges 0 and 3.
    let edge = match edge {
        0 => "Left",
        1 => "Center",
        2 => "Right",
        3 => "Bottom",
        4 => "Middle",
        5 => "Top",
        other => {
            cx.unreadable(BadValue {
                field: "Curtain_Edge".into(),
                value: other.to_string(),
            });
            "Left"
        }
    };
    let there_and_back = match kind {
        0 | 1 => false,
        2 | 3 => true,
        other => {
            cx.unreadable(BadValue {
                field: "Curtain_Effect".into(),
                value: other.to_string(),
            });
            false
        }
    };
    let direction = if kind % 2 == 0 { "Open" } else { "Close" };
    // The position curve, 1 covered by the opening curtain (uncovered by the
    // closing one) down to 0, over the clip.
    let position = if nut.fit_to_time {
        if there_and_back {
            curve([(0.0, 1.0), (0.5, 0.0), (1.0, 1.0)])
        } else {
            curve([(0.0, 1.0), (1.0, 0.0)])
        }
    } else if nut.speed <= 0.0 {
        curve([(0.0, 1.0), (1.0, 1.0)])
    } else {
        let stroke = 10.0 / nut.speed / nut.duration;
        let strokes = if repeat {
            (1.0 / stroke).ceil() as usize
        } else if there_and_back {
            2
        } else {
            1
        };
        let mut points = vec![(0.0, 1.0)];
        for k in 0..strokes {
            let end = (k + 1) as f64 * stroke;
            // Even strokes fall to 0; the next of a there-and-back rises
            // again, of a single stroke starts over.
            let value = if there_and_back && k % 2 == 1 {
                1.0
            } else {
                0.0
            };
            points.push((end, value));
            if !there_and_back && repeat {
                points.push((end, 1.0));
            }
        }
        if !repeat {
            // Held after the strokes: open stays open, there-and-back closed.
            let last = points.last().map_or(0.0, |point| point.1);
            points.push((1.0, last));
        }
        let points = cut(points);
        curve(points)
    };
    let mut gradient = blend(nut, true);
    if edge == "Center" || edge == "Middle" {
        gradient = head(&gradient, 0.5);
    }
    clip(
        cx,
        nut,
        "Curtain",
        vec![
            ("gradient", Value::Gradient(gradient)),
            ("position_curve", Value::Curve(position)),
            (
                "intensity_curve",
                Value::Curve(curve([(0.0, 1.0), (1.0, 1.0)])),
            ),
            ("direction", Value::Option(direction)),
            ("edge", Value::Option(edge)),
            ("iterations", Value::Float(1.0)),
            ("swag", Value::Int(swag)),
            ("intensity_per_iteration", Value::Bool(false)),
            ("positioning", nut.positioning.clone()),
        ],
    )
}

/// Curve points cut at position 1, the last interpolated there.
fn cut(points: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (position, value) in points {
        if position <= 1.0 {
            out.push((position, value));
            continue;
        }
        if let Some(&(before, from)) = out.last()
            && before < 1.0
        {
            out.push((
                1.0,
                from + (value - from) * (1.0 - before) / (position - before),
            ));
        }
        break;
    }
    out
}

/// Picture: an image file of the Nutcracker module's folder, scrolled or
/// still.
fn picture(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let _ = cx.text("Picture_FileName");
    let _ = (
        cx.int("Picture_Direction", 0),
        cx.int("Picture_GifSpeed", 1),
        cx.int("Picture_ScalePercent", 10),
        cx.boolean("Picture_ScaleToGrid", false),
    );
    cx.approximate("Picture: the image played as its first palette color");
    clip(
        cx,
        nut,
        "SetLevel",
        vec![
            ("light_color", Value::Color(nut.color(0))),
            ("intensity", Value::Float(1.0)),
        ],
    )
}

/// Picture Tile: a tiled image moving in a direction.
fn picture_tile(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let _ = cx.text("PictureTile_FileName");
    let _ = (
        cx.int("PictureTile_Direction", 0),
        cx.double("PictureTile_Scaling", 100.0),
        cx.boolean("PictureTile_ReplaceColor", false),
        cx.boolean("PictureTile_UseSaturation", false),
        cx.int("PictureTile_ColorReplacementSensitivity", 0),
    );
    cx.approximate("PictureTile: the image played as its first palette color");
    clip(
        cx,
        nut,
        "SetLevel",
        vec![
            ("light_color", Value::Color(nut.color(0))),
            ("intensity", Value::Float(1.0)),
        ],
    )
}

/// Glediator: raw frames from a file.
fn glediator(cx: &mut Context<'_>, nut: &Nut) -> Outcome {
    let _ = cx.text("Glediator_FileName");
    cx.approximate("Glediator: the frames played as the first palette color");
    clip(
        cx,
        nut,
        "SetLevel",
        vec![
            ("light_color", Value::Color(nut.color(0))),
            ("intensity", Value::Float(1.0)),
        ],
    )
}
