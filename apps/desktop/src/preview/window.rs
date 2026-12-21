//! Main thread of the Preview child. Only this process owns the presentation surface.
use super::*;
use donder_machine::Executable;
use donder_preview::{Camera, Screen};
use donder_runtime::Player;
use donder_values::Color;
use std::{
    io::{Write, stdout},
    time::Duration,
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::PhysicalKey,
    window::{Window as Native, WindowId},
};

type Incoming = Result<Option<Packet>>;

fn reply(value: Reply) {
    let mut output = stdout().lock();
    if serde_json::to_writer(&mut output, &value).is_ok() {
        let _ = output.write_all(b"\n");
        let _ = output.flush();
    }
}

pub(super) fn run() -> Result<()> {
    let mut input = BufReader::new(std::io::stdin());
    let Some(Packet {
        message: Message::Open(appearance),
        ..
    }) = Packet::read(&mut input).map_err(|e| e.to_string())?
    else {
        return Err("Expected Preview appearance".into());
    };
    appearance.validate()?;
    let event_loop = EventLoop::<Incoming>::with_user_event()
        .build()
        .map_err(|e| e.to_string())?;
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        loop {
            let message = Packet::read(&mut input).map_err(|e| e.to_string());
            let done = !matches!(message, Ok(Some(_)));
            if proxy.send_event(message).is_err() || done {
                break;
            }
        }
    });
    let mut app = App {
        appearance,
        view: None,
    };
    event_loop.run_app(&mut app).map_err(|e| e.to_string())
}

struct App {
    appearance: PreviewAppearance,
    view: Option<View>,
}

struct View {
    window: Arc<Native>,
    screen: Screen,
    camera: Camera,
    auto_fit: bool,
    drag: Option<MouseButton>,
    cursor: Option<(f32, f32)>,
    appearance: PreviewAppearance,
    pixels: Vec<Pixel>,
    colors: Vec<Color>,
    player: Option<Player<Arc<[u8]>, Vec<u32>>>,
    anchor: Option<(Anchor, Instant)>,
    last: Instant,
}
impl View {
    fn new(event_loop: &ActiveEventLoop, appearance: PreviewAppearance) -> Result<Self> {
        let attrs = Native::default_attributes()
            .with_title("Donder Preview")
            .with_inner_size(LogicalSize::new(
                appearance.window_width,
                appearance.window_height,
            ))
            .with_min_inner_size(LogicalSize::new(
                appearance.window_min_width,
                appearance.window_min_height,
            ));
        let window = Arc::new(event_loop.create_window(attrs).map_err(|e| e.to_string())?);
        let size = window.inner_size().into();
        let screen = Screen::new(window.clone(), size)?;
        Ok(Self {
            window,
            screen,
            camera: appearance.front(&[], size)?,
            auto_fit: true,
            drag: None,
            cursor: None,
            appearance,
            pixels: vec![],
            colors: vec![],
            player: None,
            anchor: None,
            last: Instant::now(),
        })
    }
    fn fit(&mut self) -> Result<()> {
        let size = self.window.inner_size();
        if size.width > 0 && size.height > 0 {
            self.camera = self.appearance.front(&self.pixels, size.into())?;
        }
        self.auto_fit = true;
        Ok(())
    }
    fn receive(&mut self, packet: Packet) -> Result<()> {
        match packet.message {
            Message::Open(_) => return Err("Preview is already open".into()),
            Message::Clear => {
                self.anchor = None;
                self.player = None;
                self.colors.clear();
                self.pixels.clear();
                self.window.request_redraw();
            }
            Message::FocusPreview => self.window.focus_window(),
            Message::ReturnIfFocused => {
                if self.window.has_focus() {
                    reply(Reply::FocusEditor);
                }
            }
            Message::Install { geometry, .. } => {
                let image = Executable::shared(packet.image)
                    .map_err(|e| format!("Preview image rejected: {e:?}"))?;
                let player =
                    Player::new(image).map_err(|e| format!("Preview allocation failed: {e:?}"))?;
                self.anchor = None;
                self.player = Some(player);
                self.screen.reserve(geometry.len())?;
                self.colors.resize(geometry.len(), Color::BLACK);
                self.pixels = geometry
                    .into_iter()
                    .map(|(position, diameter)| Pixel { position, diameter })
                    .collect();
                if self.auto_fit {
                    self.fit()?
                }
            }
            Message::Playback {
                anchor,
                reset,
                events,
            } => {
                let player = self.player.as_mut().ok_or("Missing Preview executable")?;
                if reset {
                    player.reset();
                }
                let changed = reset
                    || !events.is_empty()
                    || self
                        .anchor
                        .is_none_or(|(old, _)| old.rate != anchor.rate || old.rate == 0.);
                for change in events {
                    player
                        .apply(change.into())
                        .map_err(|e| format!("Invalid Preview input: {e:?}"))?;
                }
                self.anchor = Some((anchor, Instant::now()));
                if changed {
                    self.window.request_redraw();
                }
            }
        }
        Ok(())
    }
    fn redraw(&mut self) -> Result<()> {
        self.last = Instant::now();
        if let (Some((anchor, at)), Some(player)) = (self.anchor, &mut self.player) {
            let tick = anchor.advance(self.last.duration_since(at).as_secs_f64());
            let frame = player.render(tick);
            if frame.output.iter().len() != self.colors.len() {
                return Err("Preview geometry and raster lengths differ".into());
            }
            for (dest, color) in self.colors.iter_mut().zip(frame.output.iter()) {
                *dest = color
            }
        } else {
            self.colors.fill(Color::BLACK);
        }
        self.screen.present(
            &self.pixels,
            &self.colors,
            self.camera,
            self.appearance.style(),
        )
    }
    fn event(&mut self, event_loop: &ActiveEventLoop, event: WindowEvent) -> Result<()> {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::RedrawRequested => self.redraw()?,
            WindowEvent::Resized(size) => {
                self.screen.resize(size.into())?;
                if self.auto_fit {
                    self.fit()?;
                }
                self.window.request_redraw();
            }
            WindowEvent::Focused(false) => {
                self.drag = None;
                self.cursor = None;
                reply(Reply::Release);
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if !event.repeat => {
                if let PhysicalKey::Code(code) = event.physical_key {
                    reply(Reply::Key(format!("{code:?}"), event.state.is_pressed()));
                }
            }
            WindowEvent::MouseInput { button, state, .. } => {
                if button == MouseButton::Middle && state == ElementState::Pressed {
                    self.fit()?;
                    self.window.request_redraw();
                } else {
                    self.drag = state.is_pressed().then_some(button);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = (position.x as f32, position.y as f32);
                if let (Some((px, py)), Some(button)) = (self.cursor.replace((x, y)), self.drag) {
                    let height = self.window.inner_size().height.max(1) as f32;
                    let (dx, dy) = ((x - px) / height, (y - py) / height);
                    match button {
                        MouseButton::Left => {
                            self.camera.yaw += dx * 4.;
                            self.camera.pitch = (self.camera.pitch + dy * 4.).clamp(-1.57, 1.57);
                        }
                        MouseButton::Right => self.camera.pan(-dx, dy),
                        _ => return Ok(()),
                    }
                    self.auto_fit = false;
                    self.window.request_redraw();
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let lines = match delta {
                    MouseScrollDelta::LineDelta(_, n) => n,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 80.,
                };
                self.camera.height = (self.camera.height * (-0.12 * lines).exp()).clamp(1e-6, 1e9);
                self.auto_fit = false;
                self.window.request_redraw();
            }
            _ => (),
        }
        Ok(())
    }
}

fn fail(event_loop: &ActiveEventLoop, error: String) {
    reply(Reply::Error(error));
    event_loop.exit()
}
impl ApplicationHandler<Incoming> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.view.is_none() {
            match View::new(event_loop, self.appearance.clone()) {
                Ok(view) => self.view = Some(view),
                Err(e) => fail(event_loop, e),
            }
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if let Some(view) = &mut self.view
            && let Err(e) = view.event(event_loop, event)
        {
            fail(event_loop, e);
        }
    }
    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Incoming) {
        match event {
            Ok(None) => event_loop.exit(),
            Err(error) => fail(event_loop, error),
            Ok(Some(packet)) => {
                let result = self
                    .view
                    .as_mut()
                    .ok_or_else(|| "Preview surface unavailable".to_owned())
                    .and_then(|v| v.receive(packet));
                if let Err(e) = result {
                    fail(event_loop, e)
                }
            }
        }
    }
    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        event_loop.set_control_flow(ControlFlow::Wait);
        let Some(view) = &self.view else { return };
        let Some((anchor, _)) = view.anchor else {
            return;
        };
        if anchor.rate == 0. {
            return;
        }
        if anchor.fps > 0. {
            let next = view.last + Duration::from_secs_f64(anchor.fps.recip());
            if next > Instant::now() {
                event_loop.set_control_flow(ControlFlow::WaitUntil(next));
                return;
            }
        }
        view.window.request_redraw();
    }
}
