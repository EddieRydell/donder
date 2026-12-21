//! Borrowed views of the admitted data section. Physical record widths
//! and byte indexing stay within the machine.
use super::{Analysis, Data, Mix};
use donder_values::Tick;
pub enum CurveData<'a> {
    Static(Data<'a>),
    Timeline(Tick, Tick, Data<'a>),
    Played {
        pitch_class: bool,
        low: f32,
        high: f32,
    },
}
pub enum DriverData<'a> {
    Fixed(f32),
    Local(Data<'a>),
    Timeline,
}
pub struct AudioData<'a> {
    samples: Data<'a>,
    pub rate: u32,
    pub channels: usize,
    pub frames: usize,
}
impl AudioData<'_> {
    pub fn get(&self, frame: usize, channel: usize) -> f32 {
        self.samples.float(frame * self.channels + channel)
    }
}
pub struct ImageData<'a> {
    pub width: usize,
    pub height: usize,
    pub frames: i32,
    pub rate: f32,
    pub rgb: &'a [[u8; 3]],
}
impl<'a> Data<'a> {
    pub fn curve(self) -> CurveData<'a> {
        match self.word(0) {
            super::TIMELINE => CurveData::Timeline(
                Tick(self.word(1)),
                Tick(self.word(2)),
                self.part(3, self.words() - 3),
            ),
            tag @ (super::VELOCITY | super::PITCH) => CurveData::Played {
                pitch_class: tag == super::PITCH,
                low: self.float(1),
                high: self.float(2),
            },
            _ => CurveData::Static(self),
        }
    }
    pub fn points(self) -> usize {
        self.word(0) as usize
    }
    pub fn point(self, i: usize) -> (f32, f32) {
        (self.float(i * 2 + 1), self.float(i * 2 + 2))
    }
    pub fn stops(self) -> (Mix, usize) {
        (
            match self.word(0) {
                0 => Mix::LinearRgb,
                1 => Mix::Hsv,
                _ => Mix::Oklab,
            },
            self.word(1) as usize,
        )
    }
    pub fn stop(self, i: usize) -> (f32, [f32; 3]) {
        (
            self.float(2 + i * 4),
            core::array::from_fn(|j| self.float(i * 4 + 3 + j)),
        )
    }
    pub fn driver(self) -> DriverData<'a> {
        match self.word(0) {
            0 => DriverData::Fixed(self.float(1)),
            1 => DriverData::Local(self.part(1, self.words() - 1)),
            _ => DriverData::Timeline,
        }
    }
    pub fn windows(self) -> impl Iterator<Item = (Tick, Tick, f32, f32, Self)> {
        let mut at = 2;
        (0..self.word(1)).map(move |_| {
            let p = self.part(at + 4, 1 + 2 * self.word(at + 4) as usize);
            let item = (
                Tick(self.word(at)),
                Tick(self.word(at + 1)),
                self.float(at + 2),
                self.float(at + 3),
                p,
            );
            at += 4 + p.words();
            item
        })
    }
    pub fn audio(self, wanted: Analysis) -> Option<AudioData<'a>> {
        let mut cursor = 1;
        for _ in 0..self.word(0) {
            let tag = self.word(cursor);
            cursor += 1;
            let i = cursor;
            let (key, channels) = match tag {
                0 => (Analysis::Wave, 1),
                1 => {
                    cursor += 4;
                    (
                        Analysis::Level(
                            self.float(i),
                            self.float(i + 1),
                            self.float(i + 2),
                            self.float(i + 3),
                        ),
                        1,
                    )
                }
                _ => {
                    cursor += 3;
                    let n = self.word(i);
                    (
                        Analysis::Bands(n as u8, self.float(i + 1), self.float(i + 2)),
                        n as usize,
                    )
                }
            };
            let rate = self.word(cursor);
            let count = self.word(cursor + 1) as usize;
            cursor += 2;
            if key == wanted {
                return Some(AudioData {
                    rate,
                    channels,
                    frames: count / channels,
                    samples: self.part(cursor, count),
                });
            }
            cursor += count;
        }
        None
    }
    fn mark_times(self) -> &'a [[u8; 4]] {
        &self.0.as_chunks::<4>().0[1..][..self.word(0) as usize]
    }
    pub fn mark_count(self) -> usize {
        self.word(0) as usize
    }
    pub fn mark_at(self, index: usize) -> Option<Tick> {
        self.mark_times()
            .get(index)
            .map(|&w| Tick(u32::from_le_bytes(w)))
    }
    pub fn mark_last_index(self, origin: Tick, seconds: f32) -> i32 {
        self.mark_times()
            .partition_point(|&w| Tick(u32::from_le_bytes(w)).seconds_since(origin) <= seconds)
            as i32
            - 1
    }
    pub fn mark_details(self, index: usize) -> Option<(Tick, impl Iterator<Item = u32>)> {
        if index >= self.mark_count() {
            return None;
        }
        let mut cursor = 1 + self.mark_count();
        let (duration, len) = if cursor == self.words() {
            (Tick(0), 0)
        } else {
            for _ in 0..index {
                cursor += 2 + self.word(cursor + 1) as usize;
            }
            (Tick(self.word(cursor)), self.word(cursor + 1) as usize)
        };
        Some((duration, (0..len).map(move |i| self.word(cursor + 2 + i))))
    }
    pub fn font_height(self) -> usize {
        self.word(0) as usize
    }
    pub fn glyph(self, c: u32) -> Option<(f32, i32, usize, &'a [u8])> {
        let mut cursor = 2;
        for _ in 0..self.word(1) {
            let width = self.word(cursor + 3) as usize;
            let n = width * self.font_height();
            if self.word(cursor) == c {
                let start = (cursor + 4) * 4;
                return Some((
                    self.float(cursor + 1),
                    self.word(cursor + 2) as i32,
                    width,
                    &self.0[start..start + n],
                ));
            }
            cursor += 4 + n.div_ceil(4);
        }
        None
    }
    pub fn image(self) -> ImageData<'a> {
        let width = self.word(0) as usize;
        let height = self.word(1) as usize;
        let frames = self.word(3) as i32;
        let rgb = &self.0[16..].as_chunks::<3>().0[..width * height * frames as usize];
        ImageData {
            width,
            height,
            frames,
            rate: self.float(2),
            rgb,
        }
    }
}
