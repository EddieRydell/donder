# Effect language builtins

<!-- Generated from crates/donder-compiler/src/elaborate/builtins.rs by `pnpm generate:builtins`; do not edit. -->

Every builtin function, context value and signal method of the [effect language](effect_language.md). A call takes a signature its arguments fit exactly, and otherwise one they fit with int arguments widened to floats, so an int is accepted wherever a float is expected and signatures with int forms keep ints as ints when every argument is an int, and a float where an int is taken rounds down. A builtin marked `...` takes more arguments, folding them left. Given tuples, a builtin of numbers applies item by item.

## Context values

| Name | Type | Meaning |
| --- | --- | --- |
| `time` | float | Seconds since the effect's clip started; in an operator, since the sequence started. |
| `duration` | float | The clip's duration in seconds; in an operator, the sequence's. |
| `progress` | float | `time / duration`, in 0..1. |
| `frame` | int | Frames since the effect's clip started, the nearest frame to `time`; in an operator, since the sequence started. |
| `frame_rate` | float | The sequence's frames per second. |
| `pixel.index` | int | The pixel's zero-based index within the target; in an operator, within its fixture instance. |
| `pixel.fraction` | float | The pixel's index scaled to 0..1 across the target; in an operator, across its fixture instance. |
| `pixel.x` | float | The pixel's layout x coordinate in meters, after fixture transforms. |
| `pixel.y` | float | The pixel's layout y coordinate in meters. |
| `pixel.z` | float | The pixel's layout z coordinate in meters, toward the viewer. |
| `pixel.member` | int | Which member of the clip's target the pixel belongs to, a fixture or slice, counting from 0 in member order. |
| `pixel.strand` | int | The strand the pixel lies on, counting from 0: each element of a fixture is one, and each row or column of a grid as it is wired. A whole target numbers its members' strands in member order; per fixture, each fixture's own. |
| `pixel.along` | int | The pixel's place along its strand in wiring order, counting from 0. |
| `target.count` | int | How many pixels the target has; in an operator, its fixture instance. |
| `target.min_x` | float | The smallest x coordinate of the target's pixels. |
| `target.min_y` | float | The smallest y coordinate of the target's pixels. |
| `target.max_x` | float | The largest x coordinate of the target's pixels. |
| `target.max_y` | float | The largest y coordinate of the target's pixels. |
| `target.min_z` | float | The smallest z coordinate of the target's pixels. |
| `target.max_z` | float | The largest z coordinate of the target's pixels. |
| `target.members` | int | How many members, fixtures or slices, the clip's target has, per fixture as for the whole target. |
| `target.strands` | int | How many strands the target has: per fixture, the fixture's. |
| `target.strand_length` | int | How many pixels the target's longest strand has. |
| `missing` | float | An absent number. Undefined arithmetic and overflow also yield missing. |
| `PI` | float | π, half a turn in radians. |
| `TAU` | float | 2π, a full turn in radians. |

## Math

### `sin`

```text
sin(x: float) -> float
```

Sine of an angle in radians.
NaN gives NaN. Never folded at compile time, so host and device agree.

```text
let wave = sin(time * TAU);
```

### `cos`

```text
cos(x: float) -> float
```

Cosine of an angle in radians.
NaN gives NaN.

```text
let wave = cos(pixel.fraction * PI);
```

### `tan`

```text
tan(x: float) -> float
```

Tangent of an angle in radians.
Grows without bound near odd multiples of PI / 2. NaN gives NaN.

```text
let slope = tan(angle);
```

### `atan2`

```text
atan2(y: float, x: float) -> float
```

Angle of the point (x, y) from the positive x axis, in radians from -PI to PI.
Note the argument order: y first.

```text
let angle = atan2(pixel.y - 1, pixel.x - 1);
```

### `radians`

```text
radians(degrees: float) -> float
```

An angle in degrees, in radians.

```text
let turned = sin(radians(direction));
```

### `degrees`

```text
degrees(radians: float) -> float
```

An angle in radians, in degrees.

```text
let heading = degrees(atan2(dy, dx));
```

### `sqrt`

```text
sqrt(x: float) -> float
```

Square root.
Negative numbers and NaN give NaN.

```text
let distance = sqrt(dx * dx + dy * dy);
```

### `exp`

```text
exp(x: float) -> float
```

e raised to `x`.
Overflow and missing inputs give missing.

```text
let decay = exp(-age * 4.0);
```

### `log`

```text
log(x: float) -> float
```

Natural logarithm.
Nonpositive or missing inputs give missing.

```text
let octave = log(frequency / 440.0) / log(2.0);
```

### `pow`

```text
pow(base: float, exponent: int) -> float
pow(base: float, exponent: float) -> float
```

`base` raised to `exponent`.
Integer exponents convert to float. A small constant exponent can become a shared product. A negative base with a fractional exponent gives NaN.

```text
let falloff = pow(1.0 - progress, 3);
```

### `abs`

```text
abs(x: int) -> int
abs(x: float) -> float
```

Absolute value; an int stays an int.
The int minimum wraps to itself, like negation.

```text
let distance = abs(pixel.index - center);
```

### `sign`

```text
sign(x: int) -> int
sign(x: float) -> float
```

-1, 0 or 1 by the sign of `x`; an int stays an int.
A float zero keeps its sign and NaN stays NaN.

```text
let direction = sign(velocity);
```

### `min`

```text
min(a: int, b: int, ...) -> int
min(a: float, b: float, ...) -> float
min(a: color, b: color, ...) -> color
```

The smallest argument, of two or more. Ints give an int; colors take the smallest of each channel.
NaN in any float argument gives NaN.

```text
let nearest = min(left, right, top, bottom);
```

### `max`

```text
max(a: int, b: int, ...) -> int
max(a: float, b: float, ...) -> float
max(a: color, b: color, ...) -> color
```

The largest argument, of two or more. Ints give an int; colors take the largest of each channel.
NaN in any float argument gives NaN.

```text
let first = max(-radius, -pixel.index);
```

### `clamp`

```text
clamp(x: float) -> float
clamp(x: int, low: int, high: int) -> int
clamp(x: float, low: float, high: float) -> float
```

`x` limited to `low..=high`, or to 0..1 without them. Three ints give an int.
NaN in any float argument gives NaN. Clamping applies `low` first, so `low > high` gives `high`.

```text
let level = clamp(age / fade);
```

### `mix`

```text
mix(a: float, b: float, t: float) -> float
mix(a: color, b: color, t: float) -> color
```

Linear interpolation from `a` at `t = 0` to `b` at `t = 1`.
`t` outside 0..1 extrapolates. A NaN `t` gives NaN.

```text
let color = mix(#ff0000, #0000ff, pixel.fraction);
```

### `smoothstep`

```text
smoothstep(low: float, high: float, x: float) -> float
```

0 below `low`, 1 above `high`, and a smooth cubic between.
Equal endpoints give missing for every input.

```text
let edge = smoothstep(0.4, 0.6, pixel.fraction);
```

### `step`

```text
step(edge: float, x: float) -> float
```

0 when `x < edge`, otherwise 1.
NaN in either argument gives NaN.

```text
let on = step(0.5, progress);
```

### `integral`

```text
integral(parameter: float) -> float
```

A float parameter integrated over time, in its units times seconds.
Integrates from the clip's start in an effect, or the sequence's start in an operator. A fixed value gives `parameter * time`; automation is integrated exactly, so a changing speed or rate never jumps. The argument must name a float parameter.

```text
let phase = integral(speed) * TAU;
```

## Rounding and conversion

### `floor`

```text
floor(x: float) -> float
```

The largest whole number at most `x`, as a float.
A float passed where an int is taken, as an index, a reduction bound or an int argument, is already rounded down. NaN gives NaN.

```text
let step = floor(time * 4.0);
```

### `ceil`

```text
ceil(x: float) -> float
```

The smallest whole number at least `x`, as a float.
NaN gives NaN.

```text
let bars = ceil(height / 3.0);
```

### `round`

```text
round(x: float) -> float
```

The nearest whole number, halves away from zero, as a float.
`round(2.5)` is 3 and `round(-2.5)` is -3. NaN gives NaN.

```text
let step = round(time * 40.0);
```

### `fract`

```text
fract(x: float) -> float
```

The fractional part `x - floor(x)`, in `[0, 1)`.
Negative numbers wrap: `fract(-0.25)` is 0.75. Missing gives missing.

```text
let phase = fract(time * 0.5 + pixel.fraction);
```

### `int`

```text
int(x: float) -> int
```

A float converted to an int, truncating toward zero.
Saturates at the int range and turns NaN into zero. Rarely needed: a float where an int is taken is rounded down on its own.

```text
let whole = int(progress * 10.0) % 2;
```

### `float`

```text
float(x: int) -> float
float(x: float) -> float
float(x: bool) -> float
```

A number or bool as a float: `true` is 1 and `false` is 0.
Ints widen to floats wherever a float is taken, so this is for bools and for naming the type.

```text
let lit = float(pixel.index % 2 == 0);
```

## Missing values

### `is_present`

```text
is_present(x: float) -> bool
```

Whether this optional number has a finite value.
For colors, test the desired channel, for example is_present(red(c)).

```text
guard is_present(last_beat);
```

### `is_nan`

```text
is_nan(x: float) -> bool
```

Whether `x` is NaN, the missing value.
Ordered comparisons and equality with NaN are false. Inequality is true.

```text
guard !is_nan(last_beat);
```

### `value_or`

```text
value_or(x: float, replacement: float, ...) -> float
value_or(x: color, replacement: color, ...) -> color
```

First present value, independently for each channel of a color.
Every argument is always computed; use an `if` when a replacement is expensive.

```text
let age = value_or(time - mark_at(beats, mark_last_index(beats, time)), 1000.0);
```

## Color

### `rgb`

```text
rgb(red: float, green: float, blue: float) -> color
```

A color from three float channels.
Channels may lie outside 0..1 until the color is written, which clamps them; a NaN channel is written as zero.

```text
let warm = rgb(1.0, 0.6, 0.2);
```

### `hsv`

```text
hsv(hue: float, saturation: float, value: float) -> color
```

A color from hue in turns, saturation and value in 0..1.
Hue wraps in both directions, so 1.25 is 0.25. Zero chroma gives gray even when hue is missing.

```text
let rainbow = hsv(pixel.fraction + time * 0.1, 1.0, 1.0);
```

### `hue`

```text
hue(color: color) -> float
```

A color's hue in turns, in `[0, 1)`.
Grays have hue zero.

```text
let shifted = hsv(hue(source) + 0.5, saturation(source), intensity(source));
```

### `saturation`

```text
saturation(color: color) -> float
```

HSV saturation, normally in 0..1 for nonnegative channels.
Grays have saturation zero.

```text
let pastel = saturation(source) < 0.5;
```

### `intensity`

```text
intensity(color: color) -> float
```

A color's HSV value: its brightest channel as a fraction of full brightness.
The maximum raw channel can be negative or greater than one.

```text
let masked = source * intensity(mask);
```

### `red`

```text
red(color: color) -> float
```

A color's raw red channel.
`rgb(red(c), green(c), blue(c))` is `c` again.

```text
let warmth = red(source) - blue(source);
```

### `green`

```text
green(color: color) -> float
```

A color's raw green channel.

```text
let swapped = rgb(green(source), red(source), blue(source));
```

### `blue`

```text
blue(color: color) -> float
```

A color's raw blue channel.

```text
let gray = (red(source) + green(source) + blue(source)) / 3.0;
```

### `invert`

```text
invert(color: color) -> color
```

Each channel complemented: full brightness minus the channel.
Inverting black gives white.

```text
invert(input)
```

## Curves and gradients

### `curve_integral`

```text
curve_integral(curve: curve, position: float) -> float
```

The area under the curve from position 0 to `position`.
End values are held beyond the authored points, so the area keeps growing past them; a negative position gives a negative area. Multiply by `duration` to integrate a rate over the clip's seconds. An empty curve or a NaN position gives NaN.

```text
let spawned = curve_integral(rate, progress) * duration;
```

## Marks and crossings

### `mark_last_index`

```text
mark_last_index(marks: marks, time: float) -> int
```

The zero-based index of the last mark at or before `time`.
-1 before the first mark.

```text
let beat = mark_last_index(beats, time);
```

### `mark_at`

```text
mark_at(marks: marks, index: int) -> float
```

The time in seconds of the mark at `index`.
NaN outside `0..len(marks)`.

```text
let next = mark_at(beats, beat + 1);
```

### `mark_duration`

```text
mark_duration(marks: marks, index: int) -> float
```

How long the mark at `index` lasts, in seconds.
Zero for an instantaneous mark and for every live mark; NaN outside `0..len(marks)`.

```text
let span = mark_duration(words, mark_last_index(words, time));
```

### `curve_first_crossing`

```text
curve_first_crossing(curve: curve, value: float) -> float
```

The first position in 0..1 where the curve reaches `value`.
NaN when it never does, or for an empty curve.

```text
let arrival = curve_first_crossing(chase, pixel.fraction);
```

### `curve_last_crossing`

```text
curve_last_crossing(curve: curve, value: float, before: float) -> float
```

The last position at or before `before` where the curve reaches `value`.
NaN when there is none.

```text
let left = curve_last_crossing(chase, pixel.fraction, progress);
```

## Randomness

### `rand`

```text
rand(seed: float) -> float
rand(seed: float, key: float, ...) -> float
```

A pseudo-random number in `[0, 1)` hashed from its arguments.
Pure: the same arguments always give the same value, on every pixel, frame, controller and seek. Pass what identifies a decision (a seed parameter, the pixel, a time bucket, a mark) as separate arguments, the ones fixed for the clip first so their hash is computed once. Integer arguments above 2^24 lose precision. NaN gives NaN.

```text
let twinkle = rand(seed, pixel.index, floor(time * 8));
```

## Collections

### `len`

```text
len(array: array<T>) -> int
len(marks: marks) -> int
len(text: text) -> int
```

How many items an array or marks collection holds, or characters a text.
Indexing an array, `array[i]`, clamps `i` to the first or last item and floors a float `i`; an empty array gives the item type's default.

```text
let color = colors[pixel.index % len(colors)];
```

## Points

### `length`

```text
length(point: (float, ...)) -> float
```

How far a point is from the origin: the square root of the sum of its coordinates' squares.
Takes a tuple of any number of coordinates.

```text
let radius = length((pixel.x - center_x, pixel.y - center_y));
```

### `distance`

```text
distance(a: (float, ...), b: (float, ...)) -> float
```

How far apart two points of the same dimension are.

```text
let near = distance((pixel.x, pixel.y), (x, y)) < radius;
```

### `dot`

```text
dot(a: (float, ...), b: (float, ...)) -> float
```

The sum of the products of two points' coordinates.
With a direction of length one, how far along it a point lies.

```text
let along = dot((pixel.x, pixel.y), (cos(angle), sin(angle)));
```

### `normalize`

```text
normalize(point: (float, ...)) -> (float, ...)
```

The point scaled to length one, keeping its direction.
The origin has no direction and gives NaN.

```text
let direction = normalize((dx, dy));
```

### `rotate`

```text
rotate(point: (float, ...), angle: float) -> (float, ...)
```

A point `(x, y)` turned `angle` radians counterclockwise about the origin.

```text
let (u, v) = rotate((pixel.x, pixel.y), radians(direction));
```

## Audio

### `audio_level`

```text
audio_level(time: float, low: float, high: float, attack: float, decay: float) -> float
```

How loud the sequence's audio is between `low` and `high` hertz at `time` seconds, 0..1 of its loudest.
The level rises toward louder sound over `attack` seconds and falls over `decay`. A low of 0 or less keeps the lowest frequencies, and a high at or above half the audio's sample rate the highest. The settings are numbers or parameters, fixed per clip, and a parameter that sets one cannot be automated. Time 0 is the clip's start; outside the audio, and while it is analyzed, the level is 0.

```text
let bass = audio_level(time, 0.0, 200.0, 0.0, 0.2);
```

### `audio_band`

```text
audio_band(band: int, bands: int, time: float, attack: float, decay: float) -> float
```

How loud band `band` of `bands` (up to 128) is at `time` seconds, 0..1.
The bands are spaced evenly in pitch from 30 Hz to 16 kHz, band 0 the lowest; a band outside `0..bands` is 0. Each is measured in decibels: 0 is 60 dB below the loudest band of the audio and 1 is the loudest. `bands`, `attack` and `decay` are numbers or parameters, fixed per clip; `band` may vary by pixel.

```text
let height = audio_band(pixel.index % 16, 16, time, 0.0, 0.1);
```

### `audio_wave`

```text
audio_wave(time: float) -> float
```

The sequence's audio signal at `time` seconds, -1..1 of its loudest.
Sampled 2000 times a second, so it follows the sound's shape up to 1 kHz.

```text
let sample = audio_wave(time - pixel.fraction * 0.05);
```

## Text

### `glyph_coverage`

```text
glyph_coverage(font: font, text: text, x: float, y: float) -> float
```

How much of the point `x`, `y` the text covers, 0..1, in the font's pixels: x from the text's start, y up from the bottom of its line.
Characters are smoothed; `step(0.5, coverage)` makes them crisp. Points outside the text are 0. Sample several points for outlines and glow.

```text
let ink = glyph_coverage(font, message, pixel.x * 10.0 - time * 20.0, pixel.y * 10.0);
```

### `text_width`

```text
text_width(font: font, text: text) -> float
```

How wide the text is in the font, in its pixels.

```text
let start = -text_width(font, message) * progress;
```

### `char_index`

```text
char_index(font: font, text: text, x: float) -> int
```

Which character of the text is at `x` in the font's pixels, counting from 0.
-1 before the text, and its length or more after it.

```text
let color = colors[char_index(font, message, x) % len(colors)];
```

### `font_height`

```text
font_height(font: font) -> float
```

The height of the font's line in pixels.
0 while the font is prepared, or when its file cannot be read.

```text
let y = pixel.fraction * font_height(font);
```

### `text_length`

```text
text_length(text: text) -> int
```

How many characters the text has.

```text
guard text_length(message) > 0;
```

### `mark_text`

```text
mark_text(marks: marks, index: int) -> text
```

The label of the mark at `index`, as text: a lyric, word or phrase.
Empty for a mark without a label or an index outside the collection. The index is fixed for the frame, such as `mark_last_index(words, time)`.

```text
let word = mark_text(words, mark_last_index(words, time));
```

### `number_text`

```text
number_text(value: float, digits: int) -> text
```

The whole part of `value` as decimal text, with leading zeros to at least `digits` digits.
A negative value starts with `-`. Values beyond about two billion read as their nearest int.

```text
let clock = concat(number_text(minutes, 1), ":", number_text(seconds, 2));
```

### `concat`

```text
concat(a: text, b: text, ...) -> text
```

The texts one after another, up to 64 characters.

```text
concat("Hello ", name)
```

## Images

### `image_color`

```text
image_color(image: image, frame: int, x: float, y: float) -> color
```

Frame `frame` of the image at `x` pixels right of its left edge and `y` up from its bottom.
Colors blend between the centers of its pixels, and fade to black past its edges. Frames repeat, so `frame` may count up forever; a still picture has one frame. The image is chosen once a frame, not per pixel. Black while the image is prepared, or when its file cannot be read.

```text
image_color(picture, int(time * image_rate(picture)), pixel.x * 8.0, pixel.y * 8.0)
```

### `image_width`

```text
image_width(image: image) -> float
```

How wide the image is in pixels.
0 while the image is prepared, or when its file cannot be read.

```text
let x = pixel.fraction * image_width(picture);
```

### `image_height`

```text
image_height(image: image) -> float
```

How tall the image is in pixels.
0 while the image is prepared, or when its file cannot be read.

```text
let y = (pixel.y - target.min_y) / (target.max_y - target.min_y) * image_height(picture);
```

### `image_frames`

```text
image_frames(image: image) -> int
```

How many frames the image has: 1 for a still picture.
0 while the image is prepared, or when its file cannot be read.

```text
let last = image_frames(picture) - 1;
```

### `image_rate`

```text
image_rate(image: image) -> float
```

How many frames a second the image shows: 0 for a still picture.

```text
let shown = int(time * image_rate(picture)) % image_frames(picture);
```
