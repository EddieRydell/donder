use crate::{Error, Instructions, LayoutBuilder, Stack};
use alloc::vec::Vec;
use donder_values::{Kind, Scalar};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Span {
    Fixed {
        lo: i32,
        hi: i32,
    },
    /// Independent, equally sized recurrences at each caller coordinate.
    Pixels {
        lo: i32,
        hi: i32,
    },
    Fixtures {
        column: u32,
        groups: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scan {
    pub offset: u32,
    pub width: u32,
    pub span: Span,
}
impl Scan {
    pub(super) fn encode(self, mut put: impl FnMut(u32)) {
        put(self.offset);
        put(self.width);
        match self.span {
            Span::Fixed { lo, hi } | Span::Pixels { lo, hi } => {
                put(if matches!(self.span, Span::Fixed { .. }) {
                    0
                } else {
                    2
                });
                put(lo as u32);
                put(hi as u32);
            }
            Span::Fixtures { column, groups } => {
                put(1);
                put(column);
                put(groups);
            }
        }
    }
    pub(super) fn decode(mut next: impl FnMut() -> Result<u32, Error>) -> Result<Self, Error> {
        let offset = next()?;
        let width = next()?;
        let span = match next()? {
            0 => Span::Fixed {
                lo: next()? as i32,
                hi: next()? as i32,
            },
            2 => Span::Pixels {
                lo: next()? as i32,
                hi: next()? as i32,
            },
            1 => Span::Fixtures {
                column: next()?,
                groups: next()?,
            },
            _ => return Err(Error::Encoding),
        };
        Ok(Self {
            offset,
            width,
            span,
        })
    }
    pub fn step(self) -> usize {
        self.width as usize
    }
    fn cell(self, code: &Instructions<'_>, pixel: usize, index: i32) -> usize {
        let n = index.max(0) as usize;
        let entry = match self.span {
            Span::Fixed { lo, hi } => n.min(hi.max(lo).abs_diff(lo) as usize),
            Span::Pixels { lo, hi } => {
                let len = hi.max(lo).abs_diff(lo) as usize;
                pixel * (len + 1) + n.min(len)
            }
            Span::Fixtures { column, .. } => {
                let (base, len, ordinal) = code.fixture(column, pixel);
                base + ordinal + n.min(len)
            }
        };
        self.offset as usize + entry * self.step()
    }
    pub fn fetch(
        self,
        code: &Instructions<'_>,
        table: &[u32],
        pixel: usize,
        index: i32,
        stack: &mut Stack<'_>,
    ) {
        let at = self.cell(code, pixel, index);
        self.load_words(table, at, stack);
    }
    fn load_words(self, table: &[u32], at: usize, stack: &mut Stack<'_>) {
        let end = stack.cursor + self.step();
        stack.data[stack.cursor..end].copy_from_slice(&table[at..at + self.step()]);
        stack.cursor = end;
    }
    pub fn clear_layer(self, table: &mut [u32], pixels: usize) {
        table[self.offset as usize..][..pixels * self.step()].fill(0);
    }

    pub fn previous(self, table: &[u32], at: usize, stack: &mut Stack<'_>) {
        self.load_words(table, self.offset as usize + at * self.step(), stack);
    }
    pub fn save(self, table: &mut [u32], at: usize, stack: &mut Stack<'_>) {
        let start = self.offset as usize + at * self.step();
        table[start..start + self.step()]
            .copy_from_slice(&stack.data[stack.cursor - self.step()..stack.cursor]);
        stack.cursor = 0;
    }
}

impl Instructions<'_> {
    pub fn fixture(&self, column: u32, pixel: usize) -> (usize, usize, usize) {
        let get = |c| match self.column(Kind::Int, c, pixel) {
            Some(Scalar::Int(i)) => i as usize,
            _ => unreachable!("fixture column"),
        };
        (get(column), get(column + 1), get(column + 3))
    }
    pub fn physical(&self, column: u32, index: usize) -> usize {
        match self.column(Kind::Int, column + 2, index) {
            Some(Scalar::Int(i)) => i as usize,
            _ => unreachable!("fixture coordinate"),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Seed,
    Step,
    Layer,
    Clip,
}

#[derive(Default)]
pub(super) struct Tables {
    pub(super) peak: u32,
    pub(super) size: u32,
    pub(super) groups: Option<u32>,
    pub(super) pending: Option<(Scan, Phase)>,
    pub(super) signature: Vec<crate::Slot>,
    pub(super) finished: Vec<(Scan, Vec<crate::Slot>)>,
}

impl LayoutBuilder {
    pub fn table_words(&self) -> u32 {
        if self.painted { 0 } else { self.tables.size }
    }
    pub(super) fn mapping(&mut self, column: u32) -> Result<(), Error> {
        if let Some(existing) = self.mapping {
            if existing != column {
                return Err(Error::DataFlow);
            }
        } else {
            if column as usize != self.columns.len() {
                return Err(Error::DataFlow);
            }
            self.mapping = Some(column);
            self.columns.extend([Kind::Int; 4]);
        }
        Ok(())
    }
    pub(super) fn stage(&mut self, s: Scan, phase: Phase) -> Result<(), Error> {
        if self.count != self.block_start
            || self.tables.pending.is_some()
            || s.offset != self.tables.size
        {
            return Err(Error::Control);
        }
        let cells = match s.span {
            Span::Fixed { lo, hi } => hi.max(lo).abs_diff(lo).checked_add(1),
            Span::Pixels { lo, hi } => hi
                .max(lo)
                .abs_diff(lo)
                .checked_add(1)
                .and_then(|len| len.checked_mul(self.pixels)),
            Span::Fixtures { column, groups } => {
                self.mapping(column)?;
                if self
                    .tables
                    .groups
                    .replace(groups)
                    .is_some_and(|old| old != groups)
                {
                    return Err(Error::Extent);
                }
                self.pixels.checked_add(groups)
            }
        }
        .ok_or(Error::Extent)?;
        let size = cells.checked_mul(s.step() as u32).ok_or(Error::Extent)?;
        self.tables.size = self.tables.size.checked_add(size).ok_or(Error::Extent)?;
        self.tables.peak = self.tables.peak.max(self.tables.size);
        self.tables.pending = Some((s, phase));
        Ok(())
    }

    pub(super) fn finish_stage(&mut self, scan: Scan, signature: Vec<crate::Slot>) {
        self.tables.pending = None;
        self.tables.finished.push((scan, signature));
        self.live.clear();
        self.words = 0;
        self.scratch = self.scratch.max(self.peak);
        self.peak = 0;
        self.block_start = self.count + 1;
    }
}

// Each fixture occupies one consecutive span in the permutation. Prove
// count, inverse membership, totality and the extra seed cell per fixture.
pub(super) fn validate(table: &[u8], n: usize, groups: Option<u32>) -> Result<(), Error> {
    let cell = |i: usize| u32::from_le_bytes(table.as_chunks::<4>().0[i]) as usize;
    let mut base = 0;
    let mut ordinal = 0;
    let mut seen = alloc::vec![false;n];
    while base < n {
        let first = cell(n * 2 + base);
        if first >= n {
            return Err(Error::Extent);
        }
        let len = cell(n + first);
        if len == 0 || len > n - base {
            return Err(Error::Extent);
        }
        for i in base..base + len {
            let pixel = cell(n * 2 + i);
            if pixel >= n
                || seen[pixel]
                || cell(pixel) != base
                || cell(n + pixel) != len
                || cell(n * 3 + pixel) != ordinal
            {
                return Err(Error::Extent);
            }
            seen[pixel] = true;
        }
        base += len;
        ordinal += 1;
    }
    if groups.is_some_and(|g| g as usize != ordinal) {
        return Err(Error::Extent);
    }
    Ok(())
}
