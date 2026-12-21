//! Four WS281x data lines in the low bits of the I2S1 parallel byte.
//! The runtime has already arranged the physical channel order.
use donder_machine::{CLASSIC_PIXELS_PER_PORT, CLASSIC_PORTS, CLASSIC_RESET_MICROS};

pub const SAMPLE_HZ: u32 = 2_400_000;
const CHANNELS: usize = 3 * CLASSIC_PIXELS_PER_PORT as usize;
const LANES: usize = CLASSIC_PORTS as usize;
const HIGH: u8 = (1 << LANES) - 1;
const RESET: usize = (CLASSIC_RESET_MICROS * (SAMPLE_HZ / 1000)).div_ceil(1000) as usize;
const SAMPLES_PER_BYTE: usize = 8 * 3;
pub const BUFFER_BYTES: usize = CHANNELS * SAMPLES_PER_BYTE + RESET;
const _: () = assert!(BUFFER_BYTES.is_multiple_of(4));

/// Retain the previous extent so a new, narrower show clears old pixels
/// once. Unloaded controllers repeatedly black out every possible pixel.
#[derive(Default)]
pub struct Encoder {
    previous: usize,
}

impl Encoder {
    pub fn black(&mut self, buffer: &mut [u8]) -> usize {
        self.previous = CHANNELS;
        self.encode(buffer, core::iter::empty::<core::iter::Empty<u8>>())
    }

    pub fn encode(
        &mut self,
        buffer: &mut [u8],
        mut ports: impl Iterator<Item = impl ExactSizeIterator<Item = u8>>,
    ) -> usize {
        let mut lanes: [_; LANES] = core::array::from_fn(|_| ports.next());
        let current = lanes
            .iter()
            .flatten()
            .map(ExactSizeIterator::len)
            .max()
            .unwrap_or(0);
        let bytes = current.max(self.previous);
        self.previous = current;
        let end = bytes * SAMPLES_PER_BYTE;
        for chunk in buffer[..end].as_chunks_mut::<SAMPLES_PER_BYTE>().0 {
            let values = lanes
                .each_mut()
                .map(|lane| lane.as_mut().and_then(Iterator::next).unwrap_or(0));
            for bit in 0..8 {
                let sample = bit * 3;
                let mut mask = 0;
                for (lane, value) in values.iter().enumerate() {
                    mask |= ((value >> (7 - bit)) & 1) << lane;
                }
                // I2S1 transmits each four bytes as C,D,A,B. Swap
                // halfwords in DMA memory so each wire sees 100 or 110.
                chunk[sample ^ 2] = HIGH;
                chunk[(sample + 1) ^ 2] = mask;
                chunk[(sample + 2) ^ 2] = 0;
            }
        }
        buffer[end..end + RESET].fill(0);
        end + RESET
    }
}

/// Absolute microsecond latches on the board clock. A transfer with no
/// available show uses generation None. A newly scheduled transition must
/// wake the renderer even when the old speed is below one frame per second.
#[derive(Default)]
pub struct Pacer {
    deadline: u64,
    period: (u64, u64),
    carry: u64,
    generation: Option<u32>,
}

impl Pacer {
    pub fn wake(&self, now: u64, generation: Option<u32>, pending: Option<u64>) -> u64 {
        if generation != self.generation {
            return now;
        }
        self.deadline
            .min(pending.unwrap_or(u64::MAX))
            .min(now + 2_000)
    }

    /// Carry fractional microseconds so 60 fps takes exactly one second
    /// per 60 frames. Late work samples elapsed time, skipping missed frames.
    pub fn latched(&mut self, now: u64, generation: Option<u32>, period: (u64, u64)) {
        if self.generation != generation || self.period != period || self.deadline > now {
            self.deadline = now;
            self.generation = generation;
            self.period = period;
            self.carry = 0;
        }
        let interval = period.0 + self.carry;
        let delta = interval / period.1;
        self.carry = interval % period.1;
        self.deadline += delta;
        if self.deadline <= now {
            self.deadline = now + delta;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BUFFER_BYTES, Encoder};
    #[test]
    fn latch_clock_respects_fractional_periods_stalls_and_immediate_commands() {
        let mut clock = super::Pacer::default();
        for i in 0..60 {
            clock.latched(i * 1_000_000 / 60, Some(1), (1_000_000, 60));
        }
        assert_eq!(clock.wake(999_999, Some(1), None), 1_000_000);
        clock.latched(2_000_000, Some(1), (1_000_000, 60));
        assert!(clock.wake(2_000_000, Some(1), None) > 2_000_000);
        clock.latched(3_000_000, Some(1), (5_000_000, 1));
        assert_eq!(clock.wake(3_000_000, Some(1), None), 3_002_000);
        assert_eq!(clock.wake(3_000_000, Some(1), Some(3_001_200)), 3_001_200);
        assert_eq!(clock.wake(3_000_000, Some(2), None), 3_000_000);
        assert_eq!(clock.wake(3_000_000, None, None), 3_000_000);
        clock.latched(3_000_500, None, (1_000_000, 30));
        assert_eq!(clock.wake(3_000_501, Some(2), None), 3_000_501);
    }
    fn check(output: &[u8], lanes: [&[u8]; 4], channels: usize) {
        assert_eq!(output.len(), channels * 24 + 720);
        for (n, word) in output[..channels * 24]
            .as_chunks::<24>()
            .0
            .iter()
            .enumerate()
        {
            let mut wire = [0; 24];
            for (input, out) in word
                .as_chunks::<4>()
                .0
                .iter()
                .zip(wire.as_chunks_mut::<4>().0)
            {
                out.copy_from_slice(&[input[2], input[3], input[0], input[1]]);
            }
            for (bit, triplet) in wire.as_chunks::<3>().0.iter().enumerate() {
                for (lane, bytes) in lanes.iter().enumerate() {
                    let high = bytes.get(n).copied().unwrap_or(0) & (0x80 >> bit) != 0;
                    let level = |s: u8| (s >> lane) & 1;
                    assert_eq!(
                        [level(triplet[0]), level(triplet[1]), level(triplet[2])],
                        [1, u8::from(high), 0]
                    );
                }
            }
        }
        assert!(output[channels * 24..].iter().all(|&b| b == 0));
    }
    #[test]
    fn pins_order_msb_first_reset_and_stale_tails() {
        let mut encoder = Encoder::default();
        let mut buffer = [0xff; BUFFER_BYTES];
        let channels: [&[u8]; 4] = [
            &[0, 0x80, 0x01],
            &[0x10, 0x55, 0xaa, 0, 0xff, 3],
            &[0xcd, 0x17, 0x45],
            &[0xff, 0, 3],
        ];
        let length = encoder.encode(&mut buffer, channels.map(|p| p.iter().copied()).into_iter());
        check(&buffer[..length], channels, 6);
        for sent in [6, 3] {
            let length = encoder.encode(&mut buffer, core::iter::once([1, 2, 4].into_iter()));
            check(&buffer[..length], [&[1, 2, 4], &[], &[], &[]], sent);
        }
        let length = encoder.black(&mut buffer);
        assert_eq!(length, 15_120);
        check(&buffer[..length], [&[]; 4], 600);
    }
}
