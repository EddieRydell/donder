use core::num::NonZeroU32;

const SECOND: u32 = 1_000_000;

/// Exact show time or elapsed duration in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tick(pub u32);

impl Tick {
    pub fn seconds(self) -> f32 {
        self.0 as f32 / SECOND as f32
    }

    /// Signed local time. Subtract integer ticks before rounding to seconds.
    pub fn seconds_since(self, origin: Self) -> f32 {
        let delta = Self(self.0.abs_diff(origin.0)).seconds();
        if self < origin { -delta } else { delta }
    }

    pub fn checked_add(self, duration: Self) -> Option<Self> {
        self.0.checked_add(duration.0).map(Self)
    }

    pub fn frame(self, rate: NonZeroU32) -> Option<u32> {
        scale(self.0, rate.get(), SECOND)
    }

    /// Low frame bits for periodic observations, including at high rates.
    pub fn wrapping_frame(self, rate: NonZeroU32) -> u32 {
        let whole = (self.0 / SECOND).wrapping_mul(rate.get());
        let fraction =
            scale(self.0 % SECOND, rate.get(), SECOND).expect("fraction of one second fits");
        whole.wrapping_add(fraction)
    }
    pub fn from_frame(index: u32, rate: NonZeroU32) -> Option<Self> {
        scale(index, SECOND, rate.get()).map(Self)
    }
}

// Compute round(a*b/d), ties up. Each prefix of b has a quotient and
// a residue. Adding residues via the distance to d avoids wide carries.
fn scale(a: u32, b: u32, d: u32) -> Option<u32> {
    let whole = (a / d).checked_mul(b)?;
    let part = a % d;
    let (q, r) = if let Some(product) = part.checked_mul(b) {
        (product / d, product % d)
    } else {
        let mut q = 0;
        let mut r = 0;
        for bit in (0..u32::BITS).rev() {
            q *= 2;
            for add in [r, if b & (1 << bit) == 0 { 0 } else { part }] {
                if r >= d - add {
                    r -= d - add;
                    q += 1;
                } else {
                    r += add;
                }
            }
        }
        (q, r)
    };
    whole.checked_add(q)?.checked_add(u32::from(r >= d - r))
}

#[cfg(test)]
mod tests {
    use super::{NonZeroU32, Tick, scale};

    #[test]
    fn signed_seconds_from_exact_offsets() {
        let origin = Tick(61_608_932);
        let mark = Tick(61_988_693);
        assert_eq!(mark.seconds_since(origin), 0.379761);
        assert_eq!(origin.seconds_since(mark), -0.379761);
        assert_eq!(origin.seconds_since(origin), 0.);
        assert_eq!(
            Tick(0).seconds_since(Tick(u32::MAX)),
            -Tick(u32::MAX).seconds()
        );
    }

    #[test]
    fn exact_clock() {
        let rate = NonZeroU32::new(100).unwrap();
        assert_eq!(Tick(4999).frame(rate), Some(0));
        assert_eq!(Tick(5000).frame(rate), Some(1));
        assert_eq!(
            Tick::from_frame(1, NonZeroU32::new(128).unwrap()),
            Some(Tick(7813))
        );
        assert_eq!(Tick(u32::MAX).checked_add(Tick(1)), None);
        assert_eq!(Tick::from_frame(429497, rate), None);
        assert_eq!(
            Tick(u32::MAX).frame(NonZeroU32::new(1000).unwrap()),
            Some(4294967)
        );
        assert_eq!(scale(u32::MAX - 1, u32::MAX, u32::MAX), Some(u32::MAX - 1));
        assert_eq!(scale(u32::MAX, u32::MAX, 2), None);
    }
}
