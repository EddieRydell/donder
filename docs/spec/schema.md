# Data document field order

<!-- Generated from crates/donder-model/src/data.rs by `pnpm generate:schema`. Do not edit. -->

The [project language](../project_language.md) defines spelling and scope. Top-level declarations take a name before their record. `@T` is a reference with scope T. A field marked `?` accepts `none` and must still be written. Lists retain order, tuples have exact arity, and vertical bars separate variants or permitted forms. `Params` is the declared parameter map.

```text
Project = { format: Integer, description: String?, layout: @Layout, routes: [Route] }
Route = { target: @Fixture, pixels: PixelSpan?, reverse: Bool, controller: @Controller, port: String, start: RouteStart, encoding: Encoding, gamma: Float, brightness: Float, dither: Bool }
PixelSpan = { start: Integer, count: Integer }
RouteStart =
    Next
  | Channel { channel: Integer }
Encoding =
    Rgb { order: (Integer, Integer, Integer) }
  | Rgbw { order: (Integer, Integer, Integer, Integer) }
  | Channels { colors: [Color] }
Controller = { description: String?, protocol: Protocol }
Protocol =
    E131 { sender_name: String, bind_address: String, priority: Integer, mode: E131Mode, start_universe: Integer, universes: Integer, channels: Integer, fseq_channel: Integer?, ports: [Port] }
  | ArtNet { bind_address: String, destination: String, mode: ArtNetMode, start_universe: Integer, universes: Integer, channels: Integer, fseq_channel: Integer?, ports: [Port] }
  | Donder { device: String, ports: [DonderPort] }
E131Mode =
    Multicast
  | Unicast { destination: String }
Port = { name: String, description: String? }
ArtNetMode =
    Unicast
  | Broadcast
DonderPort = { name: String, description: String?, output: Integer, slots: Integer }
InputDevice = { description: String?, driver: InputDriver, controls: [InputControl] }
InputDriver =
    Keyboard
  | Midi { port: String? }
  | Osc { port: Integer }
InputControl =
    Button { name: Name, description: String?, input: ButtonInput }
  | Axis { name: Name, description: String?, input: AxisInput }
ButtonInput =
    Key { code: KeyCode }
  | Notes { low: Integer, high: Integer, channel: Integer? }
  | ControlChange { number: Integer, channel: Integer? }
  | Address { path: String, argument: Integer }
KeyCode =
    KeyA
  | KeyB
  | KeyC
  | KeyD
  | KeyE
  | KeyF
  | KeyG
  | KeyH
  | KeyI
  | KeyJ
  | KeyK
  | KeyL
  | KeyM
  | KeyN
  | KeyO
  | KeyP
  | KeyQ
  | KeyR
  | KeyS
  | KeyT
  | KeyU
  | KeyV
  | KeyW
  | KeyX
  | KeyY
  | KeyZ
  | Digit0
  | Digit1
  | Digit2
  | Digit3
  | Digit4
  | Digit5
  | Digit6
  | Digit7
  | Digit8
  | Digit9
  | F1
  | F2
  | F3
  | F4
  | F5
  | F6
  | F7
  | F8
  | F9
  | F10
  | F11
  | F12
  | Space
  | Enter
  | Tab
  | Escape
  | Backspace
  | ArrowUp
  | ArrowDown
  | ArrowLeft
  | ArrowRight
  | ShiftLeft
  | ShiftRight
  | ControlLeft
  | ControlRight
  | AltLeft
  | AltRight
  | Minus
  | Equal
  | BracketLeft
  | BracketRight
  | Backslash
  | Semicolon
  | Quote
  | Comma
  | Period
  | Slash
  | Backquote
  | Numpad0
  | Numpad1
  | Numpad2
  | Numpad3
  | Numpad4
  | Numpad5
  | Numpad6
  | Numpad7
  | Numpad8
  | Numpad9
  | NumpadAdd
  | NumpadSubtract
  | NumpadMultiply
  | NumpadDivide
  | NumpadDecimal
  | NumpadEnter
  | Insert
  | Delete
  | Home
  | End
  | PageUp
  | PageDown
  | CapsLock
AxisInput =
    ControlChange { number: Integer, channel: Integer? }
  | PitchBend { channel: Integer? }
  | Address { path: String, argument: Integer, low: Float, high: Float }
Layout = { description: String?, root: [Name], items: [LayoutItem] }
LayoutItem =
    Group { name: Name, description: String?, members: [Name | Slice] }
  | Fixture { name: Name, description: String?, definition: @FixtureDefinition, transform: Transform }
Slice = { fixture: Name, start: Integer, count: Integer }
Transform = { position: (Distance, Distance, Distance), rotation: (Float, Float, Float), scale: (Float, Float, Float) }
FixtureDefinition = { description: String?, shapes: [Shape] }
Shape = { name: Name, diameter: Distance, reverse: Bool, transform: Transform, geometry: Geometry }
Geometry =
    Pixel
  | Line { length: Float, count: Integer }
  | Polyline { points: [(Distance, Distance, Distance)], count: Integer }
  | Arc { radius: Float, start_degrees: Float, sweep_degrees: Float, count: Integer, closed: Bool }
  | Grid { columns: Integer, rows: Integer, width: Float, height: Float, axis: GridAxis, corner: GridCorner, serpentine: Bool }
GridAxis =
    Rows
  | Columns
GridCorner =
    BottomLeft
  | BottomRight
  | TopLeft
  | TopRight
Sequence = { description: String?, duration: Duration, frame_rate: Integer, audio: Path?, marks: [MarkCollection], layers: [Layer], clips: [Clip], graph: Graph }
MarkCollection = { name: Name, description: String?, color: Color, times: [(Duration, Duration) | (Duration, Duration, String)] }
Layer = { name: Name, description: String?, color: Color, enabled: Bool }
Clip = { name: Name, description: String?, target: @Fixture, placement: Placement, content: ClipContent }
Placement =
    Timed { start: Duration, duration: Duration }
  | Played { values: [PlayedValue] }
PlayedValue = { param: Name, from: PlayedQuantity, window: (Float, Float) }
PlayedQuantity =
    Velocity
  | PitchClass
ClipContent =
    Effect { layer: @Layer, scope: Scope, effect: @Effect, params: Params }
  | Automation { curve: InlineCurve, bindings: [Bound] }
Scope =
    PerFixture
  | WholeTarget
InlineCurve =
    Curve { points: [(Float, Float)] }
  | AudioCurve { low: Float, high: Float, attack: Duration, release: Duration, normalization: Normalization, gain: Float, floor: Float, invert: Bool, offset: Float, response: Curve }
Normalization =
    Song
  | Clip
  | None
Curve = { description: String?, points: [(Float, Float)] }
Bound = { binding: Binding, window: (Float, Float) }
Binding =
    ClipParam { clip: @Clip, param: Name }
  | NodeParam { node: @Node, param: Name }
Graph = { nodes: [Node], edges: [Edge] }
Node =
    LayerNode { layer: @Layer, position: (Float, Float) }
  | OperatorNode { name: Name, operator: @Operator, params: Params, position: (Float, Float) }
  | RootNode { position: (Float, Float) }
Edge = { from: @Node, to: @Node }
Console = { description: String?, frame_rate: Integer, marks: [MarkCollection], layers: [Layer], clips: [Clip], always: [Always], events: [On], graph: Graph }
Always = { clip: @Clip, length: Duration }
On = { happening: Happening, control: @Control, actions: [Action] }
Happening =
    Press
  | Release
  | Move
Action =
    Play { clip: @Clip, copies: Integer, length: PlayLength }
  | Start { clip: @Clip, length: Duration }
  | Stop { clip: @Clip }
  | Toggle { clip: @Clip, length: Duration }
  | Mark { into: @Marks }
  | Set { param: Binding, window: (Float, Float) }
PlayLength =
    Fixed { duration: Duration }
  | Scaled { by: LengthSource, shortest: Duration, longest: Duration }
LengthSource =
    Velocity
  | Axis { control: @Control }
Gradient = { description: String?, space: GradientSpace, stops: [(Float, Color)] }
GradientSpace =
    LinearRgb
  | Hsv
  | Oklab
```

## Inline values

The surrounding field determines which shape applies. Inline curves and gradients omit the declaration's description. An AudioCurve response always uses the inline Curve form.

```text
Curve    = { points: [(Float, Float)] }
Gradient = { space: GradientSpace, stops: [(Float, Color)] }
Font     = { file: Path, height: Integer }
Image    = { file: Path, size: Integer }
```
