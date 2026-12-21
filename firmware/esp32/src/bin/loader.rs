#![no_std]
#![no_main]

mod board;
use core::mem::MaybeUninit;
use donder_esp32::{Playback, REGION_WORDS, Shared};
use esp_hal::{
    clock::CpuClock,
    rng::Rng,
    system::{CpuControl, Stack},
    timer::timg::TimerGroup,
};
use static_cell::StaticCell;
use tinyrlibc as _;

esp_bootloader_esp_idf::esp_app_desc!();

#[esp_hal::ram(reclaimed)]
static mut SHOW: MaybeUninit<[u32; REGION_WORDS]> = MaybeUninit::uninit();
static RENDER_STACK: StaticCell<Stack<{ 16 * 1024 }>> = StaticCell::new();
static PLAYBACK: StaticCell<Shared> = StaticCell::new();

#[esp_hal::main]
async fn main(spawner: embassy_executor::Spawner) -> ! {
    let config = esp_hal::Config::default().with_cpu_clock(CpuClock::max());
    let p = esp_hal::init(config);
    esp_alloc::heap_allocator!(size: 62*1024);
    let timg = TimerGroup::new(p.TIMG0);
    esp_rtos::start(timg.timer0, p.FROM_CPU_INTR0);
    let boot = Rng::new().random();
    // SAFETY: main runs once. Clear the reclaimed bootloader memory
    // in place, then give its only reference to Playback for this boot.
    let region = unsafe {
        let show = (&raw mut SHOW).cast::<[u32; REGION_WORDS]>();
        show.write_bytes(0, 1);
        &mut *show
    };
    let playback: &'static Shared = PLAYBACK.init_with(|| Shared::new(Playback::new(region, boot)));
    let mut cores = CpuControl::new(p.CPU_CTRL);
    let stack = RENDER_STACK.init_with(Stack::new);
    #[cfg(not(feature = "dig-quad"))]
    let pins = (p.GPIO13, p.GPIO18, p.GPIO21, p.GPIO25);
    #[cfg(feature = "dig-quad")]
    let pins = (p.GPIO16, p.GPIO3, p.GPIO1, p.GPIO4);
    let _render = cores
        .start_app_core(stack, move || {
            use esp_hal::{
                gpio::NoPin,
                i2s::parallel::{I2sParallel, TxEightBits},
                time::Rate,
            };
            let outputs =
                TxEightBits::new(pins.0, pins.1, pins.2, pins.3, NoPin, NoPin, NoPin, NoPin);
            let i2s = I2sParallel::new(
                p.I2S1,
                p.DMA_I2S1,
                Rate::from_hz(donder_esp32::ws281x::SAMPLE_HZ),
                outputs,
                NoPin,
            );
            board::render(i2s, playback)
        })
        .expect("start rendering core");
    donder_esp32::network::run(spawner, p.WIFI, p.FLASH, boot, playback).await
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    #[cfg(not(feature = "dig-quad"))]
    esp_println::println!("LOADER PANIC {}", _info);
    esp_hal::system::software_reset()
}
