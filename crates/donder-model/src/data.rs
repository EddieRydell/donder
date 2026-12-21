//! Typed project records. This one declaration list also generates the
//! document readers, printers and field metadata in project IO.
use std::sync::Arc;

pub type Integer = i64;
pub type Float = f32;
pub type Bool = bool;
pub type Color = [u8; 3];
#[derive(Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct Name(pub String);
#[derive(Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct Path(pub String);
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct Distance(pub i64);
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct Duration(pub u64);
impl Duration {
    /// Nearest microsecond, exact half ticks round up.
    pub fn micros(self) -> u64 {
        self.0 / 1000 + u64::from(self.0 % 1000 >= 500)
    }
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct Id(pub usize);
#[derive(Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub struct Link {
    pub id: Id,
    pub member: Option<MemberRef>,
}
#[derive(Clone, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub enum MemberRef {
    Name(String),
    Layer(String),
    Root,
    Port(String, String),
}
impl Link {
    pub fn name(&self) -> Option<&str> {
        match &self.member {
            Some(MemberRef::Name(s) | MemberRef::Layer(s) | MemberRef::Port(s, _)) => Some(s),
            _ => None,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, PartialOrd, Ord)]
pub enum Target {
    Project,
    Controller,
    InputDevice,
    Layout,
    FixtureDefinition,
    Sequence,
    Console,
    Curve,
    Gradient,
    Fixture,
    Layer,
    Effect,
    Clip,
    Node,
    NodeInput,
    Operator,
    Control,
    Marks,
}
pub type ToProject = Link;
pub type ToController = Link;
pub type ToInputDevice = Link;
pub type ToLayout = Link;
pub type ToFixtureDefinition = Link;
pub type ToSequence = Link;
pub type ToConsole = Link;
pub type ToCurve = Link;
pub type ToGradient = Link;
pub type ToFixture = Link;
pub type ToLayer = Link;
pub type ToEffect = Link;
pub type ToClip = Link;
pub type ToNode = Link;
pub type ToNodeInput = Link;
pub type ToOperator = Link;
pub type ToControl = Link;
pub type ToMarks = Link;
#[derive(Clone, Debug, PartialEq)]
pub enum Member {
    Name(Name),
    Slice(Slice),
}
#[derive(Clone, Debug, PartialEq)]
pub struct MarkTime(pub Duration, pub Duration, pub Option<String>);
pub type Params = Vec<(Name, Value)>;
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    None,
    Integer(i32),
    Float(f32),
    Bool(bool),
    Color(Color),
    Text(String),
    Option(String, Params),
    Array(Vec<Value>),
    Curve(InlineCurve),
    Gradient(GradientStops),
    Font(Font),
    Image(Image),
    CurveRef(Link),
    GradientRef(Link),
    Marks(Link),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Declaration {
    Project(Project),
    Controller(Controller),
    InputDevice(InputDevice),
    Layout(Layout),
    FixtureDefinition(FixtureDefinition),
    Sequence(Sequence),
    Console(Console),
    Curve(Curve),
    Gradient(Gradient),
}

#[macro_export]
macro_rules! schema {
    ($emit:path) => {
        $emit! {
            #[declaration]
            struct Project {
                format: Integer,
                description: Option<String>,
                layout: ToLayout,
                routes: Vec<Route>,
            }
            struct Route {
                target: ToFixture,
                pixels: Option<PixelSpan>,
                reverse: Bool,
                controller: ToController,
                port: String,
                start: RouteStart,
                encoding: Encoding,
                gamma: Float,
                brightness: Float,
                dither: Bool,
            }
            struct PixelSpan {
                start: Integer,
                count: Integer,
            }
            enum RouteStart {
                Next,
                Channel { channel: Integer },
            }
            enum Encoding {
                Rgb {
                    order: (Integer, Integer, Integer),
                },
                Rgbw {
                    order: (Integer, Integer, Integer, Integer),
                },
                Channels {
                    colors: Vec<Color>,
                },
            }
            #[declaration]
            struct Controller {
                description: Option<String>,
                protocol: Protocol,
            }
            enum Protocol {
                E131 {
                    sender_name: String,
                    bind_address: String,
                    priority: Integer,
                    mode: E131Mode,
                    start_universe: Integer,
                    universes: Integer,
                    channels: Integer,
                    fseq_channel: Option<Integer>,
                    ports: Vec<Port>,
                },
                ArtNet {
                    bind_address: String,
                    destination: String,
                    mode: ArtNetMode,
                    start_universe: Integer,
                    universes: Integer,
                    channels: Integer,
                    fseq_channel: Option<Integer>,
                    ports: Vec<Port>,
                },
                Donder {
                    device: String,
                    ports: Vec<DonderPort>,
                },
            }
            enum E131Mode {
                Multicast,
                Unicast { destination: String },
            }
            struct Port {
                name: String,
                description: Option<String>,
            }
            enum ArtNetMode {
                Unicast,
                Broadcast,
            }
            struct DonderPort {
                name: String,
                description: Option<String>,
                output: Integer,
                slots: Integer,
            }
            #[declaration]
            struct InputDevice {
                description: Option<String>,
                driver: InputDriver,
                controls: Vec<InputControl>,
            }
            enum InputDriver {
                Keyboard,
                Midi { port: Option<String> },
                Osc { port: Integer },
            }
            enum InputControl {
                Button {
                    name: Name,
                    description: Option<String>,
                    input: ButtonInput,
                },
                Axis {
                    name: Name,
                    description: Option<String>,
                    input: AxisInput,
                },
            }
            enum ButtonInput {
                Key {
                    code: KeyCode,
                },
                Notes {
                    low: Integer,
                    high: Integer,
                    channel: Option<Integer>,
                },
                ControlChange {
                    number: Integer,
                    channel: Option<Integer>,
                },
                Address {
                    path: String,
                    argument: Integer,
                },
            }
            enum KeyCode {
                KeyA,
                KeyB,
                KeyC,
                KeyD,
                KeyE,
                KeyF,
                KeyG,
                KeyH,
                KeyI,
                KeyJ,
                KeyK,
                KeyL,
                KeyM,
                KeyN,
                KeyO,
                KeyP,
                KeyQ,
                KeyR,
                KeyS,
                KeyT,
                KeyU,
                KeyV,
                KeyW,
                KeyX,
                KeyY,
                KeyZ,
                Digit0,
                Digit1,
                Digit2,
                Digit3,
                Digit4,
                Digit5,
                Digit6,
                Digit7,
                Digit8,
                Digit9,
                F1,
                F2,
                F3,
                F4,
                F5,
                F6,
                F7,
                F8,
                F9,
                F10,
                F11,
                F12,
                Space,
                Enter,
                Tab,
                Escape,
                Backspace,
                ArrowUp,
                ArrowDown,
                ArrowLeft,
                ArrowRight,
                ShiftLeft,
                ShiftRight,
                ControlLeft,
                ControlRight,
                AltLeft,
                AltRight,
                Minus,
                Equal,
                BracketLeft,
                BracketRight,
                Backslash,
                Semicolon,
                Quote,
                Comma,
                Period,
                Slash,
                Backquote,
                Numpad0,
                Numpad1,
                Numpad2,
                Numpad3,
                Numpad4,
                Numpad5,
                Numpad6,
                Numpad7,
                Numpad8,
                Numpad9,
                NumpadAdd,
                NumpadSubtract,
                NumpadMultiply,
                NumpadDivide,
                NumpadDecimal,
                NumpadEnter,
                Insert,
                Delete,
                Home,
                End,
                PageUp,
                PageDown,
                CapsLock,
            }
            enum AxisInput {
                ControlChange {
                    number: Integer,
                    channel: Option<Integer>,
                },
                PitchBend {
                    channel: Option<Integer>,
                },
                Address {
                    path: String,
                    argument: Integer,
                    low: Float,
                    high: Float,
                },
            }
            #[declaration]
            struct Layout {
                description: Option<String>,
                root: Vec<Name>,
                items: Vec<LayoutItem>,
            }
            enum LayoutItem {
                Group {
                    name: Name,
                    description: Option<String>,
                    members: Vec<Member>,
                },
                Fixture {
                    name: Name,
                    description: Option<String>,
                    definition: ToFixtureDefinition,
                    transform: Transform,
                },
            }
            struct Slice {
                fixture: Name,
                start: Integer,
                count: Integer,
            }
            struct Transform {
                position: (Distance, Distance, Distance),
                rotation: (Float, Float, Float),
                scale: (Float, Float, Float),
            }
            #[declaration]
            struct FixtureDefinition {
                description: Option<String>,
                shapes: Vec<Shape>,
            }
            struct Shape {
                name: Name,
                diameter: Distance,
                reverse: Bool,
                transform: Transform,
                geometry: Geometry,
            }
            enum Geometry {
                Pixel,
                Line {
                    length: Float,
                    count: Integer,
                },
                Polyline {
                    points: Vec<(Distance, Distance, Distance)>,
                    count: Integer,
                },
                Arc {
                    radius: Float,
                    start_degrees: Float,
                    sweep_degrees: Float,
                    count: Integer,
                    closed: Bool,
                },
                Grid {
                    columns: Integer,
                    rows: Integer,
                    width: Float,
                    height: Float,
                    axis: GridAxis,
                    corner: GridCorner,
                    serpentine: Bool,
                },
            }
            enum GridAxis {
                Rows,
                Columns,
            }
            enum GridCorner {
                BottomLeft,
                BottomRight,
                TopLeft,
                TopRight,
            }
            #[declaration]
            struct Sequence {
                description: Option<String>,
                duration: Duration,
                frame_rate: Integer,
                audio: Option<Path>,
                marks: Vec<MarkCollection>,
                layers: Vec<Layer>,
                clips: Vec<Arc<Clip>>,
                graph: Graph,
            }
            struct MarkCollection {
                name: Name,
                description: Option<String>,
                color: Color,
                times: Vec<MarkTime>,
            }
            struct Layer {
                name: Name,
                description: Option<String>,
                color: Color,
                enabled: Bool,
            }
            struct Clip {
                name: Name,
                description: Option<String>,
                target: ToFixture,
                placement: Placement,
                content: ClipContent,
            }
            enum Placement {
                Timed { start: Duration, duration: Duration },
                Played { values: Vec<PlayedValue> },
            }
            struct PlayedValue {
                param: Name,
                from: PlayedQuantity,
                window: (Float, Float),
            }
            enum PlayedQuantity {
                Velocity,
                PitchClass,
            }
            enum ClipContent {
                Effect {
                    layer: ToLayer,
                    scope: Scope,
                    effect: ToEffect,
                    params: Params,
                },
                Automation {
                    curve: InlineCurve,
                    bindings: Vec<Bound>,
                },
            }
            enum Scope {
                PerFixture,
                WholeTarget,
            }
            enum InlineCurve {
                Curve {
                    points: Vec<(Float, Float)>,
                },
                AudioCurve {
                    low: Float,
                    high: Float,
                    attack: Duration,
                    release: Duration,
                    normalization: Normalization,
                    gain: Float,
                    floor: Float,
                    invert: Bool,
                    offset: Float,
                    response: CurvePoints,
                },
            }
            enum Normalization {
                Song,
                Clip,
                None,
            }
            #[declaration]
            struct Curve {
                description: Option<String>,
                points: Vec<(Float, Float)>,
            }
            struct Bound {
                binding: Binding,
                window: (Float, Float),
            }
            enum Binding {
                ClipParam { clip: ToClip, param: Name },
                NodeParam { node: ToNode, param: Name },
            }
            struct Graph {
                nodes: Vec<Node>,
                edges: Vec<Edge>,
            }
            enum Node {
                LayerNode {
                    layer: ToLayer,
                    position: (Float, Float),
                },
                OperatorNode {
                    name: Name,
                    operator: ToOperator,
                    params: Params,
                    position: (Float, Float),
                },
                RootNode {
                    position: (Float, Float),
                },
            }
            struct Edge {
                from: ToNode,
                to: ToNodeInput,
            }
            #[declaration]
            struct Console {
                description: Option<String>,
                frame_rate: Integer,
                marks: Vec<MarkCollection>,
                layers: Vec<Layer>,
                clips: Vec<Arc<Clip>>,
                always: Vec<Always>,
                events: Vec<On>,
                graph: Graph,
            }
            struct Always {
                clip: ToClip,
                length: Duration,
            }
            struct On {
                happening: Happening,
                control: ToControl,
                actions: Vec<Action>,
            }
            enum Happening {
                Press,
                Release,
                Move,
            }
            enum Action {
                Play {
                    clip: ToClip,
                    copies: Integer,
                    length: PlayLength,
                },
                Start {
                    clip: ToClip,
                    length: Duration,
                },
                Stop {
                    clip: ToClip,
                },
                Toggle {
                    clip: ToClip,
                    length: Duration,
                },
                Mark {
                    into: ToMarks,
                },
                Set {
                    param: Binding,
                    window: (Float, Float),
                },
            }
            enum PlayLength {
                Fixed {
                    duration: Duration,
                },
                Scaled {
                    by: LengthSource,
                    shortest: Duration,
                    longest: Duration,
                },
            }
            enum LengthSource {
                Velocity,
                Axis { control: ToControl },
            }
            #[declaration]
            struct Gradient {
                description: Option<String>,
                space: GradientSpace,
                stops: Vec<(Float, Color)>,
            }
            enum GradientSpace {
                LinearRgb,
                Hsv,
                Oklab,
            }
            #[inline(Curve)]
            struct CurvePoints {
                points: Vec<(Float, Float)>,
            }
            #[inline(Gradient)]
            struct GradientStops {
                space: GradientSpace,
                stops: Vec<(Float, Color)>,
            }
            #[inline(Font)]
            struct Font {
                file: Path,
                height: Integer,
            }
            #[inline(Image)]
            struct Image {
                file: Path,
                size: Integer,
            }
        }
    };
}

macro_rules! declare {
    () => {};
    ($(#[$role:meta])? struct $name:ident {$($field:ident:$t:ty),* $(,)?} $($more:tt)*)=>{
        #[derive(Clone,Debug,PartialEq)]
        pub struct $name {$(pub $field:$t),*}
        declare!($($more)*);
    };
    (enum $name:ident {$($case:ident $({$($field:ident:$t:ty),* $(,)?})?),* $(,)?} $($more:tt)*)=>{
        #[derive(Clone,Debug,PartialEq)]
        pub enum $name {$($case $({$($field:$t),*})?),*}
        declare!($($more)*);
    }
}
schema!(declare);
