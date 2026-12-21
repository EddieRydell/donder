//! Read-only resources. Every region is a contiguous sequence of typed
//! records. Sizes are derived without touching sample or image contents.
use crate::{Encoder, Error, Instructions, LayoutBuilder, Sense, Slot, Stack};
use alloc::{collections::BTreeMap, vec::Vec};
use donder_values::{Kind, TEXT_LIMIT, Tick};
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Origin {
    Timed(Tick, Tick),
    Played(u32),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    None,
    Data { offset: u32, words: u32 },
    LiveMarks(u32),
    Axis(u32),
    Track(u32, u32),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Query {
    pub operation: Read,
    pub source: Source,
    pub origin: Origin,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Family {
    Curve,
    Gradient,
    Marks,
    Audio,
    Image,
    Font,
    Driver,
    Plain,
}
#[derive(Clone, Copy)]
enum Operand {
    Int,
    Float,
    Color,
    Text,
}
macro_rules! reads{
    ($( $op:ident : $family:ident ($($arg:ident),*) -> $out:ident),* $(,)?)=>{
        #[derive(Clone,Copy,Debug,Eq,PartialEq)]
        #[repr(u8)]
        pub enum Read{$($op),*}
        impl Read{
            const ALL:&[Self]=&[$(Self::$op),*];
            fn signature(self)->(Family,&'static [Operand],Operand){
                match self{$(Self::$op=>(Family::$family,&[$(Operand::$arg),*],Operand::$out)),*}
            }
        }
    }
}
reads! {
    CurveAt:Curve(Float)->Float,CurveIntegral:Curve(Float)->Float,
    CurveFirstCrossing:Curve(Float)->Float,CurveLastCrossing:Curve(Float,Float)->Float,
    GradientAt:Gradient(Float)->Color,
    MarkCount:Marks()->Int,MarkAt:Marks(Int)->Float,MarkDuration:Marks(Int)->Float,
    MarkText:Marks(Int)->Text,MarkLastIndex:Marks(Float)->Int,
    Automation:Driver()->Float,Integral:Driver()->Float,
    TextAt:Plain(Text,Int)->Int,NumberText:Plain(Float,Int)->Text,Concat:Plain(Text,Text)->Text,
    GlyphCoverage:Font(Text,Float,Float)->Float,CharIndex:Font(Text,Float)->Int,
    TextWidth:Font(Text)->Float,FontHeight:Font()->Float,
    ImageColor:Image(Int,Float,Float)->Color,ImageRate:Image()->Float,
    ImageWidth:Image()->Float,ImageHeight:Image()->Float,ImageFrames:Image()->Int,
    AudioWave:Audio(Float)->Float,AudioLevel:Audio(Float,Float,Float,Float,Float)->Float,
    AudioBand:Audio(Int,Int,Float,Float,Float)->Float,
}
impl Query {
    // Header: opcode, operation, three-bit source, played bit, and the
    // first source operand. Full-width timestamps retain exact microseconds.
    pub(super) fn words(self, opcode: u32, mut put: impl FnMut(u32)) {
        let (source, first, second) = match self.source {
            Source::Data { offset, words } => (0, words, Some(offset)),
            Source::None => (1, 0, None),
            Source::LiveMarks(slot) => (2, slot, None),
            Source::Axis(slot) => (3, slot, None),
            Source::Track(axis, slot) => (4, axis, Some(slot)),
        };
        let played = u32::from(matches!(self.origin, Origin::Played(_)));
        let header = opcode | ((self.operation as u32) << 8) | (source << 16) | (played << 19);
        crate::instruction::operand(header, 20, first, &mut put);
        if let Some(extra) = second {
            put(extra);
        }
        match self.origin {
            Origin::Timed(t, d) => {
                put(t.0);
                put(d.0)
            }
            Origin::Played(s) => put(s),
        }
    }
    pub(super) fn decode(
        header: u32,
        mut next: impl FnMut() -> Result<u32, Error>,
    ) -> Result<Self, Error> {
        let operation = *Read::ALL
            .get(((header >> 8) & 255) as usize)
            .ok_or(Error::Encoding)?;
        let first = crate::instruction::extended(header, 20, &mut next)?;
        let source = match (header >> 16) & 7 {
            0 => Source::Data {
                offset: next()?,
                words: first,
            },
            1 if first == 0 => Source::None,
            2 => Source::LiveMarks(first),
            3 => Source::Axis(first),
            4 => Source::Track(first, next()?),
            _ => return Err(Error::Encoding),
        };
        let origin = if header & (1 << 19) == 0 {
            Origin::Timed(Tick(next()?), Tick(next()?))
        } else {
            Origin::Played(next()?)
        };
        Ok(Self {
            operation,
            source,
            origin,
        })
    }
}

#[derive(Default)]
pub(super) struct Resources {
    pub(super) words: u32,
    data: BTreeMap<u32, (u32, Family)>,
}
impl LayoutBuilder {
    pub(super) fn inspect(&mut self, q: Query) -> Result<Option<Kind>, Error> {
        let (family, inputs, output) = q.operation.signature();
        match q.origin {
            Origin::Timed(t, d) if d.0 > 0 && t.checked_add(d).is_some() => {}
            Origin::Played(s) => {
                self.schema.sense(s, Sense::Active)?;
            }
            _ => return Err(Error::Encoding),
        }
        match (q.source, family) {
            (Source::None, Family::Plain) => {}
            (Source::LiveMarks(s), Family::Marks) => {
                self.schema.sense(s, Sense::Count)?;
            }
            (Source::Track(axis, slot), Family::Driver)
                if q.operation == Read::Integral
                    && self.schema.tracks.get(&slot) == Some(&(axis, q.origin)) => {}
            (Source::Axis(s), _) if family == Family::Curve || q.operation == Read::Automation => {
                self.schema.sense(s, Sense::Axis)?;
            }
            (Source::Data { offset, words }, f) if f != Family::Plain && words > 0 => {
                let r = &mut self.resources;
                if offset == r.words {
                    r.words = r.words.checked_add(words).ok_or(Error::Extent)?;
                    r.data.insert(offset, (words, f));
                } else if r.data.get(&offset) != Some(&(words, f)) {
                    return Err(Error::DataFlow);
                }
            }
            _ => return Err(Error::DataFlow),
        }
        for input in inputs.iter().rev() {
            self.consume(match input {
                Operand::Int => &[Kind::Int],
                Operand::Float => &[Kind::Float],
                Operand::Color => &[Kind::Color],
                Operand::Text => &[Kind::Int; TEXT_LIMIT + 1],
            })?;
        }
        Ok(match output {
            Operand::Int => Some(Kind::Int),
            Operand::Float => Some(Kind::Float),
            Operand::Color => Some(Kind::Color),
            Operand::Text => {
                self.words = self
                    .words
                    .checked_add((TEXT_LIMIT + 1) as u32)
                    .ok_or(Error::Extent)?;
                self.live.extend([Slot::Value(Kind::Int); TEXT_LIMIT + 1]);
                self.peak = self.peak.max(self.words);
                None
            }
        })
    }
}

#[path = "view.rs"]
mod view;
pub use view::{AudioData, CurveData, DriverData, ImageData};

// Ordinary curves start with a point count. Counts this large cannot
// fit in the 32-bit byte extent even with no other sections.
const TIMELINE: u32 = u32::MAX;
const VELOCITY: u32 = u32::MAX - 1;
const PITCH: u32 = u32::MAX - 2;
#[derive(Clone, Copy)]
pub struct Data<'a>(&'a [u8]);
impl Data<'_> {
    fn words(self) -> usize {
        self.0.len() / 4
    }
    fn word(self, i: usize) -> u32 {
        u32::from_le_bytes(self.0.as_chunks::<4>().0[i])
    }
    fn float(self, i: usize) -> f32 {
        f32::from_bits(self.word(i))
    }
    fn part(self, start: usize, n: usize) -> Self {
        Self(&self.0[start * 4..][..n * 4])
    }
}
impl<'a> Instructions<'a> {
    pub fn data(&self, q: Query) -> Data<'a> {
        let Source::Data { offset, words } = q.source else {
            return Data(&[]);
        };
        Data(self.resources).part(offset as usize, words as usize)
    }
}
impl Stack<'_> {
    pub fn take_line(&mut self) -> [u32; TEXT_LIMIT + 1] {
        self.cursor -= TEXT_LIMIT + 1;
        let mut text = [0; TEXT_LIMIT + 1];
        text.copy_from_slice(&self.data[self.cursor..self.cursor + TEXT_LIMIT + 1]);
        text[0] = text[0].min(TEXT_LIMIT as u32);
        text
    }
    pub fn put_line(&mut self, line: impl Iterator<Item = u32>) {
        let start = self.cursor;
        self.cursor += TEXT_LIMIT + 1;
        let data = &mut self.data[start..self.cursor];
        data.fill(0);
        for (i, v) in line.take(TEXT_LIMIT).enumerate() {
            data[i + 1] = v;
            data[0] += 1;
        }
    }
}

/// A descriptor stream for the selected data section. In sizing mode only
/// counts are consumed, including for bitmaps and sampled audio.
#[derive(Default)]
pub struct Pack<'a> {
    encoder: Option<&'a mut Encoder>,
    words: u32,
}

impl<'a> Pack<'a> {
    pub fn encoding(e: &'a mut Encoder) -> Self {
        Self {
            encoder: Some(e),
            words: 0,
        }
    }
    pub fn words(&self) -> u32 {
        self.words
    }
    fn reserve(&mut self, n: usize) -> Result<(), Error> {
        self.words = self
            .words
            .checked_add(u32::try_from(n).map_err(|_| Error::Extent)?)
            .ok_or(Error::Extent)?;
        Ok(())
    }
    fn put(&mut self, words: &[u32]) -> Result<(), Error> {
        self.reserve(words.len())?;
        if let Some(e) = self.encoder.as_mut() {
            for w in words {
                e.bytes.extend_from_slice(&w.to_le_bytes())
            }
        }
        Ok(())
    }
    fn bytes(&mut self, n: usize, data: impl Iterator<Item = u8>) -> Result<(), Error> {
        self.reserve(n.div_ceil(4))?;
        if let Some(e) = self.encoder.as_mut() {
            let start = e.bytes.len();
            e.bytes.extend(data);
            if e.bytes.len() - start != n {
                return Err(Error::Extent);
            }
            e.bytes.resize(start + n.next_multiple_of(4), 0);
        }
        Ok(())
    }
    pub fn count(&mut self, n: usize) -> Result<(), Error> {
        self.put(&[u32::try_from(n).map_err(|_| Error::Extent)?])
    }
    pub fn curve(
        &mut self,
        p: &[(donder_values::Number, donder_values::Number)],
    ) -> Result<(), Error> {
        self.count(p.len())?;
        self.reserve(p.len().checked_mul(2).ok_or(Error::Extent)?)?;
        if let Some(e) = self.encoder.as_mut() {
            for &(x, y) in p {
                for n in [x, y] {
                    e.bytes
                        .extend_from_slice(&n.get().ok_or(Error::Encoding)?.to_le_bytes());
                }
            }
        }
        Ok(())
    }
    /// The points already contain the authored output range. Their
    /// coordinates are relative to this absolute automation window.
    pub fn timeline_curve(
        &mut self,
        start: Tick,
        duration: Tick,
        points: &[(donder_values::Number, donder_values::Number)],
    ) -> Result<(), Error> {
        ensure(duration.0 > 0 && start.checked_add(duration).is_some() && !points.is_empty())?;
        self.put(&[TIMELINE, start.0, duration.0])?;
        self.curve(points)
    }
    pub fn played_curve(&mut self, pitch_class: bool, low: f32, high: f32) -> Result<(), Error> {
        ensure(low.is_finite() && high.is_finite())?;
        self.put(&[
            if pitch_class { PITCH } else { VELOCITY },
            low.to_bits(),
            high.to_bits(),
        ])
    }
    pub fn gradient(
        &mut self,
        space: Mix,
        n: usize,
        points: impl Iterator<Item = (f32, [f32; 3])>,
    ) -> Result<(), Error> {
        self.put(&[space as u32])?;
        self.count(n)?;
        self.reserve(n.checked_mul(4).ok_or(Error::Extent)?)?;
        if let Some(e) = self.encoder.as_mut() {
            let start = e.bytes.len();
            for (x, [a, b, c]) in points {
                for v in [x, a, b, c] {
                    e.bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            if (e.bytes.len() - start) / 16 != n {
                return Err(Error::Extent);
            }
        }
        Ok(())
    }
    /// The ordered tick column is followed by a detail record per mark
    /// exactly when a duration or label is present anywhere in the set.
    /// The resource's word count distinguishes the two lengths.
    pub fn marks<'m>(
        &mut self,
        marks: impl ExactSizeIterator<Item = (Tick, Tick, &'m str)> + Clone,
    ) -> Result<(), Error> {
        self.count(marks.len())?;
        let mut details = false;
        for (time, duration, label) in marks.clone() {
            self.put(&[time.0])?;
            details |= duration.0 != 0 || !label.is_empty();
        }
        if details {
            for (_, duration, label) in marks {
                self.put(&[duration.0])?;
                self.count(label.chars().count())?;
                for c in label.chars() {
                    self.put(&[c as u32])?
                }
            }
        }
        Ok(())
    }
    pub fn fixed(&mut self, v: f32) -> Result<(), Error> {
        self.put(&[0, v.to_bits()])
    }
    pub fn local(
        &mut self,
        p: &[(donder_values::Number, donder_values::Number)],
    ) -> Result<(), Error> {
        self.put(&[1])?;
        self.curve(p)
    }
    pub fn timeline(&mut self, n: usize) -> Result<(), Error> {
        self.put(&[2])?;
        self.count(n)
    }
    pub fn window(&mut self, t: Tick, d: Tick, a: f32, b: f32) -> Result<(), Error> {
        self.put(&[t.0, d.0, a.to_bits(), b.to_bits()])
    }
    pub fn glyph(
        &mut self,
        c: char,
        advance: f32,
        left: i32,
        width: u16,
        coverage: &[u8],
    ) -> Result<(), Error> {
        self.put(&[c as u32, advance.to_bits(), left as u32, u32::from(width)])?;
        self.bytes(coverage.len(), coverage.iter().copied())
    }
    pub fn image(
        &mut self,
        w: u16,
        h: u16,
        rate: f32,
        frames: &[Vec<[u8; 3]>],
    ) -> Result<(), Error> {
        self.put(&[u32::from(w), u32::from(h), rate.to_bits()])?;
        self.count(frames.len())?;
        let n = frames
            .len()
            .checked_mul(usize::from(w) * usize::from(h) * 3)
            .ok_or(Error::Extent)?;
        self.bytes(n, frames.iter().flatten().flatten().copied())
    }
    pub fn audio(
        &mut self,
        settings: Analysis,
        rate: u32,
        samples: &[donder_values::Number],
    ) -> Result<(), Error> {
        match settings {
            Analysis::Wave => self.put(&[0])?,
            Analysis::Level(a, b, c, d) => {
                self.put(&[1, a.to_bits(), b.to_bits(), c.to_bits(), d.to_bits()])?
            }
            Analysis::Bands(n, a, b) => self.put(&[2, u32::from(n), a.to_bits(), b.to_bits()])?,
        }
        self.put(&[rate])?;
        self.count(samples.len())?;
        self.reserve(samples.len())?;
        if let Some(e) = self.encoder.as_mut() {
            for v in samples {
                e.bytes
                    .extend_from_slice(&v.get().ok_or(Error::Encoding)?.to_le_bytes());
            }
        }
        Ok(())
    }
}
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Mix {
    LinearRgb,
    Hsv,
    Oklab,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Analysis {
    Wave,
    Level(f32, f32, f32, f32),
    Bands(u8, f32, f32),
}

struct Check<'a>(&'a [u8]);
impl Check<'_> {
    fn word(&mut self) -> Result<u32, Error> {
        crate::take(&mut self.0)
    }
    fn float(&mut self) -> Result<f32, Error> {
        let x = f32::from_bits(self.word()?);
        ensure(x.is_finite())?;
        Ok(x)
    }
    fn bytes(&mut self, n: u32) -> Result<(), Error> {
        let size = n as usize;
        let data = self
            .0
            .split_off(..size.checked_next_multiple_of(4).ok_or(Error::Extent)?)
            .ok_or(Error::Extent)?;
        ensure(data[size..].iter().all(|&b| b == 0))
    }
    fn points(&mut self, width: u32, normalized: bool, required: bool) -> Result<(), Error> {
        let mut last = -1.;
        let count = self.word()?;
        ensure(!required || count != 0)?;
        for _ in 0..count {
            let x = self.float()?;
            ensure(unit(x) && x >= last)?;
            last = x;
            for _ in 0..width {
                let y = self.float()?;
                ensure(!normalized || unit(y))?;
            }
        }
        Ok(())
    }
    fn data(&mut self, family: Family) -> Result<(), Error> {
        match family {
            Family::Plain => return Err(Error::Encoding),
            Family::Curve => match Check(self.0).word()? {
                TIMELINE => {
                    self.word()?;
                    let start = self.word()?;
                    let duration = self.word()?;
                    ensure(duration > 0 && start.checked_add(duration).is_some())?;
                    self.points(1, false, true)?;
                }
                VELOCITY | PITCH => {
                    self.word()?;
                    self.float()?;
                    self.float()?;
                }
                _ => self.points(1, false, false)?,
            },
            Family::Gradient => {
                ensure(self.word()? <= 2)?;
                self.points(3, false, false)?;
            }
            Family::Marks => {
                let count = self.word()?;
                let mut previous = 0;
                let mut times = Check(self.0);
                for _ in 0..count {
                    let t = self.word()?;
                    ensure(t >= previous)?;
                    previous = t;
                }
                if !self.0.is_empty() {
                    let mut details = false;
                    for _ in 0..count {
                        let d = self.word()?;
                        ensure(times.word()?.checked_add(d).is_some())?;
                        let n = self.word()?;
                        ensure(n <= TEXT_LIMIT as u32)?;
                        details |= d != 0 || n != 0;
                        for _ in 0..n {
                            ensure(
                                char::from_u32(self.word()?)
                                    .is_some_and(|c| c != '\n' && c != '\r'),
                            )?;
                        }
                    }
                    ensure(details)?;
                }
            }
            Family::Driver => match self.word()? {
                0 => {
                    self.float()?;
                }
                1 => self.points(1, false, true)?,
                2 => {
                    let n = self.word()?;
                    ensure(n > 0)?;
                    let mut last = 0;
                    for _ in 0..n {
                        let t = self.word()?;
                        let d = self.word()?;
                        ensure(t >= last && d > 0)?;
                        last = t.checked_add(d).ok_or(Error::Extent)?;
                        self.float()?;
                        self.float()?;
                        self.points(1, true, true)?;
                    }
                }
                _ => return Err(Error::Encoding),
            },
            Family::Font => {
                let h = self.word()?;
                let count = self.word()?;
                ensure(h <= 256 && (h != 0 || count == 0))?;
                let mut prev = None;
                for _ in 0..count {
                    let code = self.word()?;
                    ensure(char::from_u32(code).is_some() && prev.is_none_or(|p| code > p))?;
                    prev = Some(code);
                    ensure(self.float()? >= 0.)?;
                    self.word()?;
                    let width = self.word()?;
                    ensure(width <= u32::from(u16::MAX))?;
                    self.bytes(width * h)?;
                }
            }
            Family::Image => {
                let w = self.word()?;
                let h = self.word()?;
                let rate = self.float()?;
                let n = self.word()?;
                ensure(if n == 0 {
                    w == 0 && h == 0 && rate == 0.
                } else {
                    (1..=256).contains(&w)
                        && (1..=256).contains(&h)
                        && (0.0..=50.).contains(&rate)
                        && (n == 1) == (rate == 0.)
                })?;
                self.bytes((w * h * 3).checked_mul(n).ok_or(Error::Extent)?)?;
            }
            Family::Audio => {
                for _ in 0..self.word()? {
                    let tag = self.word()?;
                    let width = match tag {
                        0 => 1,
                        1 => {
                            ensure(
                                self.float()? < self.float()?
                                    && self.float()? >= 0.
                                    && self.float()? >= 0.,
                            )?;
                            1
                        }
                        2 => {
                            let n = self.word()?;
                            ensure(
                                (1..=128).contains(&n)
                                    && self.float()? >= 0.
                                    && self.float()? >= 0.,
                            )?;
                            n
                        }
                        _ => return Err(Error::Encoding),
                    };
                    let rate = self.word()?;
                    let count = self.word()?;
                    ensure(rate != 0 && (tag != 0 || rate == 2000) && count.is_multiple_of(width))?;
                    for _ in 0..count {
                        let x = self.float()?;
                        ensure(unit(x) || (tag == 0 && unit(-x)))?;
                    }
                }
            }
        }
        ensure(self.0.is_empty())
    }
}
fn ensure(valid: bool) -> Result<(), Error> {
    if valid { Ok(()) } else { Err(Error::Encoding) }
}
fn unit(x: f32) -> bool {
    (0.0..=1.0).contains(&x)
}
impl Resources {
    pub(super) fn admit(&self, input: &mut &[u8]) -> Result<(), Error> {
        for &(size, family) in self.data.values() {
            let n = (size as usize).checked_mul(4).ok_or(Error::Extent)?;
            Check(input.split_off(..n).ok_or(Error::Extent)?).data(family)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Check, Data, Family, PITCH, Pack, TIMELINE, Tick, VELOCITY};
    use alloc::vec::Vec;
    use donder_values::Number;

    fn bytes(words: &[u32]) -> Vec<u8> {
        words.iter().flat_map(|word| word.to_le_bytes()).collect()
    }
    #[test]
    fn driven_curves_preserve_the_static_record_size() {
        let points = [
            (Number::ZERO, Number::new(-3.0)),
            (Number::new(1.), Number::new(8.)),
        ];
        let mut pack = Pack::default();
        pack.curve(&points).unwrap();
        assert_eq!(pack.words(), 5);
        let mut pack = Pack::default();
        pack.timeline_curve(Tick(20), Tick(40), &points).unwrap();
        assert_eq!(pack.words(), 8);
        let mut pack = Pack::default();
        pack.played_curve(true, 2., -1.).unwrap();
        assert_eq!(pack.words(), 3);
        assert!(pack.timeline_curve(Tick(0), Tick(1), &[]).is_err());
        assert!(pack.timeline_curve(Tick(0), Tick(0), &points).is_err());
        assert!(
            pack.timeline_curve(Tick(u32::MAX), Tick(1), &points)
                .is_err()
        );
        assert!(pack.played_curve(false, f32::NAN, 0.).is_err());
    }
    #[test]
    fn curve_sources_require_their_own_live_state_kind() {
        use crate::{Instruction, LayoutBuilder, Origin, Query, Read, Setup, Source};
        use donder_values::Scalar;
        let timed = Origin::Timed(Tick(0), Tick(1));
        for (source, origin) in [
            (Source::Axis(1), timed),
            (Source::Axis(0), Origin::Played(0)),
            (
                Source::Data {
                    offset: 0,
                    words: 3,
                },
                Origin::Played(0),
            ),
        ] {
            let mut layout = LayoutBuilder::new(1, 100.try_into().unwrap());
            layout
                .push(Instruction::Setup(Setup::Control { slot: 0, id: 1 }))
                .unwrap();
            layout
                .push(Instruction::Load(Scalar::Float(Number::ZERO)))
                .unwrap();
            assert!(
                layout
                    .push(Instruction::Inspect(Query {
                        operation: Read::CurveAt,
                        source,
                        origin
                    }))
                    .is_err()
            );
        }
    }
    #[test]
    fn malformed_driven_curve_records_are_rejected() {
        for words in [
            &[TIMELINE][..],
            &[TIMELINE, 0, 0, 1, 0, 0],
            &[TIMELINE, u32::MAX, 1, 1, 0, 0],
            &[TIMELINE, 0, 1, 0],
            &[TIMELINE, 0, 1, 2, 1f32.to_bits(), 0, 0, 0],
            &[TIMELINE, 0, 1, 1, 0, f32::INFINITY.to_bits()],
            &[PITCH, 0],
            &[VELOCITY, 0, 0, 0],
            &[PITCH, 0, f32::NAN.to_bits()],
        ] {
            assert!(
                Check(&bytes(words)).data(Family::Curve).is_err(),
                "{words:?}"
            );
        }
    }
    #[test]
    fn mark_times_and_details_are_canonical() {
        for (duration, label, extra) in [(0, "", 0), (0, "?", 7), (7, "", 6)] {
            let marks = [
                (Tick(10), Tick(0), ""),
                (Tick(15), Tick(duration), label),
                (Tick(15), Tick(0), ""),
            ];
            let mut pack = Pack::default();
            pack.marks(marks.into_iter()).unwrap();
            assert_eq!(pack.words(), 4 + extra);
            let mut words = alloc::vec![3, 10, 15, 15];
            if extra > 0 {
                words.extend([0, 0, duration, u32::from(!label.is_empty())]);
                words.extend(label.chars().map(u32::from));
                words.extend([0, 0]);
            }
            let input = bytes(&words);
            Check(&input).data(Family::Marks).unwrap();
            let data = Data(&input);
            assert_eq!(data.mark_count(), 3);
            assert_eq!(data.mark_last_index(Tick(15), 0.), 2);
            assert_eq!(data.mark_last_index(Tick(15), -0.000001), 0);
            assert_eq!(data.mark_last_index(Tick(15), f32::NAN), -1);
            for (i, (t, d, text)) in marks.iter().enumerate() {
                assert_eq!(data.mark_at(i), Some(*t));
                let (length, label) = data.mark_details(i).unwrap();
                assert_eq!(length, *d);
                assert!(label.eq(text.chars().map(u32::from)));
            }
            assert_eq!(data.mark_at(3), None);
            assert!(data.mark_details(usize::MAX).is_none());
        }
        let empty = bytes(&[0]);
        Check(&empty).data(Family::Marks).unwrap();
        assert_eq!(Data(&empty).mark_last_index(Tick(0), 0.), -1);
    }
    #[test]
    fn malformed_mark_records_are_rejected() {
        for words in [
            &[1][..],              // Missing time.
            &[2, 4, 3],            // Unsorted.
            &[1, 3, 0, 0],         // Unneeded detail block.
            &[2, 1, 2, 1, 0],      // Incomplete detail block.
            &[1, u32::MAX, 1, 0],  // End overflows.
            &[1, 0, 0, 1],         // Truncated text.
            &[1, 0, 0, 1, 0xd800], // Invalid Unicode scalar.
            &[1, 0, 0, 1, 10],     // Line break.
            &[1, 0, 1, 0, 0],      // Trailing word.
        ] {
            assert!(
                Check(&bytes(words)).data(Family::Marks).is_err(),
                "{words:?}"
            );
        }
    }
}
