//! Persistent controller settings for the dedicated LittleFS partition.
#![no_std]

extern crate alloc;
use alloc::{string::String, vec};
use donder_device_protocol::{NetworkRequest, valid_name};
pub use littlefs2::{
    consts::{U1, U128},
    driver::Storage,
    io::Error,
};
use littlefs2::{fs::Filesystem, io::Result, path};
use serde::{Deserialize, Serialize};

const RECORD: &littlefs2::path::Path = path!("device.json");
// Every byte of the three bounded strings may expand to a JSON escape.
const MAX_RECORD: usize = 6 * (32 + 32 + 63) + 64;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub name: String,
    pub station: Option<NetworkRequest>,
}

impl Settings {
    fn valid(&self) -> bool {
        valid_name(&self.name) && self.station.as_ref().is_none_or(NetworkRequest::valid)
    }

    /// Format a blank or unusable filesystem at boot. I/O errors propagate
    /// without erasing a potentially healthy configuration.
    pub fn load<S: Storage>(storage: &mut S, default_name: &str) -> Result<Self> {
        let mut allocation = Filesystem::<S>::allocate();
        let fs = Filesystem::mount_or_else(&mut allocation, storage, |error, storage, _| {
            if matches!(error, Error::CORRUPTION | Error::INVALID) {
                Filesystem::format(storage)
            } else {
                Err(error)
            }
        })?;
        let result = fs.open_file_and_then(RECORD, |file| {
            let len = file.len()?;
            if len > MAX_RECORD {
                return Ok(None);
            }
            let mut bytes = vec![0; len];
            if file.read(&mut bytes)? != len {
                return Err(Error::IO);
            }
            Ok(
                serde_json_core::from_slice_escaped::<Self>(&bytes, &mut [0; 64])
                    .ok()
                    .map(|(settings, _)| settings)
                    .filter(Self::valid),
            )
        });
        match result {
            Ok(Some(settings)) => Ok(settings),
            Ok(None) | Err(Error::NO_SUCH_ENTRY | Error::CORRUPTION) => {
                let settings = Self {
                    name: default_name.into(),
                    station: None,
                };
                settings.replace(&fs)?;
                Ok(settings)
            }
            Err(error) => Err(error),
        }
    }

    pub fn save<S: Storage>(&self, storage: &mut S) -> Result<()> {
        Filesystem::mount_and_then(storage, |fs| self.replace(fs))
    }

    fn replace<S: Storage>(&self, fs: &Filesystem<'_, S>) -> Result<()> {
        if !self.valid() {
            return Err(Error::INVALID);
        }
        let mut bytes = vec![0; MAX_RECORD];
        let len = serde_json_core::to_slice(self, &mut bytes).map_err(|_| Error::INVALID)?;
        // Close the complete file before committing its name atomically.
        let pending = path!("pending");
        fs.write(pending, &bytes[..len])?;
        fs.rename(pending, RECORD)
    }
}

#[cfg(test)]
mod tests;
