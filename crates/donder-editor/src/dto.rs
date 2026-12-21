//! Wire types shared with generated bindings. All ordinals in requests are
//! interpreted against the accepted snapshot identified by the revision.
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub path: String,
    pub object_key: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceCurvePoint {
    pub time: f32,
    pub value: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceGradientStop {
    pub time: f32,
    pub value: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SequenceGradientSpace {
    LinearRgb,
    Hsv,
    Oklab,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceGradient {
    pub space: SequenceGradientSpace,
    pub stops: Vec<SequenceGradientStop>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum SequenceLibraryLink {
    Inline,
    Library {
        path: String,
        object_key: String,
        display_name: String,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceCurveValue {
    pub points: Vec<SequenceCurvePoint>,
    pub link: SequenceLibraryLink,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceGradientValue {
    pub gradient: SequenceGradient,
    pub link: SequenceLibraryLink,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum AudioNormalization {
    Song,
    Clip,
    None,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AudioCurveSettings {
    pub low: f32,
    pub high: f32,
    pub attack: f64,
    pub release: f64,
    pub normalization: AudioNormalization,
    pub gain: f32,
    pub floor: f32,
    pub invert: bool,
    pub offset: f32,
    pub response: Vec<SequenceCurvePoint>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FontValue {
    pub file: String,
    pub height: i32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImageValue {
    pub file: String,
    pub size: i32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OptionField {
    pub name: String,
    pub value: SequenceParamValue,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum SequenceParamValue {
    Int {
        value: i32,
    },
    Float {
        value: f32,
    },
    Bool {
        value: bool,
    },
    Color {
        value: String,
    },
    Text {
        value: String,
    },
    Enum {
        value: String,
        fields: Vec<OptionField>,
    },
    Array {
        values: Vec<SequenceParamValue>,
    },
    Marks {
        id: Option<usize>,
    },
    Font {
        value: Option<FontValue>,
    },
    Image {
        value: Option<ImageValue>,
    },
    Curve {
        value: SequenceCurveValue,
    },
    Gradient {
        value: SequenceGradientValue,
    },
    AudioCurve {
        settings: AudioCurveSettings,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiMember {
    LayoutItem { id: usize },
    Shape { id: usize },
    Port { id: usize },
    Control { id: usize },
    Route { id: usize },
    Event { id: usize },
    Clip { id: usize },
    Layer { id: usize },
    Node { id: usize },
    Edge { id: usize },
    Marks { id: usize },
    Mark { collection: usize, index: usize },
    Binding { clip: usize, index: usize },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiField {
    Port,
    Input,
    Channels,
    Output,
    UniverseStart,
    UniverseCount,
    UniverseChannels,
    FseqChannel,
    Destination,
    Interface,
    SenderName,
    Priority,
    Device,
    Pixels,
    Controller,
    FirstChannel,
    ColorOrder,
    Gamma,
    Brightness,
    Always,
    FrameRate,
    Length,
    Copies,
    Binding { target: SequenceAutomationTarget },
    Points,
    Whole,
    Name,
    Description,
    Start,
    Duration,
    Layer,
    Target,
    Definition,
    Placement,
    Scope,
    Param { name: String },
    Color,
    Enabled,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GuiSite {
    pub object: Option<Reference>,
    pub member: Option<GuiMember>,
    pub field: GuiField,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SequenceClipScope {
    PerFixture,
    WholeTarget,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceTarget {
    pub fixture: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiValue {
    Gradient {
        gradient: SequenceGradient,
    },
    Actions {
        actions: Vec<crate::console::ConsoleAction>,
    },
    OptionalSeconds {
        seconds: Option<f64>,
    },
    Count {
        count: u32,
    },
    Routes {
        routes: Vec<crate::setup::GuiPixelRoute>,
    },
    Controller {
        config: crate::setup::SetupControllerConfig,
        ports: Vec<crate::setup::SetupControllerPort>,
    },
    InputDevice {
        driver: crate::setup::GuiInputDriver,
        controls: Vec<crate::setup::GuiInputControl>,
    },
    Text {
        text: String,
    },
    Window {
        window: GuiWindow,
    },
    Marks {
        marks: Vec<GuiMark>,
    },
    Curve {
        points: Vec<SequenceCurvePoint>,
    },
    AudioCurve {
        settings: AudioCurveSettings,
    },
    Description {
        description: Option<String>,
    },
    Id {
        id: usize,
    },
    Param {
        value: SequenceParamValue,
    },
    Target {
        target: SequenceTarget,
    },
    Seconds {
        seconds: f64,
    },
    Scope {
        scope: SequenceClipScope,
    },
    Effect {
        initial_color: String,
        effect: Reference,
    },
    Color {
        color: String,
    },
    Bool {
        value: bool,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum SequenceAutomationTarget {
    ClipParam { clip_id: usize, param: String },
    CompositionNodeParam { node_id: usize, param: String },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GraphConnection {
    pub from_node: usize,
    pub to_node: usize,
    pub input: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GraphPosition {
    pub node_id: usize,
    pub x: f32,
    pub y: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum CompositionGuiEdit {
    CreateLayer {
        name: String,
        color: String,
    },
    SetLayerEnabled {
        id: usize,
        enabled: bool,
    },
    AddMarkCollections {
        collections: Vec<NewMarkCollection>,
    },
    AddGraphOperatorNode {
        operator: Reference,
        initial_color: String,
        x: f32,
        y: f32,
    },
    MoveGraphNodes {
        positions: Vec<GraphPosition>,
    },
    CreateLayerAt {
        name: String,
        color: String,
        x: f32,
        y: f32,
    },
    ConnectGraphNodes {
        connection: GraphConnection,
    },
    ReconnectGraphEdge {
        previous: GraphConnection,
        connection: GraphConnection,
    },
    DeleteGraphItems {
        move_to_layer: Option<usize>,
        node_ids: Vec<usize>,
        layer_ids: Vec<usize>,
        edges: Vec<GraphConnection>,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum SequenceGuiEdit {
    AddClip {
        target: SequenceTarget,
        start_seconds: f64,
        duration_seconds: f64,
        content: NewClipContent,
    },
    MoveClips {
        ids: Vec<usize>,
        time_delta_seconds: f64,
        anchor_lane: usize,
        lane_delta: i32,
    },
    ResizeClips {
        ids: Vec<usize>,
        edge: ResizeEdge,
        automation: SequenceAutomationResize,
        time_delta_seconds: f64,
    },
    ArrangeClips {
        ids: Vec<usize>,
        arrangement: SequenceClipArrangement,
    },
    SplitClips {
        ids: Vec<usize>,
        time_seconds: f64,
    },
    AddMarks {
        collection_id: usize,
        times_seconds: Vec<f64>,
    },
    MoveMarks {
        marks: Vec<SequenceMarkRef>,
        time_delta_seconds: f64,
    },
    ReassignMarkCollection {
        collection_id: usize,
        index: usize,
        target_collection_id: usize,
    },
    DeleteSelection {
        selection: SequenceSelection,
    },
    AddAutomationFor {
        target: SequenceAutomationTarget,
    },
    Bind {
        clip: usize,
        target: SequenceAutomationTarget,
    },
    Composition {
        edit: CompositionGuiEdit,
    },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiEdit {
    Console {
        edit: crate::console::ConsoleGuiEdit,
    },
    Layout {
        edit: crate::spatial::LayoutGuiEdit,
    },
    Fixture {
        edit: crate::spatial::FixtureGuiEdit,
    },
    Project {
        edit: crate::setup::ProjectGuiEdit,
    },
    Put {
        sites: Vec<GuiSite>,
        value: GuiValue,
    },
    Remove {
        sites: Vec<GuiSite>,
    },
    Sequence {
        edit: SequenceGuiEdit,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SequenceMarkRef {
    pub collection_id: usize,
    pub index: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct NewMarkCollection {
    pub name: String,
    pub color: String,
    pub marks_seconds: Vec<f64>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum SequenceSelection {
    Clips { ids: Vec<usize> },
    Marks { marks: Vec<SequenceMarkRef> },
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum SequenceAutomationResize {
    Crop,
    Stretch,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ResizeEdge {
    Left,
    Right,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum NewClipContent {
    Effect {
        initial_color: String,
        effect: Reference,
        scope: SequenceClipScope,
    },
    Automation,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum SequenceClipArrangement {
    AlignStarts { reference: usize },
    AlignEnds { reference: usize },
    AlignBoth { reference: usize },
    MoveStarts { reference: usize },
    MoveEnds { reference: usize },
    AlignCenters { reference: usize },
    MatchDuration { reference: usize },
    StartAfter { reference: usize },
    EndBefore { reference: usize },
    FillGaps,
    ButtTogether,
    DistributeEvenly,
    EqualizeDurations,
    Cascade { step_seconds: f64, reverse: bool },
    QuantizeToMarks { mark_collections: Vec<usize> },
    StretchToMarks { mark_collections: Vec<usize> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GuiMark {
    pub time_seconds: f64,
    pub duration_seconds: f64,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GuiWindow {
    pub low: f32,
    pub high: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IoPosition {
    pub line: usize,
    pub character: usize,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IoRange {
    pub start: IoPosition,
    pub end: IoPosition,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Severity {
    Error,
    Warning,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IoRelated {
    pub path: String,
    pub position: IoPosition,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct IoDiagnostic {
    pub path: String,
    pub range: Option<IoRange>,
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub fix: Option<String>,
    pub related: Vec<IoRelated>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GuiProblem {
    pub site: Option<GuiSite>,
    pub message: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CurveGuiDocument {
    pub path: String,
    pub object_key: String,
    pub description: Option<String>,
    pub points: Vec<SequenceCurvePoint>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GradientGuiDocument {
    pub path: String,
    pub object_key: String,
    pub description: Option<String>,
    pub gradient: SequenceGradient,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "type"
)]
pub enum GuiDocument {
    Project {
        document: Box<crate::setup::ProjectGuiDocument>,
    },
    Controller {
        document: Box<crate::setup::ControllerGuiDocument>,
    },
    InputDevice {
        document: Box<crate::setup::InputDeviceGuiDocument>,
    },
    Layout {
        document: Box<crate::spatial::LayoutGuiDocument>,
    },
    Fixture {
        document: Box<crate::spatial::FixtureGuiDocument>,
    },
    Console {
        document: Box<crate::console::ConsoleGuiDocument>,
    },
    Sequence {
        document: Box<crate::projection::SequenceGuiDocument>,
    },
    Curve {
        document: Box<CurveGuiDocument>,
    },
    Gradient {
        document: Box<GradientGuiDocument>,
    },
    Blocked {
        reason: String,
        diagnostics: Vec<IoDiagnostic>,
    },
}
