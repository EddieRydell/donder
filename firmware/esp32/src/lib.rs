//! Classic ESP32 show ownership, transport and physical output.
#![no_std]

extern crate alloc;

#[cfg(target_arch = "xtensa")]
pub mod flash_pause;
#[cfg(target_arch = "xtensa")]
pub mod network;
pub mod ws281x;

mod playback;
mod transport;
pub use playback::{Playback, REGION_WORDS, Rejection, Upload};

#[cfg(target_arch = "xtensa")]
pub type Shared = embassy_sync::mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    Playback<'static>,
>;

#[cfg(test)]
mod tests;
