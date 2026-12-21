//! Core 0 owns Wi-Fi, configuration, discovery, uploads, and ordered console input.
mod device;
mod discovery;
mod http;
mod inputs;

use crate::Shared;
use core::sync::atomic::{AtomicBool, Ordering};
use core::{cell::RefCell, net::Ipv4Addr};
use device::Device;
use donder_device_protocol::{self as wire, Network};
use embassy_executor::Spawner;
use embassy_net::{Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4};
use embassy_time::{Duration, Instant, Timer, with_timeout};
use esp_hal::peripherals::{FLASH, WIFI};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config, ControllerConfig, Interface, WifiController,
    ap::AccessPointConfig, sta::StationConfig,
};
use static_cell::StaticCell;

const AP: Ipv4Addr = Ipv4Addr::new(192, 168, 4, 1);
type Settings = &'static RefCell<Device>;
type Net = Stack<'static>;

// The only operation that holds playback across network I/O is a full
// transfer. While it owns playback the LED task must keep sending black.
static UPLOADING: AtomicBool = AtomicBool::new(false);

pub fn uploading() -> bool {
    UPLOADING.load(Ordering::Acquire)
}

struct Transfer;
impl Transfer {
    fn begin() -> Self {
        UPLOADING.store(true, Ordering::Release);
        Self
    }
}
impl Drop for Transfer {
    fn drop(&mut self) {
        UPLOADING.store(false, Ordering::Release);
    }
}

fn micros() -> u64 {
    Instant::now().as_micros()
}

#[embassy_executor::task(pool_size = 2)]
async fn drive(mut runner: Runner<'static, Interface>) {
    runner.run().await
}

/// The station task is needed before obtaining an address from DHCP. A
/// saved network must provide both association and an IP within 20 seconds.
async fn associate(controller: &mut WifiController<'static>, stack: Net) {
    loop {
        if controller.is_connected() || controller.connect_async().await.is_ok() {
            stack.wait_config_up().await;
            return;
        }
        Timer::after_millis(500).await;
    }
}

pub async fn run(
    spawner: Spawner,
    wifi: WIFI<'static>,
    flash: FLASH<'static>,
    boot: u32,
    playback: &'static Shared,
) -> ! {
    static DEVICE: StaticCell<RefCell<Device>> = StaticCell::new();
    let mac = esp_hal::efuse::base_mac_address();
    let bytes = mac.as_bytes();
    let ap_name = alloc::format!("Donder-{:02X}{:02X}", bytes[4], bytes[5]);
    let device = Device::boot(flash, &ap_name);
    let ap = Config::AccessPoint(
        AccessPointConfig::default()
            .with_ssid(ap_name.as_str().try_into().unwrap())
            .with_authentication(AuthenticationMethodConfig::Wpa2Personal(
                wire::ACCESS_POINT_PASSWORD.try_into().unwrap(),
            )),
    );
    let requested = device.settings().station.as_ref().map(|station| {
        Config::Station(
            StationConfig::default()
                .with_ssid(station.ssid.as_str().try_into().unwrap())
                .with_authentication(AuthenticationMethodConfig::Wpa2Personal(
                    station.password.as_str().try_into().unwrap(),
                )),
        )
    });
    let station = requested.is_some();
    let settings: Settings = DEVICE.init(RefCell::new(device));
    let options = ControllerConfig::default()
        .with_static_rx_buf_num(4)
        .with_dynamic_rx_buf_num(8)
        .with_dynamic_tx_buf_num(6)
        .with_rx_ba_win(4)
        .with_initial_config(requested.unwrap_or_else(|| ap.clone()));
    let mut controller = WifiController::new(wifi, options).expect("Wi-Fi initialization failed");
    let rng = esp_hal::rng::Rng::new();
    let seed = u64::from(boot) << 32 | u64::from(rng.random());
    let connected = if station {
        static RESOURCES: StaticCell<StackResources<5>> = StaticCell::new();
        let (stack, runner) = embassy_net::new(
            Interface::station(),
            embassy_net::Config::dhcpv4(Default::default()),
            RESOURCES.init_with(StackResources::new),
            seed,
        );
        spawner.spawn(drive(runner).unwrap());
        with_timeout(Duration::from_secs(20), associate(&mut controller, stack))
            .await
            .ok()
            .map(|()| stack)
    } else {
        None
    };
    let (stack, mode) = if let Some(stack) = connected {
        (stack, Network::Station)
    } else {
        if station {
            controller
                .set_config(&ap)
                .expect("Could not start access point");
        }
        let config = embassy_net::Config::ipv4_static(StaticConfigV4 {
            address: Ipv4Cidr::new(AP, 24),
            gateway: None,
            dns_servers: Default::default(),
        });
        static RESOURCES: StaticCell<StackResources<5>> = StaticCell::new();
        let (stack, runner) = embassy_net::new(
            Interface::access_point(),
            config,
            RESOURCES.init_with(StackResources::new),
            seed,
        );
        spawner.spawn(drive(runner).unwrap());
        spawner.spawn(discovery::dhcp(stack).unwrap());
        (stack, Network::AccessPoint)
    };
    spawner.spawn(discovery::advertise(stack, mode, settings).unwrap());
    spawner.spawn(inputs::clock(stack, boot).unwrap());
    spawner.spawn(inputs::console(stack, playback).unwrap());
    spawner.spawn(http::serve(stack, settings, playback).unwrap());

    loop {
        if mode == Network::Station {
            if controller.is_connected() {
                let _ = controller.wait_for_disconnect_async().await;
            }
            associate(&mut controller, stack).await;
        }
        Timer::after_secs(1).await;
    }
}
