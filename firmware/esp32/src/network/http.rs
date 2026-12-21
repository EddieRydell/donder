use super::{Net, Settings, Shared, micros, wire};
use crate::Rejection;
use alloc::vec::Vec;
use core::fmt::Write;
use embassy_net::tcp::TcpSocket;
use embassy_time::{Duration, Timer};
use embedded_io_async::Read;
use picoserve::{
    Config, ResponseSent, Router, Server, Timeouts,
    request::{Path, Request, RequestBody},
    response::{IntoResponse, Json, ResponseWriter, StatusCode as Status},
    routing::PathRouterService,
};

struct Api {
    settings: Settings,
    playback: &'static Shared,
}

enum Error {
    Invalid,
    Storage,
    Memory,
    Unknown,
    Playback(Rejection),
}
impl From<Rejection> for Error {
    fn from(value: Rejection) -> Self {
        Self::Playback(value)
    }
}

impl Api {
    async fn command<'a, R: Read>(
        &self,
        route: (&str, &str),
        body: RequestBody<'_, R>,
        text: &'a mut heapless::String<256>,
    ) -> Result<&'a str, Error> {
        let len = body.content_length();
        let mut reader = body.reader();
        // Stream a full transfer into reclaimed playback memory. Hold the
        // single playback guard only for the duration of that transfer.
        if route == ("PUT", wire::SHOW_PATH) {
            let mut playback = self.playback.lock().await;
            let _transfer = super::Transfer::begin();
            let mut upload = playback.begin_upload(len)?;
            reader
                .read_exact(upload.buffer())
                .await
                .map_err(|_| Error::Invalid)?;
            upload.finish()?;
            return Ok("LOADED");
        }
        // A patch must leave playback active until the entire body arrives.
        if route == ("PUT", wire::DELTA_PATH) {
            if len >= donder_machine::CLASSIC_REGION as usize / 2 {
                return Err(Error::Invalid);
            }
            let mut data = Vec::new();
            data.try_reserve_exact(len).map_err(|_| Error::Memory)?;
            data.resize(len, 0);
            reader
                .read_exact(&mut data)
                .await
                .map_err(|_| Error::Invalid)?;
            self.playback.lock().await.patch(&data)?;
            return Ok("LOADED");
        }
        let mut buf = [0; 640];
        let bytes = buf.get_mut(..len).ok_or(Error::Invalid)?;
        reader.read_exact(bytes).await.map_err(|_| Error::Invalid)?;
        match route {
            ("POST", wire::FRAME_PATH) => {
                let tick = u32::from_le_bytes(bytes.try_into().map_err(|_| Error::Invalid)?);
                let mut playback = self.playback.lock().await;
                let start = micros();
                let crc = playback.frame_crc(tick)?;
                write!(text, "FRAME {tick} {crc} {}", micros() - start).unwrap();
                return Ok(text.as_str());
            }
            ("POST", wire::STOP_PATH) if bytes.is_empty() => self.playback.lock().await.stop(),
            ("POST", wire::CONTROL_PATH) => {
                let (command, _) = serde_json_core::from_slice::<wire::Control>(bytes)
                    .map_err(|_| Error::Invalid)?;
                self.playback.lock().await.control(command, micros())?;
            }
            ("PUT", wire::NAME_PATH) => {
                let name = core::str::from_utf8(bytes).map_err(|_| Error::Invalid)?;
                if !wire::valid_name(name) {
                    return Err(Error::Invalid);
                }
                self.settings
                    .borrow_mut()
                    .rename(name)
                    .map_err(|_| Error::Storage)?;
            }
            ("PUT", wire::NETWORK_PATH) => {
                let station = if bytes.is_empty() {
                    None
                } else {
                    let (request, _) = serde_json_core::de::from_slice_escaped::<
                        wire::NetworkRequest,
                    >(bytes, &mut [0; 64])
                    .map_err(|_| Error::Invalid)?;
                    if !request.valid() {
                        return Err(Error::Invalid);
                    }
                    Some(request)
                };
                self.settings
                    .borrow_mut()
                    .network(station)
                    .map_err(|_| Error::Storage)?;
            }
            _ => return Err(Error::Unknown),
        }
        Ok("OK")
    }
}

impl PathRouterService for Api {
    async fn call_path_router_service<R: Read, W: ResponseWriter<Error = R::Error>>(
        &self,
        _: &(),
        _: (),
        path: Path<'_>,
        mut request: Request<'_, R>,
        writer: W,
    ) -> Result<ResponseSent, W::Error> {
        let route = (request.parts.method(), path.encoded());
        if route == ("GET", wire::TRANSPORT_PATH) {
            let state = self.playback.lock().await.transport(micros());
            return Json(state)
                .write_to(request.body_connection.finalize().await?, writer)
                .await;
        }
        let mut text = heapless::String::new();
        let reply = match self
            .command(route, request.body_connection.body(), &mut text)
            .await
        {
            Ok(message) => (Status::OK, message),
            Err(Error::Playback(rejection)) => {
                let status = if rejection == Rejection::Conflict {
                    Status::CONFLICT
                } else {
                    Status::UNPROCESSABLE_ENTITY
                };
                let _ = write!(text, "{rejection}");
                (status, text.as_str())
            }
            Err(Error::Invalid) => (Status::BAD_REQUEST, "Invalid request body"),
            Err(Error::Storage) => (Status::INTERNAL_SERVER_ERROR, "Configuration write failed"),
            Err(Error::Memory) => (
                Status::SERVICE_UNAVAILABLE,
                "Insufficient memory to stage delta",
            ),
            Err(Error::Unknown) => (Status::NOT_FOUND, "Unknown request"),
        };
        reply
            .write_to(request.body_connection.finalize().await?, writer)
            .await
    }
}

#[embassy_executor::task]
pub(super) async fn serve(stack: Net, settings: Settings, playback: &'static Shared) {
    let app = Router::from_service(Api { settings, playback });
    let config = Config::new(Timeouts {
        read_request: Duration::from_secs(15),
        ..Default::default()
    });
    let mut rx = [0; 2920];
    let mut tx = [0; 768];
    let mut buffer = [0; 1024];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        socket.set_nagle_enabled(false);
        socket.set_timeout(Some(Duration::from_secs(15)));
        if socket.accept(wire::HTTP_PORT).await.is_ok() {
            let _ = Server::new(&app, &config, &mut buffer).serve(socket).await;
            if settings.borrow().restart {
                Timer::after_millis(100).await;
                esp_hal::system::software_reset();
            }
        }
    }
}
