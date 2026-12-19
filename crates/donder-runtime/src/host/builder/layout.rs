use super::{Target, format};
use alloc::vec::Vec;

impl Target {
    pub(super) fn boundaries(&self) -> impl Iterator<Item = usize> {
        let pixels = &self.pixels;
        (1..=pixels.len()).filter(|&index| {
            if index == pixels.len() {
                return true;
            }
            let (before, next) = (&pixels[index - 1], &pixels[index]);
            !(before.fixture_index == next.fixture_index
                && before.fixture_pixel_index.checked_add(1) == Some(next.fixture_pixel_index)
                && before.pixel_index.checked_add(1) == Some(next.pixel_index)
                && before.pixel_count == next.pixel_count)
        })
    }

    pub(super) fn runs(&self) -> Vec<format::PixelRun> {
        let pixels = &self.pixels;
        let mut runs = Vec::new();
        let mut start = 0;
        for index in self.boundaries() {
            let first = &pixels[start];
            runs.push(format::PixelRun {
                end: index as u32,
                fixture: first.fixture_index as u32,
                first_cell: first.fixture_pixel_index,
                first_index: first.pixel_index as u32,
                count: first.pixel_count as u32,
            });
            start = index;
        }
        runs
    }
}
