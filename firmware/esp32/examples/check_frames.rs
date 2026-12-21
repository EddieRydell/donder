//! Run the firmware receiver on a host to verify a real exported image
//! and its checksums. Native allocation sizes describe this host only.
use donder_esp32::{Playback, REGION_WORDS};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    path::Path,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: all pointers and layouts are passed unchanged to the host allocator.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            PEAK.fetch_max(
                LIVE.fetch_add(layout.size(), Relaxed) + layout.size(),
                Relaxed,
            );
        }
        pointer
    }
    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(pointer, layout) }
    }
}
#[global_allocator]
static ALLOCATOR: Meter = Meter;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arg = std::env::args_os()
        .nth(1)
        .ok_or("Expected an exported .dondershow file")?;
    let path = Path::new(&arg);
    let image = fs_err::read(path)?;
    let checks = fs_err::read_to_string(path.with_extension("checksums"))?;
    let mut region = [0; REGION_WORDS];
    let mut receiver = Playback::new(&mut region, 1);
    let mut upload = receiver
        .begin_upload(image.len())
        .map_err(|e| e.to_string())?;
    upload.buffer().copy_from_slice(&image);
    let before = LIVE.load(Relaxed);
    PEAK.store(before, Relaxed);
    upload.finish().map_err(|e| e.to_string())?;
    let peak = PEAK.load(Relaxed) - before;
    assert_eq!(
        LIVE.load(Relaxed),
        before,
        "resident heap usage after admission"
    );
    let mut count = 0;
    for line in checks.lines() {
        let (tick, checksum) = line.split_once(' ').ok_or("Expected tick and checksum")?;
        let actual = receiver
            .frame_crc(tick.parse()?)
            .map_err(|e| e.to_string())?;
        assert_eq!(actual, checksum.parse::<u32>()?, "frame at {tick} us");
        count += 1;
    }
    assert!(count > 0, "empty checksum file");
    println!("{count} frames agree, transient host admission peak {peak} bytes");
    Ok(())
}
