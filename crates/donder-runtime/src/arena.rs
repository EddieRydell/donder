//! Playback memory: one caller-provided buffer, split front to back into the
//! typed regions a show's workspace needs. Nothing is allocated. [`Size`]
//! counts the regions [`Carve`] hands out, in the same order, so a caller can
//! size the buffer first.
use core::cell::Cell;

/// Every region starts on this alignment.
const ALIGN: usize = 4;

/// A typed view of scratch. All bit patterns are valid backing values.
/// No references to differently typed Rust values alias one another.
pub(crate) trait Element: Copy {
    type Bits: bytemuck::Pod;
    fn encode(self) -> Self::Bits;
    fn decode(bits: Self::Bits) -> Self;
}

impl Element for f32 {
    type Bits = u32;
    fn encode(self) -> u32 {
        self.to_bits()
    }
    fn decode(bits: u32) -> Self {
        Self::from_bits(bits)
    }
}
impl Element for i32 {
    type Bits = u32;
    fn encode(self) -> u32 {
        self as u32
    }
    fn decode(bits: u32) -> Self {
        bits as i32
    }
}
impl Element for bool {
    type Bits = u8;
    fn encode(self) -> u8 {
        u8::from(self)
    }
    fn decode(bits: u8) -> Self {
        bits != 0
    }
}

#[derive(bytemuck::TransparentWrapper)]
#[repr(transparent)]
pub(crate) struct Lane<T: Element>(Cell<T::Bits>);

impl<T: Element> Lane<T> {
    #[inline(always)]
    pub(crate) fn get(&self) -> T {
        T::decode(self.0.get())
    }
    #[inline(always)]
    pub(crate) fn set(&self, value: T) {
        self.0.set(value.encode())
    }

    pub(crate) fn view(cells: &[Cell<T::Bits>]) -> &[Self] {
        use bytemuck::TransparentWrapper;
        Self::wrap_slice(cells)
    }
}

pub(crate) type Row<T> = [Lane<T>; crate::dsl::STRIP];

/// Hands out regions of a buffer, front to back. Every region is filled.
/// The buffer holds at least the bytes [`Size`] counts for the same
/// regions; that is the one invariant carving relies on.
pub(crate) struct Carve<'w> {
    rest: &'w mut [u8],
    /// Whether regions are filled; a re-borrowed buffer keeps its contents.
    fill: bool,
}

impl<'w> Carve<'w> {
    /// Regions of a fresh buffer, each filled with its value.
    pub(crate) fn new(buffer: &'w mut [u8]) -> Self {
        Self {
            rest: buffer,
            fill: true,
        }
    }

    /// The same regions of a buffer carved before, as they are.
    pub(crate) fn again(buffer: &'w mut [u8]) -> Self {
        Self {
            rest: buffer,
            fill: false,
        }
    }

    fn bytes(&mut self, len: usize) -> &'w mut [u8] {
        let rest = core::mem::take(&mut self.rest);
        let padding = rest.as_ptr().align_offset(ALIGN);
        let Some((taken, rest)) = rest
            .get_mut(padding..)
            .and_then(|rest| rest.split_at_mut_checked(len))
        else {
            unreachable!("the buffer holds the bytes Size counts for its regions")
        };
        self.rest = rest;
        taken
    }

    pub(crate) fn values<T: bytemuck::Pod>(&mut self, count: usize, fill: T) -> &'w mut [T] {
        let values: &mut [T] = bytemuck::cast_slice_mut(self.bytes(count * size_of::<T>()));
        if self.fill {
            values.fill(fill);
        }
        values
    }

    pub(crate) fn array<T: bytemuck::Pod, const N: usize>(&mut self, fill: T) -> &'w mut [T; N] {
        let Ok(array) = <&mut [T; N]>::try_from(self.values(N, fill)) else {
            unreachable!("the region holds N values")
        };
        array
    }

    pub(crate) fn cells<T: bytemuck::Pod>(&mut self, count: usize, fill: T) -> &'w [Cell<T>] {
        Cell::from_mut(self.values(count, fill)).as_slice_of_cells()
    }

    pub(crate) fn row<T: Element>(&mut self, fill: T) -> &'w Row<T> {
        let Ok(row) = <&Row<T>>::try_from(Lane::view(self.cells(crate::dsl::STRIP, fill.encode())))
        else {
            unreachable!("the region holds a strip of cells")
        };
        row
    }

    /// `count` cleared flags.
    pub(crate) fn flags(&mut self, count: usize) -> &'w [Cell<bool>] {
        let bytes = self.bytes(count);
        if self.fill {
            bytes.fill(0);
        }
        let flags: &mut [bool] = bytemuck::checked::cast_slice_mut(bytes);
        Cell::from_mut(flags).as_slice_of_cells()
    }
}

/// Counts the bytes of [`Carve`]'s regions in a 4-byte-aligned buffer.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Size {
    pub(crate) bytes: usize,
    overflow: bool,
}

impl Size {
    fn add(&mut self, bytes: Option<usize>) {
        let next = self
            .bytes
            .checked_next_multiple_of(ALIGN)
            .and_then(|aligned| aligned.checked_add(bytes?));
        match next {
            Some(total) => self.bytes = total,
            None => self.overflow = true,
        }
    }

    pub(crate) fn values<T>(&mut self, count: usize) {
        self.add(count.checked_mul(size_of::<T>()));
    }

    pub(crate) fn values_product<T>(&mut self, a: usize, b: usize) {
        self.add(
            a.checked_mul(b)
                .and_then(|count| count.checked_mul(size_of::<T>())),
        );
    }

    pub(crate) fn row<T>(&mut self) {
        self.values::<T>(crate::dsl::STRIP);
    }

    pub(crate) fn flags(&mut self, count: usize) {
        self.add(Some(count));
    }

    pub(crate) fn checked(self) -> Option<usize> {
        (!self.overflow).then_some(self.bytes)
    }
}
