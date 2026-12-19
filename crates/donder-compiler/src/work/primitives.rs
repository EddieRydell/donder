//! Subcounts of logical work, shared by static rates and trace accounting.
//! Count a library operation as one primitive, independent of its backend.
use super::Work;
use donder_language::{FloatBinary as B, FloatUnary as U, IntBinary as I};
impl Work {
    pub(super) fn unary(&mut self, op: U, n: u64) {
        match op {
            U::Sin => self.sine += n,
            U::Cos => self.cosine += n,
            U::Exp => self.exponentials += n,
            U::Log => self.logarithms += n,
            U::Sqrt => self.roots += n,
            U::Rand => self.random += n,
            U::Smoothstep => {
                self.comparisons += 2 * n;
                self.additions += n;
                self.multiplications += 3 * n;
            }
            U::Fract => self.additions += n,
            _ => {}
        }
    }
    pub(super) fn binary(&mut self, op: B, n: u64) {
        match op {
            B::Add | B::Subtract => self.additions += n,
            B::Multiply => self.multiplications += n,
            B::Divide | B::Remainder => self.divisions += n,
            B::Min | B::Max => self.comparisons += n,
            _ => {}
        }
    }
    pub(super) fn integer(&mut self, op: I, n: u64) {
        match op {
            I::Add | I::Subtract => self.additions += n,
            I::Multiply => self.multiplications += n,
            I::FloorDivide | I::Remainder => self.divisions += n,
            I::Min | I::Max => self.comparisons += n,
        }
    }
    pub(super) fn pair(&mut self, distance: bool, n: u64) {
        self.additions += if distance { 3 * n } else { n };
        self.multiplications += 2 * n;
        if distance {
            self.distances += n;
        }
    }
    pub(super) fn mix(&mut self, n: u64) {
        self.additions += 2 * n;
        self.multiplications += n;
    }
    pub fn disk_visits(&mut self, tiles: u64, candidates: u64, hits: u64, ranges: u64) {
        self.tile_tests += tiles;
        self.pair(true, candidates);
        self.accepted += hits;
        self.ranges += ranges;
        self.comparisons += candidates + tiles;
    }
}
