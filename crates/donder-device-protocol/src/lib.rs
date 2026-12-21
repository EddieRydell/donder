//! Controller discovery, transfer, scheduling and live input shared with firmware.
#![no_std]

extern crate alloc;
use alloc::string::String;
use serde::{Deserialize, Serialize};

pub mod clock;
pub mod console;
pub mod delta;

pub const HTTP_PORT: u16 = 80;
pub const SHOW_PATH: &str = "/show";
pub const DELTA_PATH: &str = "/show/delta";
pub const CONTROL_PATH: &str = "/control";
pub const FRAME_PATH: &str = "/frame";
pub const TRANSPORT_PATH: &str = "/transport";
pub const STOP_PATH: &str = "/transport/stop";
pub const SCHEDULE_LEAD_MICROS: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub id: u32,
    pub bytes: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transport {
    pub show: Option<Image>,
    pub mode: Mode,
    pub position: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Control {
    SyncClock(SyncClock),
    Schedule(Schedule),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SyncClock {
    pub boot: u32,
    pub master: u32,
}

/// All times are microseconds. `at` is an absolute device deadline and
/// `speed` counts show microseconds per real second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub boot: u32,
    pub master: u32,
    pub serial: u32,
    pub show: Image,
    pub at: u64,
    pub position: u32,
    pub speed: u32,
    pub mode: Mode,
    pub constant: bool,
    pub end: u32,
}

pub const SERVICE: &str = "_donder._tcp.local.";
pub const NAME_PATH: &str = "/name";
pub const NETWORK_PATH: &str = "/network";
pub const ACCESS_POINT_PASSWORD: &str = "12345678";

pub fn valid_id(id: &str) -> bool {
    id.len() == 12
        && id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && !name.contains('\0')
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    AccessPoint,
    Station,
}
impl Network {
    pub const fn advertisement(self) -> &'static str {
        match self {
            Self::AccessPoint => "accessPoint",
            Self::Station => "station",
        }
    }
    pub fn parse(record: &str) -> Option<Self> {
        [Self::AccessPoint, Self::Station]
            .into_iter()
            .find(|mode| mode.advertisement() == record)
    }
}

/// An empty HTTP request body asks for access point mode. A nonempty body
/// carries one JSON station request. Never log the passphrase.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkRequest {
    pub ssid: String,
    pub password: String,
}
impl NetworkRequest {
    pub fn valid(&self) -> bool {
        (1..=32).contains(&self.ssid.len())
            && !self.ssid.contains('\0')
            && (8..=63).contains(&self.password.len())
            && !self.password.contains('\0')
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn configuration_limits_count_bytes() {
        assert!(valid_name(&"ø".repeat(16)));
        assert!(!valid_name(&"ø".repeat(17)));
        assert!(valid_id("abcde0123456"));
        assert!(!valid_id("abcde012345F"));
        let mut request = NetworkRequest {
            ssid: "test".into(),
            password: "s".repeat(63),
        };
        assert!(request.valid());
        request.password.push('s');
        assert!(!request.valid());
        for mode in [Network::Station, Network::AccessPoint] {
            assert_eq!(Network::parse(mode.advertisement()), Some(mode));
        }
    }
}
