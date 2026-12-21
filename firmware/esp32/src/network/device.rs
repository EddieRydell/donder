//! The only flash access path. Every operation occurs while the other core
//! is in its interrupt-free IRAM loop, including LittleFS mount and recovery.
use crate::flash_pause::with_paused;
use donder_device_protocol::NetworkRequest;
use donder_device_storage::{Error, Settings, Storage, U1, U128};
use embedded_storage::nor_flash::{NorFlash, ReadNorFlash};
use esp_hal::peripherals::FLASH;
use esp_storage::FlashStorage;

struct Partition(FlashStorage<'static>);

impl Partition {
    // The data partition in partitions.csv. Never give LittleFS an address
    // outside this partition, including when processing damaged metadata.
    fn address(offset: usize, len: usize) -> Result<u32, Error> {
        if offset
            .checked_add(len)
            .is_none_or(|end| end > Self::BLOCK_COUNT * Self::BLOCK_SIZE)
        {
            return Err(Error::IO);
        }
        Ok(0x3c0000 + offset as u32)
    }
}
impl Storage for Partition {
    const READ_SIZE: usize = <FlashStorage as ReadNorFlash>::READ_SIZE;
    const WRITE_SIZE: usize = <FlashStorage as NorFlash>::WRITE_SIZE;
    const BLOCK_SIZE: usize = <FlashStorage as NorFlash>::ERASE_SIZE;
    const BLOCK_COUNT: usize = 0x40000 / Self::BLOCK_SIZE;
    const BLOCK_CYCLES: isize = 500;
    type CACHE_SIZE = U128;
    type LOOKAHEAD_SIZE = U1;
    fn read(&mut self, off: usize, buf: &mut [u8]) -> Result<usize, Error> {
        ReadNorFlash::read(&mut self.0, Self::address(off, buf.len())?, buf)
            .map_err(|_| Error::IO)?;
        Ok(buf.len())
    }
    fn write(&mut self, off: usize, bytes: &[u8]) -> Result<usize, Error> {
        NorFlash::write(&mut self.0, Self::address(off, bytes.len())?, bytes)
            .map_err(|_| Error::IO)?;
        Ok(bytes.len())
    }
    fn erase(&mut self, off: usize, len: usize) -> Result<usize, Error> {
        let start = Self::address(off, len)?;
        NorFlash::erase(&mut self.0, start, start + len as u32).map_err(|_| Error::IO)?;
        Ok(len)
    }
}

pub(super) struct Device {
    partition: Partition,
    settings: Settings,
    pub(super) restart: bool,
}
impl Device {
    pub(super) fn boot(flash: FLASH<'static>, name: &str) -> Self {
        with_paused(|| {
            // SAFETY: Partition never escapes Device. Every load and save is
            // bracketed by with_paused, so CPU 1 cannot fetch from flash.
            let mut partition = Partition(unsafe { FlashStorage::new(flash).multicore_ignore() });
            let settings = Settings::load(&mut partition, name).unwrap_or_else(|_| {
                #[cfg(not(feature = "dig-quad"))]
                esp_println::println!("Configuration storage unavailable. Starting access point.");
                Settings {
                    name: name.into(),
                    station: None,
                }
            });
            Self {
                partition,
                settings,
                restart: false,
            }
        })
    }
    pub(super) fn settings(&self) -> &Settings {
        &self.settings
    }
    pub(super) fn rename(&mut self, name: &str) -> Result<(), Error> {
        let old = core::mem::replace(&mut self.settings.name, name.into());
        let result = with_paused(|| self.settings.save(&mut self.partition));
        if result.is_err() {
            self.settings.name = old;
        }
        result
    }
    pub(super) fn network(&mut self, station: Option<NetworkRequest>) -> Result<(), Error> {
        let old = core::mem::replace(&mut self.settings.station, station);
        let result = with_paused(|| self.settings.save(&mut self.partition));
        if result.is_ok() {
            self.restart = true;
        } else {
            self.settings.station = old;
        }
        result
    }
}
