//! Four timestamps per exchange. The two clock domains never need a common epoch.
pub const REFRESH: u64 = 5_000_000;
pub const EXPIRY: u64 = 15_000_000;
pub const EXCHANGES: usize = 8;

pub fn request(nonce: u64) -> [u8; 12] {
    let mut out = [0; 12];
    out[..4].copy_from_slice(b"DCLK");
    out[4..].copy_from_slice(&nonce.to_le_bytes());
    out
}
pub fn reply(packet: &[u8], boot: u32, received: u64, sent: u64) -> Option<[u8; 32]> {
    if packet.len() != 12 || &packet[..4] != b"DCLK" || sent < received {
        return None;
    }
    let mut out = [0; 32];
    out[..12].copy_from_slice(packet);
    out[12..16].copy_from_slice(&boot.to_le_bytes());
    out[16..24].copy_from_slice(&received.to_le_bytes());
    out[24..].copy_from_slice(&sent.to_le_bytes());
    Some(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub boot: u32,
    pub round_trip: u64,
    host: u64,
    device: u64,
}
impl Sample {
    pub fn read(reply: &[u8], nonce: u64, sent: u64, received: u64) -> Option<Self> {
        if reply.len() != 32 || reply[..12] != request(nonce) {
            return None;
        }
        let boot = u32::from_le_bytes(reply[12..16].try_into().ok()?);
        let arrival = u64::from_le_bytes(reply[16..24].try_into().ok()?);
        let departure = u64::from_le_bytes(reply[24..].try_into().ok()?);
        let processing = departure.checked_sub(arrival)?;
        let round_trip = received.checked_sub(sent)?.checked_sub(processing)?;
        Some(Self {
            boot,
            round_trip,
            host: sent.midpoint(received),
            device: arrival.midpoint(departure),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Estimate {
    anchor: Sample,
    latest: Sample,
    rate: f64,
}
impl Estimate {
    pub fn new(best: Sample) -> Self {
        Self {
            anchor: best,
            latest: best,
            rate: 1.,
        }
    }
    pub fn update(&mut self, best: Sample) {
        if best.boot != self.boot() {
            *self = Self::new(best);
            return;
        }
        if best.host <= self.latest.host || best.device < self.latest.device {
            return;
        }
        let elapsed = best.host - self.anchor.host;
        if elapsed >= 30_000_000 {
            self.rate = (best.device - self.anchor.device) as f64 / elapsed as f64;
            self.anchor = best;
        }
        self.latest = best;
    }
    pub fn boot(&self) -> u32 {
        self.latest.boot
    }
    pub fn uncertainty(&self) -> u32 {
        self.latest.round_trip.div_ceil(2).min(u64::from(u32::MAX)) as u32
    }
    pub fn fresh(&self, host: u64) -> bool {
        host.saturating_sub(self.latest.host) <= EXPIRY
    }
    pub fn due(&self, host: u64) -> bool {
        host.saturating_sub(self.latest.host) >= REFRESH
    }
    pub fn device_time(&self, host: u64) -> u64 {
        let delta = (host.abs_diff(self.latest.host) as f64 * self.rate + 0.5) as u64;
        if host >= self.latest.host {
            self.latest.device.saturating_add(delta)
        } else {
            self.latest.device.saturating_sub(delta)
        }
    }
}

#[test]
fn estimate_excludes_processing_tracks_drift_and_forgets_on_reboot() {
    let sample = |boot, h, d| {
        let req = request(7);
        let rep = reply(&req, boot, d, d + 200).unwrap();
        assert_eq!(Sample::read(&rep, 8, h, h + 300), None);
        assert_eq!(Sample::read(&rep, 7, h, h + 100), None);
        Sample::read(&rep, 7, h, h + 300).unwrap()
    };
    let first = sample(1, 100, 1_000_000);
    let mut e = Estimate::new(first);
    assert_eq!(e.uncertainty(), 50);
    assert_eq!(e.device_time(250), 1_000_100);
    assert!(e.due(5_000_250));
    assert!(!e.fresh(15_000_251));
    e.update(sample(1, 30_000_100, 31_003_000));
    assert_eq!(e.device_time(40_000_250), 41_004_100);
    e.update(sample(2, 50_000_100, 5));
    assert_eq!(e.device_time(60_000_250), 10_000_105);
}
