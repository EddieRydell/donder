//! Blocking I/O runs exclusively on the device workflow and its scoped threads.
use super::{
    Result,
    schedule::{Anchor, now},
};
use donder_device_protocol::{
    self as wire, Control, Image,
    clock::{self, Estimate, Sample},
};
use std::{
    io::Read,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
    sync::Arc,
    time::Duration,
};

pub(super) struct Show {
    pub(super) identity: Image,
    pub(super) bytes: Arc<[u8]>,
}

pub(super) enum Request<'a> {
    Stop,
    Transport,
    Full(&'a [u8]),
    Delta(&'a [u8]),
    Control(Control),
}

pub(super) trait Remote: Sync {
    fn request(&self, address: SocketAddrV4, request: Request<'_>) -> Result<Vec<u8>>;
    fn measure(&self, address: SocketAddrV4) -> Result<Sample>;
}

pub(super) struct Http(reqwest::blocking::Client);
impl Http {
    pub(super) fn new() -> Result<Self> {
        reqwest::blocking::Client::builder()
            .no_proxy()
            .tcp_nodelay(true)
            .connect_timeout(Duration::from_secs(1))
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map(Self)
            .map_err(|e| e.to_string())
    }
}

impl Remote for Http {
    fn request(&self, address: SocketAddrV4, request: Request<'_>) -> Result<Vec<u8>> {
        let url = |path: &str| format!("http://{address}{path}");
        let put = |path, bytes: &[u8]| {
            self.0
                .put(url(path))
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .body(bytes.to_vec())
                .timeout(Duration::from_secs(12))
        };
        let call = match request {
            Request::Stop => self.0.post(url(wire::STOP_PATH)),
            Request::Transport => self.0.get(url(wire::TRANSPORT_PATH)),
            Request::Full(bytes) => put(wire::SHOW_PATH, bytes),
            Request::Delta(bytes) => put(wire::DELTA_PATH, bytes),
            Request::Control(command) => self
                .0
                .post(url(wire::CONTROL_PATH))
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(serde_json::to_vec(&command).map_err(|e| e.to_string())?),
        };
        let response = call.send().map_err(|e| e.to_string())?;
        let status = response.status();
        let mut bytes = vec![];
        response
            .take(4096)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!(
                "Controller rejected request ({status}) {}",
                String::from_utf8_lossy(&bytes)
            ));
        }
        Ok(bytes)
    }

    fn measure(&self, address: SocketAddrV4) -> Result<Sample> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(|e| e.to_string())?;
        socket
            .connect(address)
            .and_then(|()| socket.set_read_timeout(Some(Duration::from_millis(150))))
            .map_err(|e| e.to_string())?;
        let mut best: Option<Sample> = None;
        for _ in 0..clock::EXCHANGES {
            let nonce = uuid::Uuid::new_v4().as_u128() as u64;
            let packet = clock::request(nonce);
            let mut buffer = [0; 64];
            let sent = now();
            socket.send(&packet).map_err(|e| e.to_string())?;
            if let Ok(n) = socket.recv(&mut buffer)
                && let Some(sample) = Sample::read(&buffer[..n], nonce, sent, now())
                && best
                    .is_none_or(|old| old.boot != sample.boot || sample.round_trip < old.round_trip)
            {
                best = Some(sample);
            }
        }
        best.ok_or_else(|| "Controller clock did not answer".to_owned())
    }
}

pub(super) struct Peer {
    pub(super) address: SocketAddrV4,
    master: u32,
    serial: u32,
    estimate: Estimate,
    round_trip: u64,
}

impl Peer {
    pub(super) fn connect(remote: &impl Remote, address: SocketAddrV4) -> Result<Self> {
        remote.request(address, Request::Stop)?;
        let mut peer = Self {
            address,
            master: uuid::Uuid::new_v4().as_u128() as u32,
            serial: 0,
            estimate: Estimate::new(remote.measure(address)?),
            round_trip: 0,
        };
        peer.sync(remote)?;
        Ok(peer)
    }
    pub(super) fn release(&self, remote: &impl Remote) -> Result<()> {
        remote.request(self.address, Request::Stop).map(|_| ())
    }
    fn command(&mut self, remote: &impl Remote, command: Control) -> Result<()> {
        let start = now();
        remote.request(self.address, Request::Control(command))?;
        self.round_trip = now() - start;
        Ok(())
    }
    fn sync(&mut self, remote: &impl Remote) -> Result<()> {
        self.command(
            remote,
            Control::SyncClock(wire::SyncClock {
                boot: self.estimate.boot(),
                master: self.master,
            }),
        )
    }
    pub(super) fn due(&self) -> bool {
        self.estimate.due(now())
    }
    /// On an interrupted exchange keep the last successful estimate. Never
    /// authorize commands based on a measurement the controller did not accept.
    pub(super) fn refresh(&mut self, remote: &impl Remote) -> Result<bool> {
        if !self.due() {
            return Ok(false);
        }
        let sample = remote.measure(self.address)?;
        let rebooted = sample.boot != self.estimate.boot();
        let old = self.estimate;
        self.estimate.update(sample);
        if let Err(e) = self.sync(remote) {
            self.estimate = old;
            return Err(e);
        }
        Ok(rebooted)
    }
    pub(super) fn uncertainty(&self) -> u32 {
        self.estimate.uncertainty()
    }
    pub(super) fn lead(&self) -> u64 {
        self.round_trip + u64::from(self.uncertainty())
    }
    pub(super) fn upload(
        &self,
        remote: &impl Remote,
        old: Option<&Show>,
        new: &Show,
    ) -> Result<()> {
        let status = remote.request(self.address, Request::Transport)?;
        let held: wire::Transport = serde_json::from_slice(&status)
            .map_err(|e| format!("Invalid controller status: {e}"))?;
        if held.show == Some(new.identity) {
            return Ok(());
        }
        if let Some(base) = old.filter(|s| Some(s.identity) == held.show)
            && let Some(delta) =
                wire::delta::build(base.identity, &base.bytes, new.identity, &new.bytes)
            && remote.request(self.address, Request::Delta(&delta)).is_ok()
        {
            return Ok(());
        }
        remote
            .request(self.address, Request::Full(&new.bytes))
            .map(|_| ())
    }
    pub(super) fn schedule(
        &mut self,
        remote: &impl Remote,
        anchor: Anchor,
        show: Image,
    ) -> Result<()> {
        if !self.estimate.fresh(now()) {
            return Err("Controller clock estimate expired".into());
        }
        self.serial = self.serial.wrapping_add(1);
        self.command(
            remote,
            Control::Schedule(wire::Schedule {
                boot: self.estimate.boot(),
                master: self.master,
                serial: self.serial,
                show,
                at: self.estimate.device_time(anchor.at),
                position: anchor.position,
                speed: anchor.timing.speed,
                mode: anchor.timing.mode,
                constant: anchor.timing.constant,
                // Paused scrubbing and Stop's home can lie past a selected
                // range. The next Play resumes at the range start.
                end: anchor.timing.end.max(anchor.position),
            }),
        )
    }
}
