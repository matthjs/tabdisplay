//! Applies the tablet's touches and pen to this computer. Runs on its own
//! thread, so a busy controller never delays the pointer.

use crate::log;
use crate::platform;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};
use tabdisplay_core::input::{Action, Recognizer, Sample};
use tabdisplay_core::priority;

pub enum InputMsg {
    Samples(Vec<Sample>),
    /// Input goes to this display from now on, or nowhere.
    Target(Option<u32>),
    Enabled(bool),
}

/// `needs_permission` reports whether macOS still has to allow input.
pub fn start(enabled: bool, needs_permission: impl Fn(bool) + Send + 'static) -> Sender<InputMsg> {
    let (tx, rx) = channel();
    let worker = Worker {
        recognizer: Recognizer::new(),
        target: None,
        enabled,
        allowed: false,
        asked: false,
        checked: None,
        needs_permission: Box::new(needs_permission),
    };
    thread::Builder::new().name("td-input".into()).spawn(move || worker.run(rx)).expect("input thread");
    tx
}

struct Worker {
    recognizer: Recognizer,
    target: Option<u32>,
    enabled: bool,
    allowed: bool,
    asked: bool,
    checked: Option<Instant>,
    needs_permission: Box<dyn Fn(bool) + Send>,
}

impl Worker {
    fn run(mut self, rx: Receiver<InputMsg>) {
        priority::raise_thread();
        let mut wait: Option<Duration> = None;
        loop {
            let message = match wait {
                Some(d) => rx.recv_timeout(d),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match message {
                Ok(InputMsg::Samples(s)) => {
                    if self.enabled && self.target.is_some() && self.permitted() {
                        for s in s {
                            let a = self.recognizer.sample(s, Instant::now());
                            self.apply(&a);
                        }
                    }
                }
                Ok(InputMsg::Target(t)) => {
                    // Let go on the old display before moving to the new one.
                    let a = self.recognizer.release();
                    self.apply(&a);
                    self.target = t;
                    if let Some(id) = t {
                        let (w, h) = platform::display_size(id);
                        self.recognizer.set_size(w, h);
                    }
                }
                Ok(InputMsg::Enabled(on)) => {
                    let a = self.recognizer.release();
                    self.apply(&a);
                    self.enabled = on;
                    self.asked = false;
                    self.checked = None;
                    // Ask as soon as it's switched on, not at the first touch.
                    if !on || self.permitted() {
                        (self.needs_permission)(false);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let (a, next) = self.recognizer.tick(Instant::now());
            self.apply(&a);
            wait = next;
        }
    }

    /// Whether macOS lets us control the pointer. Asks once.
    fn permitted(&mut self) -> bool {
        if self.allowed {
            return true;
        }
        if self.checked.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return false;
        }
        self.checked = Some(Instant::now());
        self.allowed = platform::input_permission(!self.asked);
        if !self.asked || self.allowed {
            log!("touch and pen: {}", if self.allowed { "ready" } else { "waiting for permission" });
            (self.needs_permission)(!self.allowed);
        }
        self.asked = true;
        self.allowed
    }

    fn apply(&self, actions: &[Action]) {
        if let Some(display) = self.target {
            for a in actions {
                platform::perform(display, a);
            }
        }
    }
}
