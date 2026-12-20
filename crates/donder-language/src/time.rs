//! Playback speed maps elapsed wall time to show time and chooses the show
//! times that are rendered. All hosts share this integer math so desktop,
//! preview and devices agree on position and frame boundaries. Times are
//! 32-bit microseconds, as the show clock is.

pub const MICROS_PER_SECOND: u32 = 1_000_000;

/// A point on the show clock. One tick is one microsecond; the clock is
/// 32-bit, matching the ESP32's native word size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SampleTime(u32);

/// A span of the show clock, in microsecond ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SampleDuration(u32);

impl SampleTime {
    pub const fn from_ticks(ticks: u32) -> Self {
        Self(ticks)
    }

    pub const fn as_ticks(self) -> u32 {
        self.0
    }

    pub const fn checked_add_duration(self, duration: SampleDuration) -> Option<Self> {
        match self.0.checked_add(duration.0) {
            Some(ticks) => Some(Self(ticks)),
            None => None,
        }
    }
}

impl SampleDuration {
    pub const fn from_ticks(ticks: u32) -> Self {
        Self(ticks)
    }

    pub const fn as_ticks(self) -> u32 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleTimeError {
    InvalidFrameRate,
    NotFinite,
    Negative,
    OutOfRange,
}

impl core::fmt::Display for SampleTimeError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidFrameRate => "the frame rate is zero",
            Self::NotFinite => "the time is not a finite number",
            Self::Negative => "the time is negative",
            Self::OutOfRange => "the time is past the 71-minute limit of the show clock",
        })
    }
}

/// `a * b` as its high and low 32-bit halves.
#[inline]
const fn wide_mul(a: u32, b: u32) -> (u32, u32) {
    let (a1, a0) = (a >> 16, a & 0xffff);
    let (b1, b0) = (b >> 16, b & 0xffff);
    let low = a0 * b0;
    let (cross1, cross2) = (a0 * b1, a1 * b0);
    let middle = (low >> 16) + (cross1 & 0xffff) + (cross2 & 0xffff);
    let high = a1 * b1 + (cross1 >> 16) + (cross2 >> 16) + (middle >> 16);
    (high, (low & 0xffff) | (middle << 16))
}

/// `value * numerator / denominator` and its remainder, exactly, in 32-bit
/// arithmetic; `None` when the quotient does not fit or `denominator` is 0.
pub const fn mul_div(value: u32, numerator: u32, denominator: u32) -> Option<(u32, u32)> {
    let (mut high, mut low) = wide_mul(value, numerator);
    if denominator == 0 || high >= denominator {
        return None;
    }
    // Long division of high:low, one bit at a time; the remainder stays
    // below the denominator.
    let mut quotient = 0u32;
    let mut bit = 0;
    while bit < 32 {
        let carry = high >> 31;
        high = (high << 1) | (low >> 31);
        low <<= 1;
        quotient <<= 1;
        if carry != 0 || high >= denominator {
            high = high.wrapping_sub(denominator);
            quotient |= 1;
        }
        bit += 1;
    }
    Some((quotient, high))
}

pub fn sample_time_from_frame(frame: u32, frame_rate: u32) -> Result<SampleTime, SampleTimeError> {
    if frame_rate == 0 {
        return Err(SampleTimeError::InvalidFrameRate);
    }
    let (ticks, _) =
        mul_div(frame, MICROS_PER_SECOND, frame_rate).ok_or(SampleTimeError::OutOfRange)?;
    Ok(SampleTime::from_ticks(ticks))
}

/// Every tick count becomes seconds by one multiply: the ESP32's FPU
/// multiplies in hardware but divides in software.
pub const SECONDS_PER_TICK: f32 = 1.0 / MICROS_PER_SECOND as f32;

pub fn sample_time_seconds_f32(time: SampleTime) -> f32 {
    time.as_ticks() as f32 * SECONDS_PER_TICK
}

pub fn sample_duration_seconds_f32(duration: SampleDuration) -> f32 {
    duration.as_ticks() as f32 * SECONDS_PER_TICK
}

use core::num::NonZeroU32;

const NORMAL_SHOW_MICROS_PER_SECOND: NonZeroU32 = match NonZeroU32::new(MICROS_PER_SECOND) {
    Some(value) => value,
    None => unreachable!(),
};

/// How the rendered frame grid responds to a playback speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameTiming {
    /// Frames stay on the authored grid, so output frames per wall second scale with speed.
    Scaled,
    /// Output frames per wall second stay at the frame rate, sampling between authored frames.
    Constant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaybackRate {
    show_micros_per_second: NonZeroU32,
    frame_timing: FrameTiming,
}

impl PlaybackRate {
    pub const NORMAL: Self = Self {
        show_micros_per_second: NORMAL_SHOW_MICROS_PER_SECOND,
        frame_timing: FrameTiming::Scaled,
    };

    pub const fn new(show_micros_per_second: NonZeroU32, frame_timing: FrameTiming) -> Self {
        Self {
            show_micros_per_second,
            frame_timing,
        }
    }

    /// Show microseconds that elapse per wall second; 1_000_000 is normal speed.
    pub const fn show_micros_per_second(self) -> NonZeroU32 {
        self.show_micros_per_second
    }

    pub const fn frame_timing(self) -> FrameTiming {
        self.frame_timing
    }

    pub fn speed(self) -> f32 {
        self.show_micros_per_second.get() as f32 / MICROS_PER_SECOND as f32
    }

    /// Show microseconds covered by `wall` elapsed microseconds.
    pub fn show_elapsed(self, wall: u32) -> u32 {
        scale(wall, self.show_micros_per_second.get(), MICROS_PER_SECOND)
    }

    /// Wall microseconds needed to cover `show` microseconds, rounded up.
    pub fn wall_elapsed(self, show: u32) -> u32 {
        scale_ceil(show, MICROS_PER_SECOND, self.show_micros_per_second.get())
    }

    /// Index of the rendered frame containing show time `position`.
    pub fn frame_at(self, position: u32, frame_rate: u32) -> u32 {
        scale(position, frame_rate, self.frame_grid_divisor())
    }

    /// Show time at which rendered frame `frame` begins, rounded up.
    pub fn frame_start(self, frame: u32, frame_rate: u32) -> u32 {
        scale_ceil(frame, self.frame_grid_divisor(), frame_rate.max(1))
    }

    fn frame_grid_divisor(self) -> u32 {
        match self.frame_timing {
            FrameTiming::Scaled => MICROS_PER_SECOND,
            FrameTiming::Constant => self.show_micros_per_second.get(),
        }
    }
}

/// `value * numerator / denominator`, saturating.
fn scale(value: u32, numerator: u32, denominator: u32) -> u32 {
    mul_div(value, numerator, denominator).map_or(u32::MAX, |(quotient, _)| quotient)
}

/// `value * numerator / denominator` rounded up, saturating.
fn scale_ceil(value: u32, numerator: u32, denominator: u32) -> u32 {
    mul_div(value, numerator, denominator).map_or(u32::MAX, |(quotient, rest)| {
        quotient.saturating_add(u32::from(rest != 0))
    })
}
