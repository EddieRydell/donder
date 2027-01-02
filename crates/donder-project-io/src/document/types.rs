//! The authored schema of data documents. Each type's Rust name and fields
//! are its language name and fields (`docs/project_language.md`), so these
//! definitions are the schema: `#[derive(Data)]` generates parsing, printing
//! and the shapes the generated reference and the language server read.
use donder_data_derive::Data;
use donder_frontend::TextSpan;
use donder_frontend::data::{
    Choice, Data, DataValue, Decoder, FieldReader, Meters, Name, Params, Path, Record, Reference,
    Refers, Schema, Shape as DataShape, Spanned, field, named, record, spanned, typed_list,
};
use donder_language::values::Color;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

/// A choice of bare variants that is a model enum, named in the language by
/// the model's variant names. The one list of variants maps both ways, and
/// encoding matches the model enum exhaustively.
macro_rules! model_choice {
    ($(#[$meta:meta])* $name:ident($model:path) { $($variant:ident),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        pub(crate) struct $name(pub $model);

        impl donder_frontend::data::Choice for $name {
            const TYPE: &'static str = stringify!($name);
        }

        impl Data for $name {
            fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
                type Model = $model;
                if let DataValue::Variant(name) = &value.value {
                    $(if name.value.as_str() == stringify!($variant) {
                        return Some(Self(Model::$variant));
                    })+
                }
                let variants: &[&str] = &[$(concat!("`", stringify!($variant), "`")),+];
                decoder.mismatch(value, &format!("one of {}", variants.join(", ")))
            }
            fn encode(&self) -> DataValue {
                type Model = $model;
                donder_frontend::data::variant(match &self.0 {
                    $(Model::$variant => stringify!($variant),)+
                })
            }
            fn shape(schema: &mut Schema) -> donder_frontend::data::Shape {
                schema.named(stringify!($name), |_| {
                    donder_frontend::data::Definition::Variants(vec![
                        $((stringify!($variant), None)),+
                    ])
                })
            }
        }
    };
}

/// A value written as a string in its one canonical spelling, the one its
/// `Display` prints, so saving a loaded document rewrites no byte of it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spelled<T>(pub T);

/// A port's free-text name, with where it is written for links and
/// diagnostics.
#[derive(Clone, Debug)]
pub(crate) struct PortName(pub Spanned<String>);

impl PortName {
    pub(crate) fn new(name: String) -> Self {
        Self(Spanned::new(name, donder_frontend::data::NO_SPAN))
    }
}

impl PartialEq for PortName {
    fn eq(&self, other: &Self) -> bool {
        self.0.value == other.0.value
    }
}

impl Data for PortName {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        String::decode(value, decoder).map(|name| Self(Spanned::new(name, value.span)))
    }
    fn encode(&self) -> DataValue {
        self.0.value.encode()
    }
    fn shape(schema: &mut Schema) -> donder_frontend::data::Shape {
        String::shape(schema)
    }
}

/// A value with a canonical string spelling.
pub(crate) trait Spelling: std::str::FromStr + std::fmt::Display {
    /// What a string of this type is, for diagnostics.
    const WHAT: &'static str;
}

impl Spelling for IpAddr {
    const WHAT: &'static str = "an IP address like `10.0.0.2`";
}

impl Spelling for SocketAddr {
    const WHAT: &'static str = "a socket address like `10.0.0.2:6454`";
}

impl<T: Spelling> Data for Spelled<T> {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        let text = String::decode(value, decoder)?;
        match text.parse::<T>() {
            Ok(parsed) if parsed.to_string() == text => Some(Self(parsed)),
            Ok(parsed) => {
                decoder.error(
                    value.span,
                    format!("write `\"{parsed}\"`, the canonical spelling of this address"),
                );
                None
            }
            Err(_) => {
                decoder.error(value.span, format!("`{text}` is not {}", T::WHAT));
                None
            }
        }
    }
    fn encode(&self) -> DataValue {
        self.0.to_string().encode()
    }
    fn shape(schema: &mut Schema) -> donder_frontend::data::Shape {
        String::shape(schema)
    }
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Project {
    pub format: u8,
    #[data(default)]
    pub description: Option<String>,
    #[refers(Declaration("Layout"))]
    pub layout: Reference,
    pub routes: Vec<Route>,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Controller {
    #[data(default)]
    pub description: Option<String>,
    pub protocol: Protocol,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum Protocol {
    E131 {
        sender_name: String,
        bind_address: Spelled<IpAddr>,
        priority: u8,
        mode: E131Mode,
        start_universe: u16,
        universes: u16,
        channels: u16,
        /// Where FSEQ files place its first channel, from 1.
        fseq_channel: Option<u32>,
        /// Its physical outputs, in the order its channels fill them.
        ports: Vec<Port>,
    },
    ArtNet {
        bind_address: Spelled<SocketAddr>,
        destination: Spelled<SocketAddr>,
        mode: ArtNetMode,
        /// The 15-bit port-address of the first universe.
        start_universe: u16,
        universes: u16,
        channels: u16,
        /// Where FSEQ files place its first channel, from 1.
        fseq_channel: Option<u32>,
        /// Its physical outputs, in the order its channels fill them.
        ports: Vec<Port>,
    },
    Donder {
        device: String,
        ports: Vec<DonderPort>,
    },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum E131Mode {
    Multicast,
    Unicast { destination: Spelled<IpAddr> },
}

model_choice!(ArtNetMode(donder_model::ArtNetMode) { Unicast, Broadcast });

/// A physical output, named as its controller names it.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Port {
    pub name: PortName,
    #[data(default)]
    pub description: Option<String>,
}

/// A Donder controller's port, its own channel stream.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct DonderPort {
    pub name: PortName,
    #[data(default)]
    pub description: Option<String>,
    /// The controller's physical output, from 1.
    pub output: u8,
    pub slots: u16,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct InputDevice {
    #[data(default)]
    pub description: Option<String>,
    pub driver: InputDriver,
    pub controls: Vec<InputControl>,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum InputDriver {
    Keyboard,
    Midi { port: Option<String> },
    Osc { port: u16 },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum InputControl {
    Button {
        name: Name,
        #[data(default)]
        description: Option<String>,
        input: ButtonInput,
    },
    Axis {
        name: Name,
        #[data(default)]
        description: Option<String>,
        input: AxisInput,
    },
}

impl InputControl {
    pub(crate) fn name(&self) -> &Name {
        match self {
            Self::Button { name, .. } | Self::Axis { name, .. } => name,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum ButtonInput {
    Key {
        code: KeyCode,
    },
    /// MIDI notes from `low` through `high`, each its own press.
    Notes {
        low: u8,
        high: u8,
        channel: Option<u8>,
    },
    ControlChange {
        number: u8,
        channel: Option<u8>,
    },
    Address {
        path: String,
        argument: u8,
    },
}

/// A MIDI input's `channel` is 1 to 16, or `none` for every channel.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum AxisInput {
    ControlChange {
        number: u8,
        channel: Option<u8>,
    },
    PitchBend {
        channel: Option<u8>,
    },
    Address {
        path: String,
        argument: u8,
        low: f32,
        high: f32,
    },
}

/// A key by its `KeyboardEvent.code` name; the names are the model's.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeyCode(pub donder_model::KeyCode);

impl Data for KeyCode {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        match &value.value {
            DataValue::Variant(name) => match donder_model::KeyCode::from_name(name.value.as_str())
            {
                Some(code) => Some(Self(code)),
                None => {
                    decoder.error(
                        name.span,
                        format!(
                            "`{}` is not a key code; use a `KeyboardEvent.code` name such as `KeyA`, `Digit1` or `Space`",
                            name.value.as_str()
                        ),
                    );
                    None
                }
            },
            _ => decoder.mismatch(value, "a key code such as `KeyA`"),
        }
    }
    fn encode(&self) -> DataValue {
        donder_frontend::data::variant(self.0.name())
    }
    fn shape(schema: &mut Schema) -> donder_frontend::data::Shape {
        schema.named("KeyCode", |_| {
            donder_frontend::data::Definition::Variants(
                donder_model::KeyCode::ALL
                    .iter()
                    .map(|code| (code.name(), None))
                    .collect(),
            )
        })
    }
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Layout {
    #[data(default)]
    pub description: Option<String>,
    /// Top-level members, by name, in display order.
    pub root: Vec<Name>,
    /// Every fixture and group once; fixture order is placement order.
    pub items: Vec<LayoutItem>,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum LayoutItem {
    /// Members are fixtures or groups of this layout, or slices of its
    /// fixtures; a member may belong to several groups.
    Group {
        name: Name,
        #[data(default)]
        description: Option<String>,
        members: Vec<GroupMember>,
    },
    Fixture {
        name: Name,
        #[data(default)]
        description: Option<String>,
        #[refers(Declaration("FixtureDefinition"))]
        definition: Reference,
        transform: Transform,
    },
}

/// A group member: a fixture or group by name, `roof`, or a run of a
/// fixture's pixels, `Slice { fixture: roof, start: 0, count: 25 }`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GroupMember {
    Item(Name),
    Slice(Slice),
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Slice {
    pub fixture: Name,
    pub start: u32,
    pub count: u32,
}

impl Data for GroupMember {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        match &value.value {
            DataValue::Record(..) => {
                donder_frontend::data::decode_record(value, decoder).map(Self::Slice)
            }
            _ => Name::decode(value, decoder).map(Self::Item),
        }
    }
    fn encode(&self) -> DataValue {
        match self {
            Self::Item(name) => name.encode(),
            Self::Slice(slice) => slice.encode(),
        }
    }
    fn shape(schema: &mut Schema) -> donder_frontend::data::Shape {
        donder_frontend::data::Shape::OneOf(vec![Name::shape(schema), Slice::shape(schema)])
    }
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct FixtureDefinition {
    #[data(default)]
    pub description: Option<String>,
    pub shapes: Vec<Shape>,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Shape {
    pub name: Name,
    pub diameter: Meters,
    pub reverse: bool,
    pub transform: Transform,
    pub geometry: Geometry,
}

/// Position in meters, rotation in degrees, and scale factors.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Transform {
    pub position: (Meters, Meters, Meters),
    pub rotation: (f32, f32, f32),
    pub scale: (f32, f32, f32),
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum Geometry {
    Pixel,
    Line {
        length: f32,
        count: u32,
    },
    Polyline {
        points: Vec<(Meters, Meters, Meters)>,
        count: u32,
    },
    Arc {
        radius: f32,
        start_degrees: f32,
        sweep_degrees: f32,
        count: u32,
        closed: bool,
    },
    Grid {
        columns: u32,
        rows: u32,
        width: f32,
        height: f32,
        axis: GridAxis,
        corner: GridCorner,
        serpentine: bool,
    },
}

model_choice!(GridAxis(donder_model::GridAxis) { Rows, Columns });

model_choice!(GridCorner(donder_model::GridCorner) {
    BottomLeft,
    BottomRight,
    TopLeft,
    TopRight,
});

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Route {
    /// A fixture or group of the project's layout, by its name.
    #[refers(Fixture)]
    pub target: Reference,
    pub pixels: Option<PixelSpan>,
    /// Sends the pixels last first.
    pub reverse: bool,
    #[refers(Declaration("Controller"))]
    pub controller: Reference,
    /// The name of one of the `controller`'s ports.
    pub port: PortName,
    pub start: RouteStart,
    pub encoding: Encoding,
    pub gamma: f32,
    pub brightness: f32,
    pub dither: bool,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum RouteStart {
    /// Right after the route before it on its port.
    Next,
    /// From 0: across an E1.31 or Art-Net controller's universes, or in the
    /// Donder port.
    Channel { channel: u32 },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct PixelSpan {
    pub start: u32,
    pub count: u32,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum Encoding {
    Rgb {
        order: (u8, u8, u8),
    },
    Rgbw {
        order: (u8, u8, u8, u8),
    },
    /// One channel per color, each lighting that color.
    Channels {
        colors: Vec<Color>,
    },
}

fn default_scope() -> Scope {
    Scope(donder_language::TargetScope::PerFixture)
}

fn is_default_scope(scope: &Scope) -> bool {
    scope.0 == donder_language::TargetScope::PerFixture
}

fn default_gradient_space() -> GradientSpace {
    GradientSpace(donder_language::values::GradientSpace::LinearRgb)
}

fn is_linear_rgb(space: &GradientSpace) -> bool {
    space.0 == donder_language::values::GradientSpace::LinearRgb
}

fn is_zero_tensions(tensions: &[f32]) -> bool {
    tensions.iter().all(|&t| t == 0.0)
}

fn zero_tensions(points: &[(f32, f32)]) -> Vec<f32> {
    vec![0.0; points.len().saturating_sub(1)]
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Sequence {
    #[data(default)]
    pub description: Option<String>,
    pub duration: Duration,
    pub frame_rate: u32,
    #[data(default)]
    pub audio: Option<Path>,
    pub marks: Vec<MarkCollection>,
    pub layers: Vec<Layer>,
    pub clips: Vec<Clip>,
    pub graph: Graph,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct MarkCollection {
    pub name: Name,
    #[data(default)]
    pub description: Option<String>,
    pub color: Color,
    pub times: Vec<MarkTime>,
}

/// A mark: an instant `12.5s`, a span `(12.5s, 2s)`, or with a label,
/// `(12.5s, 2s, "chorus")`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MarkTime {
    pub time: Duration,
    pub duration: Duration,
    pub label: Option<String>,
}

impl Data for MarkTime {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        match &value.value {
            DataValue::Duration(time) => Some(Self {
                time: *time,
                duration: Duration::ZERO,
                label: None,
            }),
            DataValue::Tuple(items) if items.len() == 3 => {
                let (time, duration, label) =
                    <(Duration, Duration, String)>::decode(value, decoder)?;
                Some(Self {
                    time,
                    duration,
                    label: Some(label),
                })
            }
            _ => <(Duration, Duration)>::decode(value, decoder).map(|(time, duration)| Self {
                time,
                duration,
                label: None,
            }),
        }
    }
    fn encode(&self) -> DataValue {
        if self.label.is_none() && self.duration.is_zero() {
            return self.time.encode();
        }
        let mut items = vec![spanned(self.time.encode()), spanned(self.duration.encode())];
        if let Some(label) = &self.label {
            items.push(spanned(label.clone().encode()));
        }
        DataValue::Tuple(items)
    }
    fn shape(schema: &mut Schema) -> DataShape {
        DataShape::OneOf(vec![
            Duration::shape(schema),
            <(Duration, Duration)>::shape(schema),
            <(Duration, Duration, String)>::shape(schema),
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Layer {
    pub name: Name,
    #[data(default)]
    pub description: Option<String>,
    pub color: Color,
    pub enabled: bool,
}

/// When an effect clip plays: at a time in a sequence, or when a console's
/// actions play it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ClipPlacement {
    Timed { start: Duration, duration: Duration },
    Played { values: Vec<PlayedValue> },
}

/// A flattened sequence or console clip: `Effect [name] { ... }` or
/// `Automation [name] { ... }`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Clip {
    Effect {
        name: Option<Name>,
        target: Reference,
        placement: ClipPlacement,
        layer: Option<Name>,
        scope: Scope,
        effect: Reference,
        params: Params,
    },
    Automation {
        name: Option<Name>,
        target: Reference,
        start: Duration,
        duration: Duration,
        curve: InlineCurve,
        bindings: Vec<Bound>,
    },
}

impl Clip {
    pub(crate) fn name(&self) -> Option<&Name> {
        match self {
            Self::Effect { name, .. } | Self::Automation { name, .. } => name.as_ref(),
        }
    }

    pub(crate) fn span(&self) -> TextSpan {
        match self {
            Self::Effect { name, target, .. } | Self::Automation { name, target, .. } => {
                name.as_ref().map_or(target.span, |name| name.0.span)
            }
        }
    }
}

impl Choice for Clip {
    const TYPE: &'static str = "Clip";
}

impl Data for Clip {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        let (ty, clip_name, fields) = match &value.value {
            DataValue::Record(ty, fields) => (ty, None, fields),
            DataValue::Named(ty, name, fields) => (ty, Some(Name(name.clone())), fields),
            _ => return decoder.mismatch(value, "one of `Effect { ... }`, `Automation { ... }`"),
        };
        match ty.value.as_str() {
            "Effect" => {
                let mut reader = FieldReader::new("Effect", fields);
                let target = reader.field::<Reference>("target", decoder);
                let placement = if reader.peek("start") {
                    let start = reader.field::<Duration>("start", decoder);
                    let duration = reader.field::<Duration>("duration", decoder);
                    start
                        .zip(duration)
                        .map(|(start, duration)| ClipPlacement::Timed { start, duration })
                } else {
                    reader
                        .optional_field::<Vec<PlayedValue>>("played", Vec::new, decoder)
                        .map(|values| ClipPlacement::Played { values })
                };
                let layer = if reader.peek("layer") {
                    reader.field::<Name>("layer", decoder).map(Some)
                } else {
                    Some(None)
                };
                let scope = reader.optional_field::<Scope>("scope", default_scope, decoder);
                let effect = reader.field::<Reference>("effect", decoder);
                let params = reader.optional_field::<Params>("params", Params::default, decoder);
                reader.finish(decoder)?;
                Some(Self::Effect {
                    name: clip_name,
                    target: target?,
                    placement: placement?,
                    layer: layer?,
                    scope: scope?,
                    effect: effect?,
                    params: params?,
                })
            }
            "Automation" => {
                let mut reader = FieldReader::new("Automation", fields);
                let target = reader.field::<Reference>("target", decoder);
                let start = reader.field::<Duration>("start", decoder);
                let duration = reader.field::<Duration>("duration", decoder);
                let curve = reader.field::<InlineCurve>("curve", decoder);
                let bindings = reader.optional_field::<Vec<Bound>>("bindings", Vec::new, decoder);
                reader.finish(decoder)?;
                Some(Self::Automation {
                    name: clip_name,
                    target: target?,
                    start: start?,
                    duration: duration?,
                    curve: curve?,
                    bindings: bindings?,
                })
            }
            _ => decoder.mismatch(value, "one of `Effect { ... }`, `Automation { ... }`"),
        }
    }

    fn encode(&self) -> DataValue {
        match self {
            Self::Effect {
                name,
                target,
                placement,
                layer,
                scope,
                effect,
                params,
            } => {
                let mut fields = Vec::with_capacity(7);
                fields.push(field("target", target.encode()));
                match placement {
                    ClipPlacement::Timed { start, duration } => {
                        fields.push(field("start", start.encode()));
                        fields.push(field("duration", duration.encode()));
                    }
                    ClipPlacement::Played { values } => {
                        if !values.is_empty() {
                            fields.push(field("played", values.encode()));
                        }
                    }
                }
                if let Some(layer) = layer {
                    fields.push(field("layer", layer.encode()));
                }
                if !is_default_scope(scope) {
                    fields.push(field("scope", scope.encode()));
                }
                fields.push(field("effect", effect.encode()));
                if !params.0.is_empty() {
                    fields.push(field("params", params.encode()));
                }
                match name {
                    Some(name) => named("Effect", name.0.value.clone(), fields),
                    None => record("Effect", fields),
                }
            }
            Self::Automation {
                name,
                target,
                start,
                duration,
                curve,
                bindings,
            } => {
                let mut fields = Vec::with_capacity(5);
                fields.push(field("target", target.encode()));
                fields.push(field("start", start.encode()));
                fields.push(field("duration", duration.encode()));
                fields.push(field("curve", curve.encode()));
                if !bindings.is_empty() {
                    fields.push(field("bindings", bindings.encode()));
                }
                match name {
                    Some(name) => named("Automation", name.0.value.clone(), fields),
                    None => record("Automation", fields),
                }
            }
        }
    }

    fn shape(schema: &mut Schema) -> DataShape {
        schema.named("Clip", |schema| {
            donder_frontend::data::Definition::Variants(vec![
                (
                    "Effect",
                    Some(vec![
                        ("target", DataShape::Reference(Refers::Fixture)),
                        ("start", Duration::shape(schema)),
                        ("duration", Duration::shape(schema)),
                        ("played", Vec::<PlayedValue>::shape(schema)),
                        ("layer", DataShape::Reference(Refers::Layer)),
                        ("scope", Scope::shape(schema)),
                        ("effect", DataShape::Reference(Refers::Effect)),
                        ("params", Params::shape(schema)),
                    ]),
                ),
                (
                    "Automation",
                    Some(vec![
                        ("target", DataShape::Reference(Refers::Fixture)),
                        ("start", Duration::shape(schema)),
                        ("duration", Duration::shape(schema)),
                        ("curve", InlineCurve::shape(schema)),
                        ("bindings", Vec::<Bound>::shape(schema)),
                    ]),
                ),
            ])
        })
    }
}

model_choice!(Scope(donder_language::TargetScope) { PerFixture, WholeTarget });

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

#[derive(Clone, Debug, PartialEq, Data)]
#[expect(
    clippy::enum_variant_names,
    reason = "variant names are the language's type names, and `Layer` names the layer record"
)]
pub(crate) enum Node {
    /// Named by its layer.
    LayerNode {
        #[refers(Layer)]
        layer: Name,
        position: (f32, f32),
    },
    OperatorNode {
        name: Name,
        #[refers(Operator)]
        operator: Reference,
        #[data(default)]
        params: Params,
        position: (f32, f32),
    },
    /// Named [`ROOT_NODE`](donder_frontend::data::ROOT_NODE).
    RootNode { position: (f32, f32) },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Edge {
    /// `layers.layer`, or an operator node, whose single output the edge
    /// carries.
    #[refers(Node)]
    pub from: Reference,
    /// `operator.input`, or the root.
    #[refers(Node)]
    pub to: Reference,
}

/// A binding with the window of the curve's `0..1` it uses, as `(low, high)`.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Bound {
    pub binding: Binding,
    pub window: (f32, f32),
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum Binding {
    ClipParam {
        #[refers(Clip)]
        clip: Name,
        param: Name,
    },
    NodeParam {
        #[refers(Node)]
        node: Name,
        param: Name,
    },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Console {
    #[data(default)]
    pub description: Option<String>,
    pub frame_rate: u32,
    /// Each starts empty every session; `Mark` actions add to it.
    pub marks: Vec<MarkCollection>,
    pub layers: Vec<Layer>,
    pub clips: Vec<Clip>,
    /// Clips that play from the session's start.
    pub always: Vec<Always>,
    pub events: Vec<On>,
    pub graph: Graph,
}

/// A clip that plays from the session's start, repeating every `length`.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Always {
    #[refers(Clip)]
    pub clip: Name,
    pub length: Duration,
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct On {
    pub happening: Happening,
    /// A control of an input device: `device.control`.
    #[refers(Control)]
    pub control: Reference,
    pub actions: Vec<Action>,
}

model_choice!(
    /// What happens to a control: a button pressed or released, or an axis moved.
    Happening(donder_language::InputHappening) { Press, Release, Move }
);

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum Action {
    Play {
        #[refers(Clip)]
        clip: Name,
        copies: u8,
        length: PlayLength,
    },
    /// Plays one copy until stopped, repeating every `length`.
    Start {
        #[refers(Clip)]
        clip: Name,
        length: Duration,
    },
    Stop {
        #[refers(Clip)]
        clip: Name,
    },
    Toggle {
        #[refers(Clip)]
        clip: Name,
        length: Duration,
    },
    Mark {
        #[refers(Marks)]
        into: Name,
    },
    /// Writes the event's value, through `window` as `(low, high)`, into a
    /// parameter.
    Set { param: Binding, window: (f32, f32) },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum PlayLength {
    Fixed {
        duration: Duration,
    },
    Scaled {
        by: LengthSource,
        shortest: Duration,
        longest: Duration,
    },
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) enum LengthSource {
    Velocity,
    Axis {
        #[refers(Control)]
        control: Reference,
    },
}

/// A parameter a copy takes from how the press that started it was played.
#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct PlayedValue {
    pub param: Name,
    pub from: PlayedQuantity,
    pub window: (f32, f32),
}

model_choice!(PlayedQuantity(donder_language::PlayedSource) {
    Velocity,
    PitchClass,
});

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Curve {
    pub description: Option<String>,
    pub points: Vec<(f32, f32)>,
    pub tensions: Vec<f32>,
}

impl Record for Curve {
    const TYPE: &'static str = "Curve";
    fn decode_fields(
        fields: &Spanned<Vec<donder_frontend::data::DataField>>,
        decoder: &mut Decoder,
    ) -> Option<Self> {
        let mut reader = FieldReader::new("Curve", fields);
        let description = reader.optional_field::<Option<String>>("description", || None, decoder);
        let points = reader.field::<Vec<(f32, f32)>>("points", decoder);
        let tensions = reader.optional_field::<Vec<f32>>(
            "tensions",
            || points.as_deref().map_or_else(Vec::new, zero_tensions),
            decoder,
        );
        reader.finish(decoder)?;
        Some(Self {
            description: description?,
            points: points?,
            tensions: tensions?,
        })
    }
    fn encode_fields(&self) -> Vec<donder_frontend::data::DataField> {
        let mut fields = Vec::with_capacity(3);
        if self.description.is_some() {
            fields.push(field("description", self.description.encode()));
        }
        fields.push(field("points", self.points.encode()));
        if !is_zero_tensions(&self.tensions) {
            fields.push(field("tensions", self.tensions.encode()));
        }
        fields
    }
}

impl Data for Curve {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        donder_frontend::data::decode_record(value, decoder)
    }
    fn encode(&self) -> DataValue {
        record("Curve", self.encode_fields())
    }
    fn shape(schema: &mut Schema) -> DataShape {
        schema.named("Curve", |schema| {
            donder_frontend::data::Definition::Record(vec![
                ("description", Option::<String>::shape(schema)),
                ("points", Vec::<(f32, f32)>::shape(schema)),
                ("tensions", Vec::<f32>::shape(schema)),
            ])
        })
    }
}

/// A font parameter's font: a font file drawn at a line height in pixels.
#[derive(Clone, Debug, PartialEq, Data)]
#[data(name = "Font")]
pub(crate) struct FontValue {
    pub file: Path,
    pub height: u32,
}

/// An image parameter's image: an image file and the longest side, in
/// pixels, it is scaled to.
#[derive(Clone, Debug, PartialEq, Data)]
#[data(name = "Image")]
pub(crate) struct ImageValue {
    pub file: Path,
    pub size: u32,
}

/// A curve written in place, where only its value matters: `Curve[(x, y), ...]`,
/// `Curve { points, tensions }`, or `AudioCurve { ... }`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum InlineCurve {
    Curve {
        points: Vec<(f32, f32)>,
        tensions: Vec<f32>,
    },
    AudioCurve {
        low: f32,
        high: f32,
        attack: Duration,
        release: Duration,
        normalization: Normalization,
        gain: f32,
        floor: f32,
        invert: bool,
        offset: f32,
        response: CurveValue,
    },
}

impl Choice for InlineCurve {
    const TYPE: &'static str = "InlineCurve";
}

impl Data for InlineCurve {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        match &value.value {
            DataValue::TypedList(ty, _) if ty.value.as_str() == "Curve" => {
                let CurveValue { points, tensions } = CurveValue::decode(value, decoder)?;
                Some(Self::Curve { points, tensions })
            }
            DataValue::Record(ty, _) if ty.value.as_str() == "Curve" => {
                let CurveValue { points, tensions } = CurveValue::decode(value, decoder)?;
                Some(Self::Curve { points, tensions })
            }
            DataValue::Record(ty, fields) if ty.value.as_str() == "AudioCurve" => {
                let mut reader = FieldReader::new("AudioCurve", fields);
                let low = reader.field::<f32>("low", decoder);
                let high = reader.field::<f32>("high", decoder);
                let attack = reader.field::<Duration>("attack", decoder);
                let release = reader.field::<Duration>("release", decoder);
                let normalization = reader.field::<Normalization>("normalization", decoder);
                let gain = reader.field::<f32>("gain", decoder);
                let floor = reader.field::<f32>("floor", decoder);
                let invert = reader.field::<bool>("invert", decoder);
                let offset = reader.field::<f32>("offset", decoder);
                let response = reader.field::<CurveValue>("response", decoder);
                reader.finish(decoder)?;
                Some(Self::AudioCurve {
                    low: low?,
                    high: high?,
                    attack: attack?,
                    release: release?,
                    normalization: normalization?,
                    gain: gain?,
                    floor: floor?,
                    invert: invert?,
                    offset: offset?,
                    response: response?,
                })
            }
            _ => decoder.mismatch(
                value,
                "one of `Curve[...]`, `Curve { ... }`, `AudioCurve { ... }`",
            ),
        }
    }

    fn encode(&self) -> DataValue {
        match self {
            Self::Curve { points, tensions } => CurveValue {
                points: points.clone(),
                tensions: tensions.clone(),
            }
            .encode(),
            Self::AudioCurve {
                low,
                high,
                attack,
                release,
                normalization,
                gain,
                floor,
                invert,
                offset,
                response,
            } => record(
                "AudioCurve",
                vec![
                    field("low", low.encode()),
                    field("high", high.encode()),
                    field("attack", attack.encode()),
                    field("release", release.encode()),
                    field("normalization", normalization.encode()),
                    field("gain", gain.encode()),
                    field("floor", floor.encode()),
                    field("invert", invert.encode()),
                    field("offset", offset.encode()),
                    field("response", response.encode()),
                ],
            ),
        }
    }

    fn shape(schema: &mut Schema) -> DataShape {
        DataShape::OneOf(vec![
            CurveValue::shape(schema),
            schema.named("InlineCurve", |schema| {
                donder_frontend::data::Definition::Variants(vec![
                    (
                        "Curve",
                        Some(vec![
                            ("points", Vec::<(f32, f32)>::shape(schema)),
                            ("tensions", Vec::<f32>::shape(schema)),
                        ]),
                    ),
                    (
                        "AudioCurve",
                        Some(vec![
                            ("low", f32::shape(schema)),
                            ("high", f32::shape(schema)),
                            ("attack", Duration::shape(schema)),
                            ("release", Duration::shape(schema)),
                            ("normalization", Normalization::shape(schema)),
                            ("gain", f32::shape(schema)),
                            ("floor", f32::shape(schema)),
                            ("invert", bool::shape(schema)),
                            ("offset", f32::shape(schema)),
                            ("response", CurveValue::shape(schema)),
                        ]),
                    ),
                ])
            }),
        ])
    }
}

model_choice!(Normalization(donder_model::Normalization){Song,Clip,None});

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CurveValue {
    pub points: Vec<(f32, f32)>,
    pub tensions: Vec<f32>,
}

impl Data for CurveValue {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        match &value.value {
            DataValue::TypedList(ty, items) if ty.value.as_str() == "Curve" => {
                let decoded = items
                    .value
                    .iter()
                    .map(|item| <(f32, f32)>::decode(item, decoder))
                    .collect::<Vec<_>>();
                let points: Vec<(f32, f32)> = decoded.into_iter().collect::<Option<_>>()?;
                let tensions = zero_tensions(&points);
                Some(Self { points, tensions })
            }
            DataValue::Record(ty, fields) if ty.value.as_str() == "Curve" => {
                let mut reader = FieldReader::new("Curve", fields);
                let points = reader.field::<Vec<(f32, f32)>>("points", decoder);
                let tensions = reader.optional_field::<Vec<f32>>(
                    "tensions",
                    || points.as_deref().map_or_else(Vec::new, zero_tensions),
                    decoder,
                );
                reader.finish(decoder)?;
                Some(Self {
                    points: points?,
                    tensions: tensions?,
                })
            }
            _ => decoder.mismatch(value, "`Curve[...]` or `Curve { ... }`"),
        }
    }

    fn encode(&self) -> DataValue {
        if is_zero_tensions(&self.tensions) {
            typed_list(
                "Curve",
                self.points
                    .iter()
                    .map(|point| spanned(point.encode()))
                    .collect(),
            )
        } else {
            record(
                "Curve",
                vec![
                    field("points", self.points.encode()),
                    field("tensions", self.tensions.encode()),
                ],
            )
        }
    }

    fn shape(schema: &mut Schema) -> DataShape {
        DataShape::OneOf(vec![
            DataShape::TypedList("Curve", Box::new(<(f32, f32)>::shape(schema))),
            schema.named("Curve", |schema| {
                donder_frontend::data::Definition::Record(vec![
                    ("points", Vec::<(f32, f32)>::shape(schema)),
                    ("tensions", Vec::<f32>::shape(schema)),
                ])
            }),
        ])
    }
}

#[derive(Clone, Debug, PartialEq, Data)]
pub(crate) struct Gradient {
    #[data(default)]
    pub description: Option<String>,
    #[data(default = default_gradient_space(), skip_if = is_linear_rgb)]
    pub space: GradientSpace,
    pub stops: Vec<(f32, Color)>,
}

/// A gradient written in place, where only its value matters: `#rrggbb` for a
/// solid linear RGB stop at `0.0`, `Gradient[(pos, #rrggbb), ...]` for linear
/// RGB, or `Gradient { space, stops }` for another interpolation space.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GradientValue {
    pub space: GradientSpace,
    pub stops: Vec<(f32, Color)>,
}

impl Data for GradientValue {
    fn decode(value: &Spanned<DataValue>, decoder: &mut Decoder) -> Option<Self> {
        match &value.value {
            DataValue::Color(color) => Some(Self {
                space: default_gradient_space(),
                stops: vec![(0.0, *color)],
            }),
            DataValue::TypedList(ty, items) if ty.value.as_str() == "Gradient" => {
                let decoded = items
                    .value
                    .iter()
                    .map(|item| <(f32, Color)>::decode(item, decoder))
                    .collect::<Vec<_>>();
                let stops: Vec<(f32, Color)> = decoded.into_iter().collect::<Option<_>>()?;
                Some(Self {
                    space: default_gradient_space(),
                    stops,
                })
            }
            DataValue::Record(ty, fields) if ty.value.as_str() == "Gradient" => {
                let mut reader = FieldReader::new("Gradient", fields);
                let space = reader.optional_field::<GradientSpace>(
                    "space",
                    default_gradient_space,
                    decoder,
                );
                let stops = reader.field::<Vec<(f32, Color)>>("stops", decoder);
                reader.finish(decoder)?;
                Some(Self {
                    space: space?,
                    stops: stops?,
                })
            }
            _ => decoder.mismatch(value, "`#rrggbb`, `Gradient[...]` or `Gradient { ... }`"),
        }
    }

    fn encode(&self) -> DataValue {
        if is_linear_rgb(&self.space) {
            if let [(pos, color)] = self.stops.as_slice()
                && *pos == 0.0
            {
                return DataValue::Color(*color);
            }
            typed_list(
                "Gradient",
                self.stops
                    .iter()
                    .map(|stop| spanned(stop.encode()))
                    .collect(),
            )
        } else {
            record(
                "Gradient",
                vec![
                    field("space", self.space.encode()),
                    field("stops", self.stops.encode()),
                ],
            )
        }
    }

    fn shape(schema: &mut Schema) -> DataShape {
        DataShape::OneOf(vec![
            Color::shape(schema),
            DataShape::TypedList("Gradient", Box::new(<(f32, Color)>::shape(schema))),
            schema.named("Gradient", |schema| {
                donder_frontend::data::Definition::Record(vec![
                    ("space", GradientSpace::shape(schema)),
                    ("stops", Vec::<(f32, Color)>::shape(schema)),
                ])
            }),
        ])
    }
}

model_choice!(
    /// The color space a gradient interpolates in.
    GradientSpace(donder_language::values::GradientSpace) { LinearRgb, Hsv, Oklab }
);
