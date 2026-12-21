//! A child owns winit and the presentation surface. The authoring process
//! publishes admitted content, ordered input and transport anchors.
pub(crate) mod files;
mod protocol;
mod window;
use crate::{AppSnapshot, Host, Prepared, Result, audio::Transport, output::Live};
use donder_model::data::Id;
use donder_preview::Pixel;
use donder_project_io::ProjectSession;
pub(crate) use files::export;
pub(crate) use protocol::PreviewAppearance;
use protocol::{Anchor, Change, Message, Packet, Reply};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::{
    io::{BufRead, BufReader, BufWriter},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::Instant,
};

const ARG: &str = "--preview-window";

pub(crate) fn child() -> Option<Result<()>> {
    (std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(ARG))).then(window::run)
}

fn pixels(session: &ProjectSession) -> Result<Vec<Pixel>> {
    let geometry = session.project.geometry().map_err(|e| e.message)?;
    Ok(geometry
        .pixels
        .iter()
        .zip(geometry.diameters)
        .map(|(p, diameter)| Pixel {
            position: p.position.map(|n| n.get().expect("validated geometry")),
            diameter,
        })
        .collect())
}

struct Process {
    child: Child,
    send: Sender<Packet>,
    replies: Receiver<Reply>,
    image: Option<Arc<[u8]>>,
    show: Option<Id>,
    epoch: Option<u32>,
    events: usize,
    space: usize,
    focus: PlayFocus,
    restore_editor: bool,
    last: Option<(Anchor, Instant)>,
}

#[derive(Default)]
enum PlayFocus {
    #[default]
    Idle,
    Playing,
    Following,
}

impl PlayFocus {
    fn update(&mut self, playing: bool, enabled: bool) -> Option<Message> {
        if !playing {
            let prior = std::mem::take(self);
            return (enabled && matches!(prior, Self::Following))
                .then_some(Message::ReturnIfFocused);
        }
        if !enabled {
            *self = Self::Playing;
        } else if matches!(self, Self::Idle) {
            *self = Self::Following;
            return Some(Message::FocusPreview);
        }
        None
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
pub(crate) struct Window(Option<Process>);

impl Window {
    fn open(&mut self, appearance: PreviewAppearance) -> Result<()> {
        appearance.validate()?;
        if self.is_open() {
            return Ok(());
        }
        let mut child = Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .arg(ARG)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut input = BufWriter::new(child.stdin.take().unwrap());
        let output = BufReader::new(child.stdout.take().unwrap());
        // These two threads only move ordered IPC bytes. No compilation or
        // lighting work can block the state lock on a full OS pipe.
        let (send, rx) = mpsc::channel::<Packet>();
        let (tx, replies) = mpsc::channel();
        std::thread::spawn(move || {
            for packet in rx {
                if packet.send(&mut input).is_err() {
                    break;
                }
            }
        });
        std::thread::spawn(move || {
            for line in output.lines().map_while(std::result::Result::ok) {
                if let Ok(reply) = serde_json::from_str(&line)
                    && tx.send(reply).is_err()
                {
                    break;
                }
            }
        });
        self.0 = Some(Process {
            child,
            send,
            replies,
            image: None,
            show: None,
            events: 0,
            space: 0,
            focus: PlayFocus::Idle,
            restore_editor: false,
            epoch: None,
            last: None,
        });
        self.0
            .as_ref()
            .unwrap()
            .send
            .send(Message::Open(appearance).into())
            .map_err(|e| e.to_string())
    }
    pub(crate) fn is_open(&self) -> bool {
        self.0.is_some()
    }
    pub(crate) fn take_editor_focus(&mut self) -> bool {
        self.0
            .as_mut()
            .is_some_and(|p| std::mem::take(&mut p.restore_editor))
    }
    pub(crate) fn take_space(&mut self) -> bool {
        if let Some(process) = &mut self.0
            && process.space > 0
        {
            process.space -= 1;
            true
        } else {
            false
        }
    }
    pub(crate) fn close(&mut self) {
        self.0 = None;
    }
    /// Keep the camera and native window. No anchor from the next show can
    /// reach the old player while the replacement is being prepared.
    pub(crate) fn clear(&mut self) -> Result<()> {
        if let Some(process) = &mut self.0
            && process.image.take().is_some()
        {
            process.show = None;
            process.epoch = None;
            process.events = 0;
            process.last = None;
            process
                .send
                .send(Message::Clear.into())
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    pub(crate) fn install(&mut self, prepared: &Prepared) -> Result<()> {
        let Some(process) = &mut self.0 else {
            return Ok(());
        };
        if process
            .image
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, &prepared.image))
        {
            return Ok(());
        }
        let geometry = pixels(&prepared.session)?
            .into_iter()
            .map(|p| (p.position, p.diameter))
            .collect();
        process
            .send
            .send(Packet {
                message: Message::Install {
                    length: prepared.image.len(),
                    geometry,
                },
                image: prepared.image.clone(),
            })
            .map_err(|e| e.to_string())?;
        process.image = Some(prepared.image.clone());
        process.show = Some(prepared.id);
        process.epoch = None;
        process.last = None;
        Ok(())
    }
    pub(crate) fn sync(
        &mut self,
        audio: &Transport,
        live: &mut Live,
        focus_on_play: bool,
    ) -> Result<()> {
        let Some(process) = &mut self.0 else {
            return Ok(());
        };
        let playing = audio.rate() > 0.;
        while let Ok(reply) = process.replies.try_recv() {
            match reply {
                Reply::FocusEditor => process.restore_editor = focus_on_play && !playing,
                Reply::Key(code, true) if code == "Space" && live.performing().is_none() => {
                    process.space += 1;
                }
                Reply::Key(code, down) => live.key(&code, down),
                Reply::Release => live.release(),
                Reply::Error(error) => {
                    live.release();
                    self.close();
                    return Err(error);
                }
            }
        }
        if let Some(status) = process.child.try_wait().map_err(|e| e.to_string())? {
            live.release();
            self.close();
            return if status.success() {
                Ok(())
            } else {
                Err(format!("Preview exited with {status}"))
            };
        }
        if let Some(message) = process.focus.update(playing, focus_on_play) {
            process
                .send
                .send(message.into())
                .map_err(|e| e.to_string())?;
        }
        if process.image.is_none() {
            return Ok(());
        }
        let performing = live.performing().is_some() && live.performing() == process.show;
        let anchor = if performing {
            Anchor {
                at: live.elapsed().unwrap_or(donder_values::Tick(0)).0,
                rate: 1.,
                fps: 0.,
                window: None,
            }
        } else {
            Anchor {
                at: audio.position().0,
                rate: audio.rate(),
                fps: audio.fps(),
                window: audio.playing_range(),
            }
        };
        let events = if performing { live.events() } else { &[] };
        let reset = process.epoch != Some(live.epoch()) || process.events > events.len();
        if reset {
            process.events = 0;
        }
        let now = Instant::now();
        if !reset
            && process.events == events.len()
            && let Some((last, at)) = process.last
            && last.rate == anchor.rate
            && last.fps == anchor.fps
            && last.window == anchor.window
        {
            let elapsed = now.duration_since(at).as_secs_f64();
            if (anchor.rate == 0. && anchor == last)
                || (anchor.rate > 0.
                    && elapsed < 0.1
                    && last.advance(elapsed).0.abs_diff(anchor.at) < 12_000)
            {
                return Ok(());
            }
        }
        let changes = events[process.events..].iter().map(Change::from).collect();
        process
            .send
            .send(
                Message::Playback {
                    anchor,
                    events: changes,
                    reset,
                }
                .into(),
            )
            .map_err(|e| e.to_string())?;
        process.last = Some((anchor, now));
        process.epoch = Some(live.epoch());
        process.events = events.len();
        Ok(())
    }
}

#[tauri::command]
#[specta::specta]
pub(crate) fn set_preview_window_open(
    host: tauri::State<'_, Host>,
    open: bool,
    appearance: PreviewAppearance,
) -> Result<AppSnapshot> {
    host.edit(|state| {
        if open {
            state.preview.open(appearance)?
        } else {
            state.output.release();
            state.preview.close();
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_only_moves_on_enabled_playback_transitions() {
        let mut focus = PlayFocus::default();
        assert!(focus.update(true, false).is_none());
        assert!(focus.update(true, true).is_none());
        assert!(focus.update(false, true).is_none());
        assert!(matches!(
            focus.update(true, true),
            Some(Message::FocusPreview)
        ));
        assert!(focus.update(true, true).is_none());
        assert!(matches!(
            focus.update(false, true),
            Some(Message::ReturnIfFocused)
        ));
        assert!(focus.update(false, true).is_none());
        assert!(focus.update(true, true).is_some());
        assert!(focus.update(false, false).is_none());
    }
}
