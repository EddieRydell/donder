//! Core 1 drives I2S1 without an executor. DMA owns one buffer while
//! the playback engine evaluates and fills the next.
use core::mem::MaybeUninit;
use donder_esp32::{
    Shared, flash_pause,
    ws281x::{BUFFER_BYTES, Encoder},
};
use embassy_time::Instant;
use esp_hal::{
    Blocking,
    dma::{DmaTxBuf, aligned::DmaAlignedMut},
    i2s::parallel::{I2sParallel, I2sParallelTransfer},
};

#[repr(align(4))]
struct Buffers([[u8; BUFFER_BYTES]; 2]);

// The classic chip reclaims 98,768 bytes from the bootloader. This is
// separate from the 65,536-byte show and does not use the network heap.
#[esp_hal::ram(reclaimed)]
static mut OUTPUT: MaybeUninit<Buffers> = MaybeUninit::uninit();

type Line = I2sParallel<'static, Blocking>;
fn send(line: Line, buf: DmaTxBuf) -> I2sParallelTransfer<'static, DmaTxBuf, Blocking> {
    match line.send(buf) {
        Ok(transfer) => transfer,
        Err((error, _, _)) => panic!("I2S1 DMA error: {:?}", error),
    }
}

pub(super) fn render(line: Line, playback: &'static Shared) -> ! {
    // SAFETY: this is the sole entry to the rendering core. Neither
    // buffer is referenced until initialized. DMA takes exclusive ownership
    // on send and returns it only after the transfer completes.
    let [a, b] = unsafe {
        let memory = (&raw mut OUTPUT).cast::<Buffers>();
        memory.write_bytes(0, 1);
        &mut (*memory).0
    };
    let (first, second) = esp_hal::dma_descriptors!(BUFFER_BYTES);
    let mut initial = DmaTxBuf::new(
        DmaAlignedMut::new(first).unwrap(),
        DmaAlignedMut::new(a).unwrap().unsize(),
    )
    .unwrap();
    let mut next = DmaTxBuf::new(
        DmaAlignedMut::new(second).unwrap(),
        DmaAlignedMut::new(b).unwrap().unsize(),
    )
    .unwrap();
    let mut encoder = Encoder::default();
    encoder.black(initial.as_mut_slice());
    let mut transfer = send(line, initial);
    let mut clock = donder_esp32::ws281x::Pacer::default();
    let mut wake = 0;
    loop {
        // Poll outside the playback lock, even at very low show rates.
        flash_pause::checkpoint();
        let now = Instant::now().as_micros();
        if now < wake {
            continue;
        }
        let buffer = next.as_mut_slice();
        // A full transfer releases the strips. Wait through a short in-place
        // delta or a control operation without displaying a dark frame.
        let length = if let Ok(mut show) = playback.try_lock() {
            wake = clock.wake(now, Some(show.generation()), show.deadline());
            if now < wake {
                continue;
            }
            let length = match show.frame(now) {
                Some(frame) => encoder.encode(buffer, frame.ports()),
                None => encoder.black(buffer),
            };
            clock.latched(now, Some(show.generation()), show.cadence());
            length
        } else if donder_esp32::network::uploading() {
            wake = clock.wake(now, None, None);
            if now < wake {
                continue;
            }
            clock.latched(now, None, (1_000_000, 30));
            encoder.black(buffer)
        } else {
            continue;
        };
        next.set_length(length);
        // Includes the full low reset interval even for immediate commands.
        let (driver, complete) = transfer.wait();
        transfer = send(driver, next);
        next = complete;
    }
}
