use super::Lowering::{
    ArrayLength, ClampUnit, Distance, Dot, Identity, Integral, IsNan, Length, Normalize, Observe,
    PowInt, Primitive, Rotate,
};
use super::{Builtin, Context, ContextValue, Parameter, Signature, Ty};
use donder_ir::Observation as O;
use donder_values::{Kind, Number, Primitive as P};

macro_rules! contexts {
    ($($name:literal: $kind:ident = $value:ident($arg:expr), $description:literal;)+) => {
        pub static CONTEXT: &[Context] = &[$(Context {
            name:$name,kind:Kind::$kind,value:ContextValue::$value($arg),description:$description
        }),+];
    };
}

contexts! {
    "time": Float = Observe(O::Time),
        "Elapsed seconds from the start of the clip for an effect or the start of the sequence for an operator.";
    "duration": Float = Observe(O::Duration),
        "Duration of the clip in seconds for an effect or the sequence in seconds for an operator.";
    "progress": Float = Observe(O::Progress),
        "`time / duration`, in 0..1.";
    "frame": Int = Observe(O::Frame),
        "The frame nearest to `time`, counting from the start of the clip for an effect or the sequence for an operator.";
    "frame_rate": Float = Observe(O::FrameRate),
        "The sequence's frames per second.";
    "pixel.index": Int = Observe(O::Index),
        "Zero-based index of the pixel within the target for an effect or the fixture instance for an operator.";
    "pixel.fraction": Float = Observe(O::Fraction),
        "The pixel index scaled to 0..1 across the target for an effect or the fixture instance for an operator.";
    "pixel.x": Float = Observe(O::X),
        "The pixel's layout x coordinate in meters, after fixture transforms.";
    "pixel.y": Float = Observe(O::Y),
        "The pixel's layout y coordinate in meters.";
    "pixel.z": Float = Observe(O::Z),
        "The pixel's layout z coordinate in meters, toward the viewer.";
    "pixel.member": Int = Observe(O::Member),
        "Which member of the clip's target the pixel belongs to, a fixture or slice, counting from 0 in member order.";
    "pixel.strand": Int = Observe(O::Strand),
        "Zero-based strand number. Each fixture element or wired row or column of a grid counts as one strand. Whole-target scope numbers strands in member order. Per-fixture scope starts at zero for each fixture.";
    "pixel.along": Int = Observe(O::Along),
        "The pixel's place along its strand in wiring order, counting from 0.";
    "target.count": Int = Observe(O::Count),
        "Number of pixels in the target for an effect or the fixture instance for an operator.";
    "target.min_x": Float = Observe(O::MinX),
        "The smallest x coordinate of the target's pixels.";
    "target.min_y": Float = Observe(O::MinY),
        "The smallest y coordinate of the target's pixels.";
    "target.max_x": Float = Observe(O::MaxX),
        "The largest x coordinate of the target's pixels.";
    "target.max_y": Float = Observe(O::MaxY),
        "The largest y coordinate of the target's pixels.";
    "target.min_z": Float = Observe(O::MinZ),
        "The smallest z coordinate of the target's pixels.";
    "target.max_z": Float = Observe(O::MaxZ),
        "The largest z coordinate of the target's pixels.";
    "target.members": Int = Observe(O::Members),
        "Number of members (fixtures or slices) in the clip's target. Both scopes use the full member count.";
    "target.strands": Int = Observe(O::Strands),
        "The number of strands in the target, or in the current fixture for per-fixture scope.";
    "target.strand_length": Int = Observe(O::StrandLength),
        "How many pixels the target's longest strand has.";
    "missing": Float = Constant(Number::MISSING),
        "An absent number. Undefined arithmetic and overflow also yield missing.";
    "PI": Float = Constant(Number::new(core::f32::consts::PI)),
        "π, half a turn in radians.";
    "TAU": Float = Constant(Number::new(core::f32::consts::TAU)),
        "2π, a full turn in radians.";
}

macro_rules! params {
    (($($name:ident:$ty:ident),+, ...) $result:ident $lowering:expr) => {
        params!(true, ($($name:$ty),+) $result $lowering)
    };
    (($($name:ident:$ty:ident),+) $result:ident $lowering:expr) => {
        params!(false, ($($name:$ty),+) $result $lowering)
    };
    ($variadic:expr, ($($name:ident:$ty:ident),+) $result:ident $lowering:expr) => {
        Signature { parameters:&[$(Parameter{name:stringify!($name),ty:Ty::$ty}),+],
            result:Ty::$result, variadic:$variadic, lowering:$lowering }
    };
}

macro_rules! builtins {
    ($($category:literal {
        $($name:ident [$( $args:tt -> $result:ident => $lower:expr; )+]
        $description:literal, $example:literal;)+
    })+) => {
        pub static BUILTINS: &[Builtin] = &[$($(Builtin {
            name:stringify!($name),category:$category, signatures:&[$(params!($args $result $lower)),+],
            description:$description,example:$example,
        }),+),+];
    };
}

builtins! {
    "Math" {
        sin [
            (x: Float) -> Float => Primitive(P::Sin);
        ]
        "Approximate sine of an angle in radians.\nMissing input gives missing.",
        "let wave = sin(time * TAU);";
        cos [
            (x: Float) -> Float => Primitive(P::Cos);
        ]
        "Approximate cosine of an angle in radians.\nMissing input gives missing.",
        "let wave = cos(pixel.fraction * PI);";
        tan [
            (x: Float) -> Float => Primitive(P::Tan);
        ]
        "Approximate tangent of an angle in radians.\nA missing input or a zero approximated cosine gives missing.",
        "let slope = tan(angle);";
        atan2 [
            (y: Float, x: Float) -> Float => Primitive(P::Atan2);
        ]
        "Angle of the point (x, y) from the positive x axis, in radians from -PI to PI.\nPass y first.",
        "let angle = atan2(pixel.y - 1, pixel.x - 1);";
        radians [
            (degrees: Float) -> Float => Primitive(P::Radians);
        ]
        "Convert an angle from degrees to radians.",
        "let turned = sin(radians(direction));";
        degrees [
            (radians: Float) -> Float => Primitive(P::Degrees);
        ]
        "Convert an angle from radians to degrees.",
        "let heading = degrees(atan2(dy, dx));";
        sqrt [
            (x: Float) -> Float => Primitive(P::Sqrt);
        ]
        "Square root.\nNegative numbers and NaN give NaN.",
        "let distance = sqrt(dx * dx + dy * dy);";
        exp [
            (x: Float) -> Float => Primitive(P::Exp);
        ]
        "e raised to `x`.\nOverflow and missing inputs give missing.",
        "let decay = exp(-age * 4.0);";
        log [
            (x: Float) -> Float => Primitive(P::Log);
        ]
        "Natural logarithm.\nNonpositive or missing inputs give missing.",
        "let octave = log(frequency / 440.0) / log(2.0);";
        pow [
            (base: Float, exponent: Int) -> Float => PowInt;
            (base: Float, exponent: Float) -> Float => Primitive(P::Pow);
        ]
        "`base` raised to `exponent`.\nInteger exponents convert to float. A small constant exponent can become a shared product. A negative base with a fractional exponent gives NaN.",
        "let falloff = pow(1.0 - progress, 3);";
        abs [
            (x: Int) -> Int => Primitive(P::Abs);
            (x: Float) -> Float => Primitive(P::Abs);
        ]
        "Absolute value. An int stays an int.\nThe minimum int wraps to itself, like negation.",
        "let distance = abs(pixel.index - center);";
        sign [
            (x: Int) -> Int => Primitive(P::Sign);
            (x: Float) -> Float => Primitive(P::Sign);
        ]
        "-1, 0 or 1 by the sign of `x`. An int stays an int.\nA float zero keeps its sign and NaN stays NaN.",
        "let direction = sign(velocity);";
        min [
            (a: Int, b: Int, ...) -> Int => Primitive(P::Min);
            (a: Float, b: Float, ...) -> Float => Primitive(P::Min);
            (a: Color, b: Color, ...) -> Color => Primitive(P::Min);
        ]
        "The smallest argument, of two or more. Ints give an int. Colors take the smallest of each channel.\nNaN in any float argument gives NaN.",
        "let nearest = min(left, right, top, bottom);";
        max [
            (a: Int, b: Int, ...) -> Int => Primitive(P::Max);
            (a: Float, b: Float, ...) -> Float => Primitive(P::Max);
            (a: Color, b: Color, ...) -> Color => Primitive(P::Max);
        ]
        "The largest argument, of two or more. Ints give an int. Colors take the largest of each channel.\nNaN in any float argument gives NaN.",
        "let first = max(-radius, -pixel.index);";
        clamp [
            (x: Float) -> Float => ClampUnit;
            (x: Int, low: Int, high: Int) -> Int => Primitive(P::Clamp);
            (x: Float, low: Float, high: Float) -> Float => Primitive(P::Clamp);
        ]
        "`x` limited to `low..=high`, or to 0..1 without them. Three ints give an int.\nNaN in any float argument gives NaN. Clamping applies `low` first, so `low > high` gives `high`.",
        "let level = clamp(age / fade);";
        mix [
            (a: Float, b: Float, t: Float) -> Float => Primitive(P::Mix);
            (a: Color, b: Color, t: Float) -> Color => Primitive(P::Mix);
        ]
        "Linear interpolation from `a` at `t = 0` to `b` at `t = 1`.\n`t` outside 0..1 extrapolates. A NaN `t` gives NaN.",
        "let color = mix(#ff0000, #0000ff, pixel.fraction);";
        smoothstep [
            (low: Float, high: Float, x: Float) -> Float => Primitive(P::Smoothstep);
        ]
        "0 below `low`, 1 above `high`, and a smooth cubic between.\nEqual endpoints give missing for every input.",
        "let edge = smoothstep(0.4, 0.6, pixel.fraction);";
        step [
            (edge: Float, x: Float) -> Float => Primitive(P::Step);
        ]
        "0 when `x < edge`, otherwise 1.\nNaN in either argument gives NaN.",
        "let on = step(0.5, progress);";
        integral [
            (parameter: Float) -> Float => Integral;
        ]
        "A float parameter integrated over time, in its units times seconds.\nIntegrates from the clip's start in an effect, or the sequence's start in an operator. A fixed value gives `parameter * time`. Automation is integrated exactly, so a changing speed or rate never jumps. The argument must name a float parameter.",
        "let phase = integral(speed) * TAU;";
    }
    "Rounding and conversion" {
        floor [
            (x: Float) -> Float => Primitive(P::Floor);
        ]
        "The largest whole number at most `x`, as a float.\nA float passed where an int is taken, as an index, a reduction bound or an int argument, is already rounded down. NaN gives NaN.",
        "let step = floor(time * 4.0);";
        ceil [
            (x: Float) -> Float => Primitive(P::Ceil);
        ]
        "The smallest whole number at least `x`, as a float.\nNaN gives NaN.",
        "let bars = ceil(height / 3.0);";
        round [
            (x: Float) -> Float => Primitive(P::Round);
        ]
        "The nearest whole number, halves away from zero, as a float.\n`round(2.5)` is 3 and `round(-2.5)` is -3. NaN gives NaN.",
        "let step = round(time * 40.0);";
        fract [
            (x: Float) -> Float => Primitive(P::Fract);
        ]
        "The fractional part `x - floor(x)`, in `[0, 1)`.\nNegative numbers wrap, so `fract(-0.25)` is 0.75. Missing gives missing.",
        "let phase = fract(time * 0.5 + pixel.fraction);";
        int [
            (x: Float) -> Int => Primitive(P::Int);
        ]
        "A float converted to an int, truncating toward zero.\nSaturates at the int range and turns NaN into zero. Implicit conversion of a present float to an int rounds down.",
        "let whole = int(progress * 10.0) % 2;";
        float [
            (x: Int) -> Float => Primitive(P::Float);
            (x: Float) -> Float => Identity;
            (x: Bool) -> Float => Primitive(P::Float);
        ]
        "A number or bool as a float, where `true` is 1 and `false` is 0.\nInts widen to floats wherever a float is taken, so this is for bools and for naming the type.",
        "let lit = float(pixel.index % 2 == 0);";
    }
    "Missing values" {
        is_present [
            (x: Float) -> Bool => Primitive(P::Present);
        ]
        "Whether this optional number has a finite value.\nFor colors, test the desired channel, for example is_present(red(c)).",
        "guard is_present(last_beat);";
        is_nan [
            (x: Float) -> Bool => IsNan;
        ]
        "Whether `x` is NaN, the missing value.\nOrdered comparisons and equality with NaN are false. Inequality is true.",
        "guard !is_nan(last_beat);";
        value_or [
            (x: Float, replacement: Float, ...) -> Float => Primitive(P::ValueOr);
            (x: Color, replacement: Color, ...) -> Color => Primitive(P::ValueOr);
        ]
        "First present value, independently for each channel of a color.\nEvery argument is always computed. Use an `if` when a replacement is expensive.",
        "let age = value_or(time - mark_at(beats, mark_last_index(beats, time)), 1000.0);";
    }
    "Color" {
        rgb [
            (red: Float, green: Float, blue: Float) -> Color => Primitive(P::Rgb);
        ]
        "A color from three float channels.\nChannels may lie outside 0..1 until the color is written, which clamps them. A NaN channel is written as zero.",
        "let warm = rgb(1.0, 0.6, 0.2);";
        hsv [
            (hue: Float, saturation: Float, value: Float) -> Color => Primitive(P::Hsv);
        ]
        "A color from hue in turns, saturation and value in 0..1.\nHue wraps in both directions, so 1.25 is 0.25. Zero chroma gives gray even when hue is missing.",
        "let rainbow = hsv(pixel.fraction + time * 0.1, 1.0, 1.0);";
        hue [
            (color: Color) -> Float => Primitive(P::Hue);
        ]
        "A color's hue in turns, in `[0, 1)`.\nGrays have hue zero.",
        "let shifted = hsv(hue(source) + 0.5, saturation(source), intensity(source));";
        saturation [
            (color: Color) -> Float => Primitive(P::Saturation);
        ]
        "HSV saturation, normally in 0..1 for nonnegative channels.\nGrays have saturation zero.",
        "let pastel = saturation(source) < 0.5;";
        intensity [
            (color: Color) -> Float => Primitive(P::Intensity);
        ]
        "A color's HSV value, its brightest channel as a fraction of full brightness.\nThe maximum raw channel can be negative or greater than one.",
        "let masked = source * intensity(mask);";
        red [
            (color: Color) -> Float => Primitive(P::Red);
        ]
        "A color's raw red channel.\n`rgb(red(c), green(c), blue(c))` is `c` again.",
        "let warmth = red(source) - blue(source);";
        green [
            (color: Color) -> Float => Primitive(P::Green);
        ]
        "A color's raw green channel.",
        "let swapped = rgb(green(source), red(source), blue(source));";
        blue [
            (color: Color) -> Float => Primitive(P::Blue);
        ]
        "A color's raw blue channel.",
        "let gray = (red(source) + green(source) + blue(source)) / 3.0;";
        invert [
            (color: Color) -> Color => Primitive(P::Invert);
        ]
        "Subtract each channel from full brightness.\nInverting black gives white.",
        "invert(input)";
    }
    "Curves and gradients" {
        curve_integral [
            (curve: Curve, position: Float) -> Float => Observe(O::CurveIntegral);
        ]
        "The area under the curve from position 0 to `position`.\nEnd values are held beyond the authored points, so the area keeps growing past them. A negative position gives a negative area. Multiply by `duration` to integrate a rate over the clip's seconds. An empty curve or a NaN position gives NaN.",
        "let spawned = curve_integral(rate, progress) * duration;";
    }
    "Marks and crossings" {
        mark_last_index [
            (marks: Marks, time: Float) -> Int => Observe(O::MarkLastIndex);
        ]
        "The zero-based index of the last mark at or before `time`.\n-1 before the first mark.",
        "let beat = mark_last_index(beats, time);";
        mark_at [
            (marks: Marks, index: Int) -> Float => Observe(O::MarkAt);
        ]
        "The time in seconds of the mark at `index`.\nNaN outside `0..len(marks)`.",
        "let next = mark_at(beats, beat + 1);";
        mark_duration [
            (marks: Marks, index: Int) -> Float => Observe(O::MarkDuration);
        ]
        "How long the mark at `index` lasts, in seconds.\nZero for an instantaneous mark and for every live mark. NaN outside `0..len(marks)`.",
        "let span = mark_duration(words, mark_last_index(words, time));";
        curve_first_crossing [
            (curve: Curve, value: Float) -> Float => Observe(O::CurveFirstCrossing);
        ]
        "The first position in 0..1 where the curve reaches `value`.\nNaN when it never does, or for an empty curve.",
        "let arrival = curve_first_crossing(chase, pixel.fraction);";
        curve_last_crossing [
            (curve: Curve, value: Float, before: Float) -> Float => Observe(O::CurveLastCrossing);
        ]
        "The last position at or before `before` where the curve reaches `value`.\nNaN when there is none.",
        "let left = curve_last_crossing(chase, pixel.fraction, progress);";
    }
    "Randomness" {
        rand [
            (seed: Float) -> Float => Primitive(P::Rand);
            (seed: Float, key: Float, ...) -> Float => Primitive(P::Rand);
        ]
        "A pseudo-random number in `[0, 1)` hashed from its arguments.\nThe same arguments always give the same value, on every pixel, frame, controller and seek. Pass what identifies a decision (a seed parameter, the pixel, a time bucket, a mark) as separate arguments, the ones fixed for the clip first so their hash is computed once. Integer arguments above 2^24 lose precision. NaN gives NaN.",
        "let twinkle = rand(seed, pixel.index, floor(time * 8));";
    }
    "Collections" {
        len [
            (array: Array) -> Int => ArrayLength;
            (marks: Marks) -> Int => Observe(O::MarkCount);
            (text: Text) -> Int => Observe(O::TextLength);
        ]
        "Count array entries, marks or characters in text.\nIndexing an array, `array[i]`, clamps `i` to the first or last item and floors a float `i`. An empty array gives the item type's default.",
        "let color = colors[pixel.index % len(colors)];";
    }
    "Points" {
        length [
            (point: Point) -> Float => Length;
        ]
        "How far a point is from the origin, the square root of the sum of its coordinates' squares.\nTakes a tuple of any number of coordinates.",
        "let radius = length((pixel.x - center_x, pixel.y - center_y));";
        distance [
            (a: Point, b: Point) -> Float => Distance;
        ]
        "How far apart two points of the same dimension are.",
        "let near = distance((pixel.x, pixel.y), (x, y)) < radius;";
        dot [
            (a: Point, b: Point) -> Float => Dot;
        ]
        "The sum of the products of two points' coordinates.\nWith a direction of length one, how far along it a point lies.",
        "let along = dot((pixel.x, pixel.y), (cos(angle), sin(angle)));";
        normalize [
            (point: Point) -> Point => Normalize;
        ]
        "The point scaled to length one, keeping its direction.\nThe origin has no direction and gives NaN.",
        "let direction = normalize((dx, dy));";
        rotate [
            (point: Point, angle: Float) -> Point => Rotate;
        ]
        "A point `(x, y)` turned `angle` radians counterclockwise about the origin.",
        "let (u, v) = rotate((pixel.x, pixel.y), radians(direction));";
    }
    "Audio" {
        audio_level [
            (time: Float, low: Float, high: Float, attack: Float, decay: Float) -> Float => Observe(O::AudioLevel);
        ]
        "How loud the sequence's audio is between `low` and `high` hertz at `time` seconds, 0..1 of its loudest.\nThe level rises toward louder sound over `attack` seconds and falls over `decay`. A low of 0 or less keeps the lowest frequencies, and a high at or above half the audio's sample rate the highest. The settings are numbers or parameters, fixed per clip, and a parameter that sets one cannot be automated. Time 0 is the clip's start. Outside the audio, and while it is analyzed, the level is 0.",
        "let bass = audio_level(time, 0.0, 200.0, 0.0, 0.2);";
        audio_band [
            (band: Int, bands: Int, time: Float, attack: Float, decay: Float) -> Float => Observe(O::AudioBand);
        ]
        "How loud band `band` of `bands` (up to 128) is at `time` seconds, 0..1.\nThe bands are spaced evenly in pitch from 30 Hz to 16 kHz, band 0 the lowest. A band outside `0..bands` is 0. Each is measured in decibels, where 0 is 60 dB below the loudest band of the audio and 1 is the loudest. `bands`, `attack` and `decay` are numbers or parameters, fixed per clip. `band` may vary by pixel.",
        "let height = audio_band(pixel.index % 16, 16, time, 0.0, 0.1);";
        audio_wave [
            (time: Float) -> Float => Observe(O::AudioWave);
        ]
        "The sequence's audio signal at `time` seconds, -1..1 of its loudest.\nSampled 2000 times a second, so it follows the sound's shape up to 1 kHz.",
        "let sample = audio_wave(time - pixel.fraction * 0.05);";
    }
    "Text" {
        glyph_coverage [
            (font: Font, text: Text, x: Float, y: Float) -> Float => Observe(O::GlyphCoverage);
        ]
        "How much of the point `x`, `y` the text covers, 0..1, in the font's pixels. Measure x from the text's start, y up from the bottom of its line.\nCharacters are smoothed. `step(0.5, coverage)` makes them crisp. Points outside the text are 0. Sample several points for outlines and glow.",
        "let ink = glyph_coverage(font, message, pixel.x * 10.0 - time * 20.0, pixel.y * 10.0);";
        text_width [
            (font: Font, text: Text) -> Float => Observe(O::TextWidth);
        ]
        "How wide the text is in the font, in its pixels.",
        "let start = -text_width(font, message) * progress;";
        char_index [
            (font: Font, text: Text, x: Float) -> Int => Observe(O::CharIndex);
        ]
        "Which character of the text is at `x` in the font's pixels, counting from 0.\n-1 before the text, and its length or more after it.",
        "let color = colors[char_index(font, message, x) % len(colors)];";
        font_height [
            (font: Font) -> Float => Observe(O::FontHeight);
        ]
        "The height of the font's line in pixels.\n0 while the font is prepared, or when its file cannot be read.",
        "let y = pixel.fraction * font_height(font);";
        text_length [
            (text: Text) -> Int => Observe(O::TextLength);
        ]
        "How many characters the text has.",
        "guard text_length(message) > 0;";
        mark_text [
            (marks: Marks, index: Int) -> Text => Observe(O::MarkText);
        ]
        "The label of the mark at `index`, as text, such as a lyric, word or phrase.\nEmpty for a mark without a label or an index outside the collection. The index is fixed for the frame, such as `mark_last_index(words, time)`.",
        "let word = mark_text(words, mark_last_index(words, time));";
        number_text [
            (value: Float, digits: Int) -> Text => Observe(O::NumberText);
        ]
        "The whole part of `value` as decimal text, with leading zeros to at least `digits` digits.\nA negative value starts with `-`. Values beyond about two billion read as their nearest int.",
        "let clock = concat(number_text(minutes, 1), \":\", number_text(seconds, 2));";
        concat [
            (a: Text, b: Text, ...) -> Text => Observe(O::Concat);
        ]
        "The texts one after another, up to 64 characters.",
        "concat(\"Hello \", name)";
    }
    "Images" {
        image_color [
            (image: Image, frame: Int, x: Float, y: Float) -> Color => Observe(O::ImageColor);
        ]
        "Frame `frame` of the image at `x` pixels right of its left edge and `y` up from its bottom.\nColors blend between the centers of its pixels, and fade to black past its edges. Frames repeat, so `frame` may count up forever. A still picture has one frame. The image is chosen once per frame. Black while the image is prepared, or when its file cannot be read.",
        "image_color(picture, int(time * image_rate(picture)), pixel.x * 8.0, pixel.y * 8.0)";
        image_width [
            (image: Image) -> Float => Observe(O::ImageWidth);
        ]
        "How wide the image is in pixels.\n0 while the image is prepared, or when its file cannot be read.",
        "let x = pixel.fraction * image_width(picture);";
        image_height [
            (image: Image) -> Float => Observe(O::ImageHeight);
        ]
        "How tall the image is in pixels.\n0 while the image is prepared, or when its file cannot be read.",
        "let y = (pixel.y - target.min_y) / (target.max_y - target.min_y) * image_height(picture);";
        image_frames [
            (image: Image) -> Int => Observe(O::ImageFrames);
        ]
        "How many frames the image has, with 1 for a still picture.\n0 while the image is prepared, or when its file cannot be read.",
        "let last = image_frames(picture) - 1;";
        image_rate [
            (image: Image) -> Float => Observe(O::ImageRate);
        ]
        "How many frames a second the image shows, with 0 for a still picture.",
        "let shown = int(time * image_rate(picture)) % image_frames(picture);";
    }
}
