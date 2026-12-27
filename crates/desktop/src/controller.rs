//! Owns the virtual display and the stream, and reacts to everything that can
//! change them: tablets coming and going, rotation, settings and errors.

use crate::adb::Tablet;
use crate::config::{desktop_size, fit, Mode, Settings};
use crate::input::InputMsg;
use crate::log;
use crate::platform::{self, Display, Stream, StreamParams};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tabdisplay_core::host::{HostEvent, Session};
use tabdisplay_core::protocol::DisplayInfo;
use tabdisplay_core::Link;

/// Keep the desktop this long after losing the tablet, so windows stay put
/// when the cable is bumped.
const DISPLAY_GRACE: Duration = Duration::from_secs(8);
/// Rotation reports several sizes in a row; act on the last.
const SETTLE: Duration = Duration::from_millis(120);
/// The virtual display's refresh rate. macOS redraws a virtual display only
/// every other time next to some monitors, such as one at 144 Hz, so a display
/// at 120 Hz would deliver 60 frames. The stream limits the rate itself.
const DISPLAY_HZ: u32 = 240;
const RETRY: Duration = Duration::from_secs(2);

pub enum Msg {
    Host(HostEvent),
    Settings(Settings),
    Tablet(Tablet),
    StreamFailed(u64, i32),
    Quit(Sender<()>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Waiting(Tablet),
    NeedsPermission,
    Starting,
    /// `replug` if the cable is in but hangs, so this runs over Wi-Fi.
    Streaming { link: Link, width: u32, height: u32, fps: u32, replug: bool },
    Failed(String),
}

type Active = Arc<Mutex<Option<Stream>>>;

struct Controller {
    settings: Settings,
    active: Active,
    display: Option<Display>,
    session: Option<(Arc<Session>, DisplayInfo)>,
    tablet: Tablet,
    /// When to (re)start the stream.
    start_at: Option<Instant>,
    remove_display_at: Option<Instant>,
    generation: u64,
    status: Status,
    tx: Sender<Msg>,
    input: Sender<InputMsg>,
    notify: Box<dyn Fn(Status) + Send>,
}

#[derive(Clone)]
pub struct Handle {
    tx: Sender<Msg>,
    active: Active,
    input: Sender<InputMsg>,
}

impl Handle {
    pub fn send(&self, m: Msg) {
        // These skip the controller, so a busy one never adds delay.
        match m {
            Msg::Host(HostEvent::SlotFree(_)) => {
                if let Some(s) = self.active.lock().unwrap().as_ref() {
                    s.slot_free();
                }
                return;
            }
            Msg::Host(HostEvent::Input(_, samples)) => {
                let _ = self.input.send(InputMsg::Samples(samples));
                return;
            }
            Msg::Host(HostEvent::Bitrate(_, bitrate)) => {
                if let Some(s) = self.active.lock().unwrap().as_ref() {
                    s.set_bitrate(bitrate);
                }
                log!("network: now {} Mbit/s", bitrate / 1_000_000);
                return;
            }
            _ => {}
        }
        let _ = self.tx.send(m);
    }

    /// Stops streaming and removes the display before the app exits.
    pub fn quit(&self) {
        let (tx, rx) = channel();
        let _ = self.tx.send(Msg::Quit(tx));
        let _ = rx.recv_timeout(Duration::from_secs(4));
    }
}

pub fn start(settings: Settings, input: Sender<InputMsg>, notify: impl Fn(Status) + Send + 'static) -> Handle {
    let (tx, rx) = channel();
    let active = Active::default();
    let handle = Handle { tx: tx.clone(), active: active.clone(), input: input.clone() };
    let c = Controller {
        settings,
        active,
        display: None,
        session: None,
        tablet: Tablet::None,
        start_at: None,
        remove_display_at: None,
        generation: 0,
        status: Status::Waiting(Tablet::None),
        tx,
        input,
        notify: Box::new(notify),
    };
    thread::Builder::new().name("td-control".into()).spawn(move || c.run(rx)).expect("controller thread");
    handle
}

impl Controller {
    fn run(mut self, rx: Receiver<Msg>) {
        loop {
            let now = Instant::now();
            let next = [self.start_at, self.remove_display_at].into_iter().flatten().min();
            let wait = next.map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(now));
            match rx.recv_timeout(wait) {
                Ok(Msg::Quit(done)) => {
                    self.stop_stream();
                    if let Some((s, _)) = self.session.take() {
                        s.close();
                    }
                    self.display = None;
                    let _ = done.send(());
                    return;
                }
                Ok(m) => self.handle(m),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            if self.remove_display_at.is_some_and(|t| t <= now) {
                self.remove_display_at = None;
                self.display = None;
                log!("removed the display");
            }
            if self.start_at.is_some_and(|t| t <= now) {
                self.start_at = None;
                self.start_stream();
            }
        }
    }

    fn is_current(&self, id: u64) -> bool {
        self.session.as_ref().is_some_and(|(s, _)| s.id == id)
    }

    fn handle(&mut self, m: Msg) {
        match m {
            Msg::Host(HostEvent::Connected(s, d)) => {
                log!("tablet connected over {}: {}x{} at {} Hz", s.link, d.width, d.height, d.refresh_hz);
                self.stop_stream();
                s.send_settings(self.settings.client());
                self.session = Some((s, d));
                self.remove_display_at = None;
                self.start_at = Some(Instant::now());
            }
            Msg::Host(HostEvent::Display(id, d)) if self.is_current(id) => {
                if let Some((_, current)) = &mut self.session {
                    if *current != d {
                        log!("tablet is now {}x{} at {} Hz", d.width, d.height, d.refresh_hz);
                        *current = d;
                        self.start_at = Some(Instant::now() + SETTLE);
                    }
                }
            }
            Msg::Host(HostEvent::KeyframeRequested(id)) if self.is_current(id) => {
                if let Some(s) = self.active.lock().unwrap().as_ref() {
                    s.keyframe();
                }
            }
            Msg::Host(HostEvent::Report(id, r)) if self.is_current(id) => {
                if r.captured > 0 || r.sent > 0 || r.pointer_ms.0 > 0.0 {
                    log!("{}", r.to_string().replace('\n', " · "));
                }
                if self.settings.overlay {
                    if let Some((s, _)) = &self.session {
                        s.send_stats(&format!("{} · {r}", s.link));
                    }
                }
            }
            Msg::Host(HostEvent::Disconnected(id)) if self.is_current(id) => {
                log!("tablet disconnected");
                self.stop_stream();
                self.session = None;
                self.start_at = None;
                self.remove_display_at = Some(Instant::now() + DISPLAY_GRACE);
                self.set_status(Status::Waiting(self.tablet.clone()));
            }
            Msg::Host(_) => {}
            Msg::Settings(new) => {
                let restart = new.restarts_stream(&self.settings);
                if new.touch != self.settings.touch {
                    let _ = self.input.send(InputMsg::Enabled(new.touch));
                }
                let client = new.client() != self.settings.client();
                self.settings = new;
                if let Some((s, _)) = &self.session {
                    if client {
                        s.send_settings(self.settings.client());
                    }
                    if restart {
                        self.start_at = Some(Instant::now());
                    }
                }
            }
            Msg::Tablet(t) => {
                self.tablet = t;
                if self.session.is_none() {
                    self.set_status(Status::Waiting(self.tablet.clone()));
                } else if let Status::Streaming { link: Link::Wifi, width, height, fps, .. } = self.status {
                    let replug = self.tablet == Tablet::Stuck;
                    self.set_status(Status::Streaming { link: Link::Wifi, width, height, fps, replug });
                }
            }
            Msg::StreamFailed(generation, code) if generation == self.generation => {
                log!("capture stopped (error {code}); restarting");
                self.stop_stream();
                self.start_at = Some(Instant::now() + Duration::from_millis(300));
            }
            Msg::StreamFailed(..) | Msg::Quit(_) => {}
        }
    }

    fn set_status(&mut self, s: Status) {
        if self.status != s {
            self.status = s.clone();
            (self.notify)(s);
        }
    }

    fn stop_stream(&mut self) {
        let _ = self.input.send(InputMsg::Target(None));
        // Taken out first, so the lock isn't held while the stream shuts down.
        let s = self.active.lock().unwrap().take();
        drop(s);
    }

    fn start_stream(&mut self) {
        let Some((session, info)) = self.session.clone() else { return };
        if !platform::screen_permission(false) {
            self.stop_stream();
            if self.status != Status::NeedsPermission {
                platform::screen_permission(true);
            }
            self.set_status(Status::NeedsPermission);
            self.start_at = Some(Instant::now() + RETRY);
            return;
        }
        self.set_status(Status::Starting);
        let began = Instant::now();
        self.stop_stream();
        if let Err(e) = self.try_start(&session, info) {
            log!("couldn't start: {e}");
            self.set_status(Status::Failed(e));
            self.start_at = Some(Instant::now() + RETRY);
        } else {
            log!("stream started in {} ms", began.elapsed().as_millis());
        }
    }

    fn try_start(&mut self, session: &Arc<Session>, info: DisplayInfo) -> Result<(), String> {
        let fps = self.settings.fps.min(info.refresh_hz.max(30));
        let (display, width, height) = match self.settings.mode {
            Mode::Mirror => {
                self.display = None;
                let (id, w, h) = platform::main_display();
                let (w, h) = fit((w, h), (info.width, info.height));
                (id, w, h)
            }
            Mode::Extend => {
                let (px, pt) = desktop_size(self.settings.scale, info.width, info.height);
                if self.display.is_none() {
                    let mm = |v: u32| v as f64 * 25.4 / info.dpi.max(72) as f64;
                    let (long, short) = (info.width.max(info.height), info.width.min(info.height));
                    self.display = Display::new(mm(long), mm(short));
                }
                let d = self.display.as_mut().ok_or("macOS refused to create a virtual display")?;
                let id = d.configure(px, pt, DISPLAY_HZ).or_else(|| d.configure(px, pt, fps)).ok_or("macOS refused this display size")?;
                (id, info.width / 2 * 2, info.height / 2 * 2)
            }
        };
        session.reset_flow();
        self.generation += 1;
        let (generation, tx) = (self.generation, self.tx.clone());
        let params = StreamParams {
            display,
            width,
            height,
            fps,
            bitrate: session.choose_bitrate(self.settings.bitrate()),
            // The override is for comparing the two.
            separate_pointer: session.draws_pointer && std::env::var("TABDISPLAY_POINTER").as_deref() != Ok("video"),
        };
        let stream = Stream::start(&params, session.clone(), move |code| {
            let _ = tx.send(Msg::StreamFailed(generation, code));
        })
        .map_err(|code| format!("screen capture error {code}"))?;
        *self.active.lock().unwrap() = Some(stream);
        let _ = self.input.send(InputMsg::Target(Some(display)));
        self.set_status(Status::Streaming { link: session.link, width, height, fps, replug: session.link == Link::Wifi && self.tablet == Tablet::Stuck });
        Ok(())
    }
}
