use super::*;
use alloc::vec::Vec;

struct Flash {
    bytes: Vec<u8>,
    offline: bool,
    writes_left: usize,
}
impl Flash {
    fn new() -> Self {
        Self {
            bytes: vec![0xff; Self::BLOCK_SIZE * Self::BLOCK_COUNT],
            offline: false,
            writes_left: usize::MAX,
        }
    }
    fn program(&mut self) -> Result<()> {
        self.writes_left = self.writes_left.checked_sub(1).ok_or(Error::IO)?;
        Ok(())
    }
}
impl Storage for Flash {
    const READ_SIZE: usize = 4;
    const WRITE_SIZE: usize = 4;
    const BLOCK_SIZE: usize = 4096;
    const BLOCK_COUNT: usize = 64;
    type CACHE_SIZE = U128;
    type LOOKAHEAD_SIZE = U1;
    fn read(&mut self, off: usize, buf: &mut [u8]) -> Result<usize> {
        assert!(off.is_multiple_of(Self::READ_SIZE));
        assert!(buf.len().is_multiple_of(Self::READ_SIZE));
        if self.offline {
            return Err(Error::IO);
        }
        buf.copy_from_slice(&self.bytes[off..off + buf.len()]);
        Ok(buf.len())
    }
    fn write(&mut self, off: usize, data: &[u8]) -> Result<usize> {
        assert!(off.is_multiple_of(Self::WRITE_SIZE));
        assert!(data.len().is_multiple_of(Self::WRITE_SIZE));
        self.program()?;
        for (target, byte) in self.bytes[off..off + data.len()].iter_mut().zip(data) {
            *target &= *byte;
        }
        Ok(data.len())
    }
    fn erase(&mut self, off: usize, len: usize) -> Result<usize> {
        assert!(off.is_multiple_of(Self::BLOCK_SIZE));
        assert!(len.is_multiple_of(Self::BLOCK_SIZE));
        self.program()?;
        self.bytes[off..off + len].fill(0xff);
        Ok(len)
    }
}

#[test]
fn blank_boot_then_rename_join_and_forget_persist_across_mounts() {
    let mut flash = Flash::new();
    let mut config = Settings::load(&mut flash, "Donder-0001").unwrap();
    assert_eq!(config.name, "Donder-0001");
    assert!(config.station.is_none());
    config.name = "ø".repeat(16);
    config.station = Some(NetworkRequest {
        ssid: "a\"b\\c".into(),
        password: "x".repeat(63),
    });
    config.save(&mut flash).unwrap();
    let mut saved = Settings::load(&mut flash, "other").unwrap();
    assert_eq!(saved.name, config.name);
    let station = saved.station.take().unwrap();
    assert_eq!(station.ssid, "a\"b\\c");
    assert_eq!(station.password, "x".repeat(63));
    saved.save(&mut flash).unwrap();
    let final_state = Settings::load(&mut flash, "other").unwrap();
    assert_eq!(final_state.name, config.name);
    assert!(final_state.station.is_none());
}

#[test]
fn malformed_record_is_replaced_without_formatting_other_files() {
    let mut flash = Flash::new();
    let _ = Settings::load(&mut flash, "initial").unwrap();
    for data in [
        b"{".as_slice(),
        br#"{"name":"","station":null}"#,
        br#"{"name":"x","station":null}x"#,
        br#"{"name":"bad","station":{"ssid":"a","password":"short"}}"#,
        &[0; MAX_RECORD + 1],
    ] {
        Filesystem::mount_and_then(&mut flash, |fs| {
            fs.write(path!("keep"), b"keep")?;
            fs.write(RECORD, data)
        })
        .unwrap();
        assert_eq!(Settings::load(&mut flash, "reset").unwrap().name, "reset");
        assert_eq!(Settings::load(&mut flash, "ignored").unwrap().name, "reset");
        Filesystem::mount_and_then(&mut flash, |fs| {
            assert_eq!(fs.read::<4>(path!("keep"))?.as_slice(), b"keep");
            Ok(())
        })
        .unwrap();
    }
}

#[test]
fn partially_erased_filesystem_reboots_with_a_usable_configuration() {
    let mut flash = Flash::new();
    let _ = Settings::load(&mut flash, "original").unwrap();
    flash.bytes[..2 * Flash::BLOCK_SIZE].fill(0x41);
    let mut restored = Settings::load(&mut flash, "restored").unwrap();
    assert_eq!(restored.name, "restored");
    assert!(restored.station.is_none());
    restored.name = "renamed".into();
    restored.save(&mut flash).unwrap();
    assert_eq!(
        Settings::load(&mut flash, "unused").unwrap().name,
        "renamed"
    );
}

#[test]
fn unsuccessful_writes_and_transient_read_failures_keep_prior_settings() {
    let mut flash = Flash::new();
    let mut config = Settings::load(&mut flash, "known").unwrap();
    config.name.clear();
    assert_eq!(config.save(&mut flash), Err(Error::INVALID));
    config.name = "replacement".into();
    flash.writes_left = 1;
    assert!(config.save(&mut flash).is_err());
    flash.writes_left = usize::MAX;
    flash.offline = true;
    let before = flash.bytes.clone();
    assert!(Settings::load(&mut flash, "other").is_err());
    assert_eq!(flash.bytes, before);
    flash.offline = false;
    assert_eq!(Settings::load(&mut flash, "other").unwrap().name, "known");
    config.save(&mut flash).unwrap();
    assert_eq!(
        Settings::load(&mut flash, "other").unwrap().name,
        "replacement"
    );
}
