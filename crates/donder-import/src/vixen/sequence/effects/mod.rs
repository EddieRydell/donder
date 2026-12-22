//! Each Vixen effect as clips of the standard library: one module per
//! effect, each reading every setting its Vixen data class has and saying
//! which it cannot express.

mod alternating;
mod balls;
mod bars;
mod border;
mod butterfly;
mod candle;
mod chase;
mod circles;
mod color_wash;
mod count_down;
mod curtain;
mod dissolve;
mod fire;
mod fireworks;
mod garlands;
mod glediator;
mod lip_sync;
mod meteors;
mod morph;
mod nutcracker;
mod pattern;
mod picture;
mod pin_wheel;
mod plasma;
mod pulse;
mod set_level;
mod shapes;
mod shockwave;
mod snow_storm;
mod snowflakes;
mod spin;
mod spiral;
mod spirograph;
mod strobe;
mod text;
mod tree;
mod twinkle;
mod vertical_meter;
mod vu_meter;
pub(crate) use vu_meter::Song;
mod wave;
mod waveform;
mod whirlpool;
mod wipe;

use super::clip::{ClipSpec, Value};
use super::report::{Drop, Report};
use super::targets::{Targets, Unplaced};
use super::tim::EffectNode;
use super::values::{self, BadValue, GradientLevel, VixenCurve, WHITE};
use crate::vixen::{ElementTargets, contract};
use crate::xml::Element;
use camino::{Utf8Path, Utf8PathBuf};
use donder_language::{TargetScope, values::Color, values::Gradient};
use donder_model::{FixtureId, MarkCollectionId};
use std::collections::HashMap;
use std::time::Duration;

/// A Vixen effect module, by its type id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum Kind {
    Alternating,
    Balls,
    Bars,
    Border,
    Butterfly,
    Candle,
    Chase,
    Circles,
    ColorWash,
    CountDown,
    Curtain,
    CustomValue,
    Dissolve,
    Fire,
    Fireworks,
    Fixture,
    FixtureStrobe,
    Frost,
    Garlands,
    Glediator,
    Gobo,
    Launcher,
    Life,
    LineDance,
    LipSync,
    Liquid,
    Meteors,
    Morph,
    Pattern,
    Picture,
    PinWheel,
    Plasma,
    Prism,
    Pulse,
    Rds,
    SetLevel,
    SetPosition,
    SetZoom,
    Shapes,
    Shockwave,
    SnowStorm,
    Snowflakes,
    Spin,
    SpinColorWheel,
    Spiral,
    Spirograph,
    Strobe,
    Text,
    Tree,
    Twinkle,
    VuMeter,
    VerticalMeter,
    Video,
    Wave,
    Waveform,
    Whirlpool,
    Wipe,
    Nutcracker,
}

impl Kind {
    pub(crate) fn of(type_id: &str) -> Option<Self> {
        Some(match type_id {
            "7b791008-56a2-4bff-8ce3-a7fb89ea4637" => Self::Alternating,
            "59ba6e70-dc4d-4108-b287-72adf0fd4f7c" => Self::Balls,
            "24decea6-78ab-4f42-acee-79afe4ffc015" => Self::Bars,
            "d477d61a-7b46-4b25-be12-be52211156aa" => Self::Border,
            "e2ef89d5-c3b3-47e7-a776-f31b4193fc76" => Self::Butterfly,
            "504582d2-43ac-472e-8885-ec4bcbf2b1f7" => Self::Candle,
            "affea852-85b1-418f-9cdf-0b9735154bb5" => Self::Chase,
            "ca94f43e-2c48-410e-b3ba-678d705f44ca" => Self::Circles,
            "9dc93585-fff6-4216-bc72-fbf2617954c5" => Self::ColorWash,
            "09770a4a-e69a-4d43-bcee-0f762f2d1948" => Self::CountDown,
            "71ce703a-daee-4873-bdf7-bd4d6614f7f5" => Self::Curtain,
            "0c4095bf-a9b4-425b-97b8-c0251dd5ad47" => Self::CustomValue,
            "66311b1a-3a04-4722-bdaf-87f3417ae50f" => Self::Dissolve,
            "7e1b81bd-1b69-4238-9f55-06462cdc374c" => Self::Fire,
            "c2bae192-d884-454f-84e0-61b7d25b59d5" => Self::Fireworks,
            "e97be031-05cf-46f2-add9-7e5209feab2e" => Self::Fixture,
            "e27630fd-ec96-42da-a95a-b776e39c2ddb" => Self::FixtureStrobe,
            "8e1ad8c8-b331-4519-a26b-0445aea7240f" => Self::Frost,
            "b81778a9-e50a-435f-8695-8c130cba8afc" => Self::Garlands,
            "7182b3b8-7998-4812-8ab2-ba99ab09cccd" => Self::Glediator,
            "edc24546-4d8b-4062-9a62-10bcedf225d0" => Self::Gobo,
            "635364fd-b942-47e0-8b82-55d5e77a27c8" => Self::Launcher,
            "9f1e3985-a490-4584-839c-2d0f42670811" => Self::Life,
            "04c245d6-e8f8-4f45-ac17-2358280b135d" => Self::LineDance,
            "52f17f4b-2159-4820-8660-05cd9d1f47c1" => Self::LipSync,
            "46c4e660-7188-4b14-98c7-0ca65eb533c6" => Self::Liquid,
            "24decea6-78ab-4f42-acee-79afe4eec015" => Self::Meteors,
            "461fb199-437f-4eba-9c54-6ab126342379" => Self::Morph,
            "4633de41-bb29-443f-a390-23ea0c464ab2" => Self::Pattern,
            "5f33435c-eb96-4018-ae56-07e8e14e9ec9" => Self::Picture,
            "089da093-a743-4eac-b962-7f29e4ba337d" => Self::PinWheel,
            "a4b7255d-0011-481f-8065-a7e5f14b39f9" => Self::Plasma,
            "a9f4eabd-143b-4477-9cf5-01e7e8a5c633" => Self::Prism,
            "cbd76d3b-c924-40ff-bad6-d1437b3dbdc0" => Self::Pulse,
            "afb67313-a17b-4fc3-9e0d-b564934423d5" => Self::Rds,
            "32cff8e0-5b10-4466-a093-0d232c55aac0" => Self::SetLevel,
            "9b6d85ec-f16b-41f2-8584-8e85211e02b8" => Self::SetPosition,
            "66fc831b-18c8-4ea5-99be-6b57e5b92522" => Self::SetZoom,
            "e3c7ba07-83f9-4784-bbd0-94449e169e21" => Self::Shapes,
            "880280ea-c38b-442c-8f09-395db4eb698c" => Self::Shockwave,
            "93d60483-fdba-486f-8bc5-4e139f599b4b" => Self::SnowStorm,
            "c3353b3b-4e04-415e-86fa-1fe1641c4c31" => Self::Snowflakes,
            "821a8540-ea34-401f-a8aa-416d7d9a196a" => Self::Spin,
            "6e3623b6-258a-4cd7-8d0f-a9baa575a5c4" => Self::SpinColorWheel,
            "3f629e8c-cd8d-467e-afab-1a3836b24342" => Self::Spiral,
            "14cdf70f-cc79-4daf-bb22-e6ed6a865ef5" => Self::Spirograph,
            "2bff1008-56e2-4bff-8ce3-a23189ea4684" => Self::Strobe,
            "087fe899-33e7-4d56-9e85-047139fbd3f8" => Self::Text,
            "0140d215-0f5e-48b1-af2a-5fa87b685293" => Self::Tree,
            "83bdd6f7-19c7-4598-b8e3-7ce28c44e7db" => Self::Twinkle,
            "8a360703-bf3f-456a-a798-13cd67287dde" => Self::VuMeter,
            "af92929a-f35e-4762-ba86-a901a1f4eb53" => Self::VerticalMeter,
            "5f33435c-eb96-4321-ae56-07e8e14e9251" => Self::Video,
            "e53bbb2d-d415-4e64-8f88-8cca96f2c8ff" => Self::Wave,
            "2bedbc3f-b908-4b62-bf4d-6c77ce34be56" => Self::Waveform,
            "c2c2ced8-a2a8-46f5-a4d4-43441e68c2bc" => Self::Whirlpool,
            "61746b54-a96c-4723-8bd6-39c7ea985f80" => Self::Wipe,
            super::tim::NUTCRACKER => Self::Nutcracker,
            _ => return None,
        })
    }

    /// Vixen's name for the effect.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Alternating => "Alternating",
            Self::Balls => "Balls",
            Self::Bars => "Bars",
            Self::Border => "Border",
            Self::Butterfly => "Butterfly",
            Self::Candle => "Candle Flicker",
            Self::Chase => "Chase",
            Self::Circles => "Circles",
            Self::ColorWash => "Color Wash",
            Self::CountDown => "Countdown",
            Self::Curtain => "Curtain",
            Self::CustomValue => "Custom Value",
            Self::Dissolve => "Dissolve",
            Self::Fire => "Fire",
            Self::Fireworks => "Fireworks",
            Self::Fixture => "Fixture",
            Self::FixtureStrobe => "Fixture Strobe",
            Self::Frost => "Frost",
            Self::Garlands => "Garlands",
            Self::Glediator => "Glediator",
            Self::Gobo => "Gobo",
            Self::Launcher => "Launcher",
            Self::Life => "Life",
            Self::LineDance => "Line Dance",
            Self::LipSync => "Lip Sync",
            Self::Liquid => "Liquid",
            Self::Meteors => "Meteors",
            Self::Morph => "Morph",
            Self::Pattern => "Pattern",
            Self::Picture => "Picture",
            Self::PinWheel => "Pinwheel",
            Self::Plasma => "Plasma",
            Self::Prism => "Prism",
            Self::Pulse => "Pulse",
            Self::Rds => "RDS",
            Self::SetLevel => "Set Level",
            Self::SetPosition => "Set Position",
            Self::SetZoom => "Set Zoom",
            Self::Shapes => "Shapes",
            Self::Shockwave => "Shockwave",
            Self::SnowStorm => "Snow Storm",
            Self::Snowflakes => "Snowflakes",
            Self::Spin => "Spin",
            Self::SpinColorWheel => "Spin Color Wheel",
            Self::Spiral => "Spiral",
            Self::Spirograph => "Spirograph",
            Self::Strobe => "Strobe",
            Self::Text => "Text",
            Self::Tree => "Tree",
            Self::Twinkle => "Twinkle",
            Self::VuMeter => "VU Meter",
            Self::VerticalMeter => "Vertical Meter",
            Self::Video => "Video",
            Self::Wave => "Wave",
            Self::Waveform => "Waveform",
            Self::Whirlpool => "Whirlpool",
            Self::Wipe => "Wipe",
            Self::Nutcracker => "Nutcracker",
        }
    }
}

/// A Vixen mark collection as the sequence's.
pub(crate) struct MarkRef {
    pub(crate) id: MarkCollectionId,
    pub(crate) kind: super::tim::MarkKind,
    pub(crate) marks: Vec<(Duration, Duration, String)>,
}

/// What a mapping reads and writes for one effect.
pub(crate) struct Context<'a> {
    pub(crate) effect: String,
    pub(crate) data: &'a Element,
    pub(crate) node: &'a EffectNode,
    pub(crate) targets: &'a Targets<'a>,
    pub(crate) names: &'a ElementTargets,
    /// Vixen's frame time, which the profile sets.
    pub(crate) frame: Duration,
    /// The sequence's mark collections, by their Vixen id.
    pub(crate) marks: &'a HashMap<String, MarkRef>,
    /// The Vixen profile folder.
    pub(crate) profile: &'a Utf8Path,
    /// The project's root folder, which effects copy files into.
    pub(crate) project: &'a Utf8Path,
    /// The sequence file's migration version.
    pub(crate) version: u32,
    /// The song used for this import, shared across its meter effects.
    pub(crate) audio: Option<&'a mut Song>,
    pub(crate) report: &'a mut Report,
}

impl Context<'_> {
    fn unreadable(&mut self, error: BadValue) {
        self.report
            .unreadable(&self.effect, &error.field, &error.value);
    }

    /// A setting Donder's likeness does not express, or expresses only
    /// approximately.
    pub(crate) fn approximate(&mut self, setting: &str) {
        self.report.approximate(&self.effect, setting);
    }

    pub(crate) fn text(&self, name: &str) -> Option<&str> {
        contract::text(self.data, name).map(str::trim)
    }

    pub(crate) fn int(&mut self, name: &str, default: i64) -> i64 {
        match self.text(name) {
            None => default,
            Some(text) => match text.parse::<i64>() {
                Ok(value) => value,
                Err(_) => {
                    let text = text.to_string();
                    self.unreadable(BadValue {
                        field: name.into(),
                        value: text,
                    });
                    default
                }
            },
        }
    }

    pub(crate) fn double(&mut self, name: &str, default: f64) -> f64 {
        match self.text(name) {
            None => default,
            Some(text) => match text.parse::<f64>() {
                Ok(value) if value.is_finite() => value,
                _ => {
                    let text = text.to_string();
                    self.unreadable(BadValue {
                        field: name.into(),
                        value: text,
                    });
                    default
                }
            },
        }
    }

    pub(crate) fn boolean(&mut self, name: &str, default: bool) -> bool {
        match self.text(name) {
            None => default,
            Some("true") => true,
            Some("false") => false,
            Some(text) => {
                let text = text.to_string();
                self.unreadable(BadValue {
                    field: name.into(),
                    value: text,
                });
                default
            }
        }
    }

    /// The enum field `name`, by its member name; a name `parse` does not
    /// know is reported and reads as `default`.
    pub(crate) fn choice<T>(
        &mut self,
        name: &str,
        default: T,
        parse: impl Fn(&str) -> Option<T>,
    ) -> T {
        match self.text(name) {
            None => default,
            Some(text) => match parse(text) {
                Some(value) => value,
                None => {
                    let text = text.to_string();
                    self.unreadable(BadValue {
                        field: name.into(),
                        value: text,
                    });
                    default
                }
            },
        }
    }

    pub(crate) fn curve(&self, name: &str, default: VixenCurve) -> VixenCurve {
        values::curve(self.data, name, default)
    }

    pub(crate) fn gradient(&mut self, name: &str) -> Gradient {
        match values::gradient(self.data, name) {
            Ok(gradient) => gradient,
            Err(error) => {
                self.unreadable(error);
                values::solid(WHITE)
            }
        }
    }

    pub(crate) fn gradients(&mut self, name: &str, default: Vec<Gradient>) -> Vec<Gradient> {
        if contract::field(self.data, name).is_none() {
            return default;
        }
        match values::gradients(self.data, name) {
            Ok(list) => list,
            Err(error) => {
                self.unreadable(error);
                default
            }
        }
    }

    pub(crate) fn gradient_levels(
        &mut self,
        name: &str,
        default: Vec<GradientLevel>,
    ) -> Vec<GradientLevel> {
        if contract::field(self.data, name).is_none() {
            return default;
        }
        match values::gradient_levels(self.data, name) {
            Ok(list) => list,
            Err(error) => {
                self.unreadable(error);
                default
            }
        }
    }

    pub(crate) fn color(&mut self, name: &str, default: Color) -> Color {
        if contract::field(self.data, name).is_none() {
            return default;
        }
        match values::drawing_color(self.data, name) {
            Ok(color) => color,
            Err(error) => {
                self.unreadable(error);
                default
            }
        }
    }

    /// An `RGB` struct field, channels 0..1, as Set Level and old
    /// Alternating data store colors.
    pub(crate) fn rgb(&mut self, name: &str, default: Color) -> Color {
        let Some(field) = contract::field(self.data, name) else {
            return default;
        };
        let channel = |part: &str| {
            contract::text(field, part).and_then(|text| text.trim().parse::<f64>().ok())
        };
        match (channel("_r"), channel("_g"), channel("_b")) {
            (Some(red), Some(green), Some(blue)) => Color {
                red: red.clamp(0.0, 1.0) as f32,
                green: green.clamp(0.0, 1.0) as f32,
                blue: blue.clamp(0.0, 1.0) as f32,
            },
            _ => {
                self.unreadable(BadValue {
                    field: name.into(),
                    value: "RGB".into(),
                });
                default
            }
        }
    }

    /// A pixel effect's `TargetPositioning`: Vixen's Strings layout of the
    /// target, which the library's `positioning` parameter takes as its
    /// `Strings` option, or `Locations`. `orientation` is the effect's
    /// `StringOrientation`, `Vertical` or `Horizontal`.
    pub(crate) fn positioning(&mut self, orientation: &'static str) -> Value {
        let strings = match self.text("TargetPositioning") {
            None | Some("Strings") => true,
            Some("Locations") => false,
            Some(other) => {
                let other = other.to_string();
                self.unreadable(BadValue {
                    field: "TargetPositioning".into(),
                    value: other,
                });
                true
            }
        };
        if !strings {
            return Value::Option("Locations");
        }
        let strings = self
            .target_node()
            .map(|node| self.targets.strings(node))
            .unwrap_or_default();
        let length = strings
            .iter()
            .map(|(_, leaves)| leaves.len())
            .max()
            .unwrap_or(1);
        Value::Variant(
            "Strings",
            vec![
                ("orientation", Value::Option(orientation)),
                ("string_count", Value::Int(strings.len().max(1) as i64)),
                ("string_length", Value::Int(length as i64)),
            ],
        )
    }

    /// The mark collection field `name` names.
    pub(crate) fn mark_collection(&self, name: &str) -> Option<&MarkRef> {
        let id = self.text(name)?;
        self.marks.get(id)
    }

    /// The project fixture or group of element node `node`.
    pub(crate) fn fixture(&self, node: &str) -> Result<FixtureId, Unplaced> {
        self.targets.fixture(node, self.names)
    }

    /// The effect's target element node.
    pub(crate) fn target_node(&self) -> Option<&str> {
        self.node.target.as_deref()
    }

    /// The effect's target as a project fixture or group.
    pub(crate) fn target(&self) -> Result<FixtureId, Drop> {
        let node = self
            .target_node()
            .ok_or(Drop::unplaced(Unplaced::Missing))?;
        self.fixture(node).map_err(Drop::unplaced)
    }

    /// A clip of `effect` over the whole effect on its target.
    pub(crate) fn clip(
        &self,
        target: FixtureId,
        effect: &'static str,
        params: Vec<(&'static str, Value)>,
    ) -> ClipSpec {
        ClipSpec {
            effect,
            target,
            scope: TargetScope::WholeTarget,
            start: self.node.start,
            duration: self.node.duration,
            params,
        }
    }

    /// `source` copied into the project's `folder` under `name`, unless
    /// a file is there already: its project-relative path, or `None`
    /// (reported) when it cannot be copied.
    pub(crate) fn copy_asset(
        &mut self,
        source: &Utf8Path,
        folder: &str,
        name: &str,
    ) -> Option<Utf8PathBuf> {
        let bytes = match fs_err::read(source) {
            Ok(bytes) => bytes,
            Err(error) => {
                self.approximate(&format!("file {source}: {error}; drawn without it"));
                return None;
            }
        };
        self.write_asset(&Utf8Path::new(folder).join(name), &bytes)
    }

    /// `bytes` written as the project file `relative`, unless it is there
    /// already: the path, or `None` (reported) when it cannot be written.
    pub(crate) fn write_asset(&mut self, relative: &Utf8Path, bytes: &[u8]) -> Option<Utf8PathBuf> {
        // Project paths separate folders with forward slashes everywhere.
        let relative = &Utf8PathBuf::from(relative.as_str().replace('\\', "/"));
        let destination = self.project.join(relative);
        if destination.is_file() {
            return Some(relative.to_owned());
        }
        let written = destination
            .parent()
            .map_or(Ok(()), fs_err::create_dir_all)
            .and_then(|()| fs_err::write(&destination, bytes));
        match written {
            Ok(()) => Some(relative.to_owned()),
            Err(error) => {
                self.approximate(&format!("file {relative}: {error}; drawn without it"));
                None
            }
        }
    }
}

/// The clips an effect becomes, or why it plays nothing.
pub(crate) type Outcome = Result<Vec<ClipSpec>, Drop>;

/// Map one effect.
pub(crate) fn map(kind: Kind, cx: &mut Context<'_>) -> Outcome {
    match kind {
        Kind::Liquid => Err(Drop::Liquid),
        Kind::Life => Err(Drop::Life),
        Kind::Video => Err(Drop::Video),
        Kind::Fixture
        | Kind::FixtureStrobe
        | Kind::Frost
        | Kind::Gobo
        | Kind::LineDance
        | Kind::Prism
        | Kind::SetPosition
        | Kind::SetZoom
        | Kind::SpinColorWheel => Err(Drop::Fixture),
        Kind::Launcher | Kind::Rds | Kind::CustomValue => Err(Drop::Command),
        Kind::Alternating => alternating::map(cx),
        Kind::Balls => balls::map(cx),
        Kind::Bars => bars::map(cx),
        Kind::Border => border::map(cx),
        Kind::Butterfly => butterfly::map(cx),
        Kind::Candle => candle::map(cx),
        Kind::Chase => chase::map(cx),
        Kind::Circles => circles::map(cx),
        Kind::ColorWash => color_wash::map(cx),
        Kind::CountDown => count_down::map(cx),
        Kind::Curtain => curtain::map(cx),
        Kind::Dissolve => dissolve::map(cx),
        Kind::Fire => fire::map(cx),
        Kind::Fireworks => fireworks::map(cx),
        Kind::Garlands => garlands::map(cx),
        Kind::Glediator => glediator::map(cx),
        Kind::LipSync => lip_sync::map(cx),
        Kind::Meteors => meteors::map(cx),
        Kind::Morph => morph::map(cx),
        Kind::Pattern => pattern::map(cx),
        Kind::Picture => picture::map(cx),
        Kind::PinWheel => pin_wheel::map(cx),
        Kind::Plasma => plasma::map(cx),
        Kind::Pulse => pulse::map(cx),
        Kind::SetLevel => set_level::map(cx),
        Kind::Shapes => shapes::map(cx),
        Kind::Shockwave => shockwave::map(cx),
        Kind::SnowStorm => snow_storm::map(cx),
        Kind::Snowflakes => snowflakes::map(cx),
        Kind::Spin => spin::map(cx),
        Kind::Spiral => spiral::map(cx),
        Kind::Spirograph => spirograph::map(cx),
        Kind::Strobe => strobe::map(cx),
        Kind::Text => text::map(cx),
        Kind::Tree => tree::map(cx),
        Kind::Twinkle => twinkle::map(cx),
        Kind::VuMeter => vu_meter::map(cx),
        Kind::VerticalMeter => vertical_meter::map(cx),
        Kind::Wave => wave::map(cx),
        Kind::Waveform => waveform::map(cx),
        Kind::Whirlpool => whirlpool::map(cx),
        Kind::Wipe => wipe::map(cx),
        Kind::Nutcracker => nutcracker::map(cx),
    }
}
