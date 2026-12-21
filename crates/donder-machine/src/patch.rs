use crate::{Encoder, Error, Executable, LayoutBuilder, take};
use alloc::vec::Vec;
use core::num::NonZeroU32;
use donder_values::{Color, Number};

#[derive(Clone, Copy, Debug)]
pub enum Channels {
    Rgb([u8; 3]),
    Rgbw([u8; 4]),
    Custom([Color; 4], u8),
}

impl Channels {
    fn width(self) -> Result<u32, Error> {
        fn check<const N: usize>(mut p: [u8; N]) -> Result<u32, Error> {
            p.sort_unstable();
            if p != core::array::from_fn(|i| i as u8) {
                return Err(Error::Encoding);
            }
            Ok(N as u32)
        }
        match self {
            Self::Rgb(p) => check(p),
            Self::Rgbw(p) => check(p),
            Self::Custom(c, n) => {
                if !(1..=4).contains(&n) {
                    return Err(Error::Encoding);
                }
                for color in &c[..n as usize] {
                    let mut positive = false;
                    for component in color.0 {
                        let v = component.get().ok_or(Error::Encoding)?;
                        if !(0.0..=1.0).contains(&v) {
                            return Err(Error::Encoding);
                        }
                        positive |= v > 0.;
                    }
                    if !positive {
                        return Err(Error::Encoding);
                    }
                }
                Ok(u32::from(n))
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Patch {
    pub output: u32,
    pub offset: u32,
    pub count: u32,
    pub channels: Channels,
    pub dither: Option<NonZeroU32>,
    pub corrected: bool,
}

const LEVELS: usize = 256;
const TABLE_BYTES: usize = LEVELS * 2;

impl Patch {
    fn words(self, mut put: impl FnMut(u32)) {
        put(1);
        put(self.output);
        put(self.offset);
        put(self.count);
        put(self.dither.map_or(0, NonZeroU32::get));
        put(u32::from(self.corrected));
        match self.channels {
            Channels::Rgb([r, g, b]) => {
                put(0);
                put(u32::from_le_bytes([r, g, b, 0]));
            }
            Channels::Rgbw(p) => {
                put(1);
                put(u32::from_le_bytes(p));
            }
            Channels::Custom(colors, n) => {
                put(2);
                put(u32::from(n));
                for color in colors.iter().take(n as usize) {
                    for c in color.0 {
                        put(c.get().unwrap_or(f32::NAN).to_bits());
                    }
                }
            }
        }
    }

    fn decode(input: &mut &[u8]) -> Result<Self, Error> {
        let output = take(input)?;
        let offset = take(input)?;
        let count = take(input)?;
        let dither = NonZeroU32::new(take(input)?);
        let corrected = match take(input)? {
            0 => false,
            1 => true,
            _ => return Err(Error::Encoding),
        };
        let tag = take(input)?;
        let data = take(input)?;
        let channels = match tag {
            0 if data < 1 << 24 => {
                let [r, g, b, _] = data.to_le_bytes();
                Channels::Rgb([r, g, b])
            }
            1 => Channels::Rgbw(data.to_le_bytes()),
            2 if (1..=4).contains(&data) => {
                let mut colors = [Color::BLACK; 4];
                for c in &mut colors[..data as usize] {
                    for v in &mut c.0 {
                        *v = Number::new(f32::from_bits(take(input)?));
                    }
                }
                Channels::Custom(colors, data as u8)
            }
            _ => return Err(Error::Encoding),
        };
        Ok(Self {
            output,
            offset,
            count,
            channels,
            dither,
            corrected,
        })
    }
}

#[derive(Default)]
pub(super) struct Directory {
    pub(super) ports: Vec<u32>,
    pub(super) bytes: u32,
    pub(super) packed: u32,
    routing: bool,
}

impl LayoutBuilder {
    pub fn port(&mut self, len: u32) -> Result<(), Error> {
        let d = &mut self.directory;
        if d.routing || !self.painted {
            return Err(Error::Control);
        }
        d.ports.push(len);
        d.packed = d.packed.checked_add(len).ok_or(Error::Extent)?;
        d.bytes = d.bytes.checked_add(8).ok_or(Error::Extent)?;
        Ok(())
    }
    pub fn patch(&mut self, p: Patch) -> Result<(), Error> {
        if p.dither.is_some_and(|r| r != self.rate) {
            return Err(Error::Encoding);
        }
        let d = &mut self.directory;
        d.routing = true;
        let width = p.channels.width()?;
        let len = *d.ports.get(p.output as usize).ok_or(Error::Extent)?;
        if p.offset > len || p.count > (len - p.offset) / width {
            return Err(Error::Extent);
        }
        let mut header = 0;
        p.words(|_| header += 4);
        if p.corrected {
            header += TABLE_BYTES as u32;
        }
        d.bytes = d
            .bytes
            .checked_add(header)
            .and_then(|n| n.checked_add(p.count.checked_mul(4)?))
            .ok_or(Error::Extent)?;
        Ok(())
    }
}

impl Encoder {
    pub fn port(&mut self, len: u32) {
        self.bytes.extend_from_slice(&0u32.to_le_bytes());
        self.bytes.extend_from_slice(&len.to_le_bytes());
    }
    pub fn patch(
        &mut self,
        p: Patch,
        table: Option<&[u16; LEVELS]>,
        pixels: impl ExactSizeIterator<Item = (u32, u32)>,
    ) -> Result<(), Error> {
        if p.corrected != table.is_some() || pixels.len() != p.count as usize {
            return Err(Error::Extent);
        }
        p.words(|w| self.bytes.extend_from_slice(&w.to_le_bytes()));
        if let Some(values) = table {
            for v in values {
                self.bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
        // Three RGB words per pixel already constrain the raster to
        // fewer than 2^29 addresses. Reserve the high bits for phase.
        for (dense, logical) in pixels {
            if dense >= 1 << 29 {
                return Err(Error::Extent);
            }
            let phase = if p.dither.is_some() { logical & 7 } else { 0 };
            self.bytes
                .extend_from_slice(&(dense | phase << 29).to_le_bytes());
        }
        Ok(())
    }
}

pub enum Record<'a> {
    Port(u32),
    Route(Wiring<'a>),
}
pub struct Wiring<'a> {
    pub patch: Patch,
    table: &'a [u8],
    pixels: &'a [u8],
}
impl Wiring<'_> {
    pub fn level(&self, i: u8) -> u32 {
        let j = i as usize * 2;
        u32::from(u16::from_le_bytes([self.table[j], self.table[j + 1]]))
    }
    pub fn pixels(&self) -> impl ExactSizeIterator<Item = (u32, u32)> + '_ {
        self.pixels.as_chunks::<4>().0.iter().map(|word| {
            let v = u32::from_le_bytes(*word);
            (v & ((1 << 29) - 1), v >> 29)
        })
    }
}

fn record<'a>(input: &mut &'a [u8]) -> Result<Record<'a>, Error> {
    match take(input)? {
        0 => Ok(Record::Port(take(input)?)),
        1 => {
            let patch = Patch::decode(input)?;
            let table = input
                .split_off(..if patch.corrected { TABLE_BYTES } else { 0 })
                .ok_or(Error::Extent)?;
            let size = (patch.count as usize).checked_mul(4).ok_or(Error::Extent)?;
            let pixels = input.split_off(..size).ok_or(Error::Extent)?;
            Ok(Record::Route(Wiring {
                patch,
                table,
                pixels,
            }))
        }
        _ => Err(Error::Encoding),
    }
}

pub(super) fn admit(builder: &mut LayoutBuilder, mut input: &[u8]) -> Result<(), Error> {
    while !input.is_empty() {
        match record(&mut input)? {
            Record::Port(len) => builder.port(len)?,
            Record::Route(w) => {
                builder.patch(w.patch)?;
                if w.pixels()
                    .any(|(p, phase)| p >= builder.pixels || phase != 0 && w.patch.dither.is_none())
                {
                    return Err(Error::Extent);
                }
                if w.patch.corrected {
                    let mut prior = 0;
                    for i in 0..=255 {
                        let v = w.level(i);
                        if v < prior || v > 255 * 256 || (i == 0 && v != 0) {
                            return Err(Error::Encoding);
                        }
                        prior = v;
                    }
                }
            }
        }
    }
    Ok(())
}

impl<B: AsRef<[u8]>> Executable<B> {
    pub fn routing(&self) -> impl Iterator<Item = Record<'_>> {
        let mut input = &self.bytes()[self.layout.patch_start as usize..];
        core::iter::from_fn(move || {
            (!input.is_empty()).then(|| record(&mut input).expect("admitted routing"))
        })
    }
}

#[derive(Clone)]
pub struct Ports<'a> {
    input: &'a [u8],
    offset: usize,
}
impl Iterator for Ports<'_> {
    type Item = core::ops::Range<usize>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.input.is_empty() {
            return None;
        }
        let mut next = self.input;
        if take(&mut next).expect("port tag") != 0 {
            return None;
        }
        let start = self.offset;
        self.offset += take(&mut next).expect("port length") as usize;
        self.input = next;
        Some(start..self.offset)
    }
}
impl<B: AsRef<[u8]>> Executable<B> {
    pub fn ports(&self) -> Ports<'_> {
        Ports {
            input: &self.bytes()[self.layout.patch_start as usize..],
            offset: 0,
        }
    }
}
