/// Literal equality compares representations, including the zero sign.
/// Language comparisons operate on the decoded number instead.
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Number(u32);

impl Number {
    pub const MISSING: Self = Self(f32::NAN.to_bits());
    pub const ZERO: Self = Self(0);

    pub const fn new(value: f32) -> Self {
        if value.is_finite() {
            Self(value.to_bits())
        } else {
            Self::MISSING
        }
    }

    pub const fn get(self) -> Option<f32> {
        if self.0 == Self::MISSING.0 {
            None
        } else {
            Some(self.raw())
        }
    }

    pub(crate) const fn raw(self) -> f32 {
        f32::from_bits(self.0)
    }

    pub(crate) fn map(self, f: impl FnOnce(f32) -> f32) -> Self {
        self.get().map_or(Self::MISSING, |v| Self::new(f(v)))
    }

    pub(crate) fn zip(self, other: Self, f: impl FnOnce(f32, f32) -> f32) -> Self {
        match (self.get(), other.get()) {
            (Some(a), Some(b)) => Self::new(f(a, b)),
            _ => Self::MISSING,
        }
    }

    pub(crate) fn random(self) -> Self {
        self.map(|x| {
            let mut word = x.to_bits();
            word = (word ^ (word >> 16)).wrapping_mul(0x85eb_ca6b);
            word = (word ^ (word >> 13)).wrapping_mul(0xc2b2_ae35);
            word ^= word >> 16;
            (word >> 8) as f32 / 16_777_216.0
        })
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Color(pub [Number; 3]);

impl Color {
    pub const BLACK: Self = Self([Number::ZERO; 3]);

    pub(crate) fn zip(self, rhs: Self, f: impl Fn(Number, Number) -> Number) -> Self {
        Self(core::array::from_fn(|i| f(self.0[i], rhs.0[i])))
    }

    pub fn maximum(self, rhs: Self) -> Self {
        self.zip(rhs, |a, b| a.zip(b, f32::max))
    }

    /// Combine independent lights over black. Each present channel competes
    /// separately. Zero is canonical even if a source supplied negative zero.
    pub fn lighten(self, rhs: Self) -> Self {
        self.zip(rhs, |a, b| {
            let peak = a.get().unwrap_or(0.).max(b.get().unwrap_or(0.));
            if peak > 0. {
                Number::new(peak)
            } else {
                Number::ZERO
            }
        })
    }

    /// Cube-rooted LMS coordinates for interpolation in Oklab. Its last
    /// linear basis change commutes with linear interpolation and cancels
    /// with the inverse. Matrices from https://bottosson.github.io/posts/oklab/
    pub fn to_lms(self) -> [f32; 3] {
        let [r, g, b] = self.0.map(Number::raw);
        [
            0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b,
            0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b,
            0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b,
        ]
        .map(libm::cbrtf)
    }

    /// Linear-light RGB from cube-rooted LMS coordinates.
    pub fn from_lms(coordinates: [f32; 3]) -> Self {
        let [l, m, s] = coordinates.map(|v| v * v * v);
        Self(
            [
                4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
                -1.268_438 * l + 2.609_757_4 * m - 0.341_319_38 * s,
                -0.004_196_086_4 * l - 0.703_418_6 * m + 1.707_614_7 * s,
            ]
            .map(Number::new),
        )
    }

    pub fn hsv(h: Number, s: Number, v: Number) -> Self {
        let absent = Self([Number::MISSING; 3]);
        let (Some(s), Some(v)) = (s.get(), v.get()) else {
            return absent;
        };
        let chroma = s * v;
        if chroma == 0.0 {
            return Self([Number::new(v); 3]);
        }
        let Some(h) = h.get() else { return absent };
        let sector = (h - libm::floorf(h)) * 6.0;
        let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
        let low = v - chroma;
        let mid = low + x;
        Self(
            match sector as u32 {
                0 | 6 => [v, mid, low],
                1 => [mid, v, low],
                2 => [low, v, mid],
                3 => [low, mid, v],
                4 => [mid, low, v],
                _ => [v, low, mid],
            }
            .map(Number::new),
        )
    }

    pub fn components(self) -> [Number; 3] {
        let [Some(r), Some(g), Some(b)] = self.0.map(Number::get) else {
            return [Number::MISSING; 3];
        };
        let high = r.max(g).max(b);
        let span = high - r.min(g).min(b);
        let sector = if span == 0.0 {
            0.0
        } else if high == r {
            (g - b) / span
        } else if high == g {
            2.0 + (b - r) / span
        } else {
            4.0 + (r - g) / span
        };
        let h = sector / 6.0;
        [
            h - libm::floorf(h),
            if high == 0.0 { 0.0 } else { span / high },
            high,
        ]
        .map(Number::new)
    }
}
