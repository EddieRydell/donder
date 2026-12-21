//! Discovery exists only while a device view is open or live output is on.
//! Controller commands always use a resolved address, never one sent by a view.
use crate::{AppSnapshot, Host, Result};
use donder_device_protocol::{self as wire, NetworkRequest};
use mdns_sd::{DaemonEvent, Receiver, ServiceDaemon, ServiceEvent};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    collections::BTreeMap,
    net::SocketAddrV4,
    time::{Duration, Instant},
};
use tauri::State;

mod console;
mod coordination;
mod fleet;
mod network;
mod schedule;

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DonderDeviceStatus {
    id: String,
    name: String,
    address: String,
    network: DeviceNetwork,
    firmware_current: bool,
    connection: Connection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
enum DeviceNetwork {
    AccessPoint,
    Station,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Connection {
    Disconnected,
    Connecting,
    Connected {
        clock_uncertainty_micros: Option<u32>,
    },
    Failed {
        error: String,
    },
}

#[derive(Deserialize, Type)]
pub(crate) struct DonderDeviceNetworkRequest {
    ssid: String,
    password: String,
}

#[derive(PartialEq, Eq)]
struct Device {
    service: String,
    endpoint: SocketAddrV4,
    status: DonderDeviceStatus,
}
impl Device {
    fn resolve<'a>(
        service: &str,
        endpoint: SocketAddrV4,
        property: impl Fn(&str) -> Option<&'a str>,
    ) -> Option<Self> {
        let id = property("id")?;
        let name = property("name")?;
        if !wire::valid_id(id)
            || !wire::valid_name(name)
            || endpoint.port() == 0
            || endpoint.ip().is_unspecified()
            || endpoint.ip().is_broadcast()
            || endpoint.ip().is_multicast()
            || endpoint.ip().is_loopback()
        {
            return None;
        }
        let network = match wire::Network::parse(property("network")?)? {
            wire::Network::AccessPoint => DeviceNetwork::AccessPoint,
            wire::Network::Station => DeviceNetwork::Station,
        };
        Some(Device {
            service: service.into(),
            endpoint,
            status: DonderDeviceStatus {
                id: id.into(),
                name: name.into(),
                address: endpoint.to_string(),
                network,
                firmware_current: property("format").and_then(|s| s.parse().ok())
                    == Some(donder_machine::FORMAT),
                connection: Connection::Disconnected,
            },
        })
    }
}

struct Browser {
    daemon: ServiceDaemon,
    events: Receiver<ServiceEvent>,
    monitor: Receiver<DaemonEvent>,
}
impl Browser {
    fn open() -> mdns_sd::Result<Self> {
        let daemon = ServiceDaemon::new()?;
        let subscribe = || {
            Ok(Self {
                daemon: daemon.clone(),
                monitor: daemon.monitor()?,
                events: daemon.browse(wire::SERVICE)?,
            })
        };
        subscribe().inspect_err(|_| {
            let _ = daemon.shutdown();
        })
    }
}
impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

#[derive(Default)]
pub(crate) struct Discovery {
    coordination: coordination::Coordinator,
    watchers: usize,
    browser: Option<Browser>,
    last_attempt: Option<Instant>,
    error: Option<String>,
    devices: BTreeMap<String, Device>,
}
impl Discovery {
    fn watch(&mut self, active: bool) {
        self.watchers = if active {
            self.watchers.saturating_add(1)
        } else {
            self.watchers.saturating_sub(1)
        };
    }
    fn needed(&self, live: bool) -> bool {
        live || self.watchers > 0
    }
    pub(crate) fn snapshot(&self) -> Vec<DonderDeviceStatus> {
        self.devices.values().map(|d| d.status.clone()).collect()
    }
    fn endpoint(&self, id: &str) -> Result<SocketAddrV4> {
        let device = self.devices.get(id).ok_or("Controller is offline")?;
        if !device.status.firmware_current {
            return Err("Update the controller firmware before changing its settings".into());
        }
        Ok(device.endpoint)
    }
    fn update(&mut self, service: &str, advertised: Option<Device>) -> bool {
        let Some(mut device) = advertised else {
            let before = self.devices.len();
            self.devices.retain(|_, d| d.service != service);
            return before != self.devices.len();
        };
        if let Some(previous) = self.devices.get(&device.status.id)
            && previous.endpoint == device.endpoint
            && previous.status.firmware_current == device.status.firmware_current
        {
            device.status.connection = previous.status.connection.clone();
            if previous == &device {
                return false;
            }
        }
        self.devices.retain(|_, d| d.service != service);
        self.devices.insert(device.status.id.clone(), device);
        true
    }
    pub(crate) fn error(&self) -> Option<String> {
        self.error.clone()
    }
    pub(crate) fn tick(&mut self, live: bool) -> bool {
        if !self.needed(live) {
            self.browser = None;
            self.last_attempt = None;
            let changed = self.error.take().is_some() || !self.devices.is_empty();
            self.devices.clear();
            return changed;
        }
        if self.browser.is_none()
            && self
                .last_attempt
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return false;
        }
        match self.poll() {
            Ok(changed) => self.error.take().is_some() || changed,
            Err(error) => {
                let changed = self.error.as_ref() != Some(&error);
                self.error = Some(error);
                changed
            }
        }
    }
    fn poll(&mut self) -> Result<bool> {
        if self.browser.is_none() {
            self.last_attempt = Some(Instant::now());
            self.browser =
                Some(Browser::open().map_err(|e| format!("Controller discovery failed: {e}"))?);
        }
        let mut changed = false;
        // Drain only events already queued when this clock tick began.
        let Some(browser) = &self.browser else {
            return Ok(false);
        };
        for _ in 0..browser.monitor.len() {
            if let Ok(DaemonEvent::Error(e)) = browser.monitor.try_recv() {
                return Err(format!("Controller discovery failed: {e}"));
            }
        }
        for _ in 0..=browser.events.len() {
            let Some(browser) = &self.browser else { break };
            match browser.events.try_recv() {
                Ok(ServiceEvent::ServiceResolved(info)) => {
                    let service = info.get_fullname();
                    let device = info.get_addresses_v4().into_iter().min().and_then(|ip| {
                        Device::resolve(service, SocketAddrV4::new(ip, info.get_port()), |key| {
                            info.get_property_val_str(key)
                        })
                    });
                    changed |= self.update(service, device);
                }
                Ok(ServiceEvent::ServiceRemoved(_, service)) => {
                    changed |= self.update(&service, None)
                }
                Ok(ServiceEvent::SearchStopped(_)) | Err(mdns_sd::TryRecvError::Disconnected) => {
                    self.browser = None;
                    self.devices.clear();
                    return Err("Controller discovery stopped unexpectedly".into());
                }
                Ok(_) => {}
                Err(mdns_sd::TryRecvError::Empty) => break,
            }
        }
        Ok(changed)
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) fn watch_devices(host: State<'_, Host>, active: bool) -> Result<()> {
    host.lock()?.devices.watch(active);
    Ok(())
}

enum Setting {
    Name(String),
    Network(Option<NetworkRequest>),
}
impl Setting {
    fn body(&self) -> Result<(&'static str, Vec<u8>)> {
        match self {
            Self::Name(name) if wire::valid_name(name) => {
                Ok((wire::NAME_PATH, name.as_bytes().to_vec()))
            }
            Self::Name(_) => Err("Controller names must be 1–32 UTF-8 bytes".into()),
            Self::Network(None) => Ok((wire::NETWORK_PATH, vec![])),
            Self::Network(Some(request)) if request.valid() => Ok((
                wire::NETWORK_PATH,
                serde_json::to_vec(request).map_err(|e| e.to_string())?,
            )),
            Self::Network(Some(_)) => {
                Err("Use a 1–32 byte Wi-Fi network name and an 8–63 byte WPA2 password".into())
            }
        }
    }
    fn apply(self, devices: &mut Discovery, id: &str, endpoint: SocketAddrV4) {
        if let Some(device) = devices.devices.get_mut(id)
            && device.endpoint == endpoint
        {
            match self {
                Self::Name(name) => device.status.name = name,
                Self::Network(_) => {
                    devices.devices.remove(id);
                    devices.coordination.rescan = true;
                }
            }
        }
    }
    async fn send(self, host: &Host, id: String) -> Result<AppSnapshot> {
        let endpoint = host.lock()?.devices.endpoint(&id)?;
        let (path, body) = self.body()?;
        tauri::async_runtime::spawn_blocking(move || -> Result<()> {
            let client = reqwest::blocking::Client::builder()
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(8))
                .redirect(reqwest::redirect::Policy::none())
                .no_proxy()
                .build()
                .map_err(|e| e.to_string())?;
            let content = if path == wire::NETWORK_PATH && !body.is_empty() {
                "application/json"
            } else {
                "text/plain"
            };
            let status = client
                .put(format!("http://{endpoint}{path}"))
                .header(reqwest::header::CONTENT_TYPE, content)
                .body(body)
                .send()
                .map_err(|e| format!("Could not contact controller {endpoint}: {e}"))?
                .status();
            if !status.is_success() {
                return Err(format!("Controller rejected change ({status})"));
            }
            Ok(())
        })
        .await
        .map_err(|e| e.to_string())??;
        host.edit(move |state| {
            self.apply(&mut state.devices, &id, endpoint);
            Ok(())
        })
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn rename_device(
    host: State<'_, Host>,
    id: String,
    name: String,
) -> Result<AppSnapshot> {
    Setting::Name(name).send(&host, id).await
}

#[tauri::command]
#[specta::specta]
pub(crate) async fn set_device_network(
    host: State<'_, Host>,
    id: String,
    network: Option<DonderDeviceNetworkRequest>,
) -> Result<AppSnapshot> {
    Setting::Network(network.map(|n| NetworkRequest {
        ssid: n.ssid,
        password: n.password,
    }))
    .send(&host, id)
    .await
}
