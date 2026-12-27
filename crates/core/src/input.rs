//! Turns raw touches and pen samples into pointer actions.
//!
//! The tablet reports what it senses and decides nothing. Recognition happens
//! here, on the computer's side, so every desktop platform behaves the same.
//!
//! Fingers: tap to click, drag to drag, hold for a right click, two fingers to
//! scroll (with momentum) and a two-finger tap for a right click. The pen acts
//! at once, with pressure and tilt; its side button makes it a right click.

use crate::protocol::bad;
use std::io;
use std::time::{Duration, Instant};

const LONG_PRESS: Duration = Duration::from_millis(500);
const TWO_FINGER_TAP: Duration = Duration::from_millis(300);
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// Fingers are ignored this long after the pen was last near the screen,
/// because the hand holding it usually lands or lifts around then.
const PALM_GUARD: Duration = Duration::from_millis(500);
/// Android reports "hover ended" just before every pen touch, so the pen only
/// counts as gone after a short silence.
const PEN_GONE: Duration = Duration::from_millis(250);
const FRAME: Duration = Duration::from_micros(8_333);
/// Finger movement, as a share of the screen's long side, that isn't a tap.
const SLOP: f32 = 0.008;
const MOMENTUM_DECAY_S: f32 = 0.325;
const MOMENTUM_MIN: f32 = 60.0;
const MOMENTUM_STOP: f32 = 15.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Tool {
    Finger = 0,
    Pen = 1,
    Eraser = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Phase {
    Down = 0,
    Move = 1,
    Up = 2,
    /// The system took the touch away, for example because it was a palm.
    Cancel = 3,
    Hover = 4,
}

/// One reading of one finger or the pen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub tool: Tool,
    pub phase: Phase,
    pub id: u8,
    /// The pen's side button is held.
    pub button: bool,
    /// Position within the picture, from 0 to 1.
    pub x: f32,
    pub y: f32,
    pub pressure: f32,
    /// From -1 to 1, positive to the right and towards the user.
    pub tilt_x: f32,
    pub tilt_y: f32,
    /// Tablet clock, in milliseconds. Free of network jitter.
    pub time_ms: u32,
}

impl Sample {
    pub const LEN: usize = 28;

    pub fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&[self.tool as u8, self.phase as u8, self.id, self.button as u8]);
        for v in [self.x, self.y, self.pressure, self.tilt_x, self.tilt_y] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&self.time_ms.to_le_bytes());
    }

    pub fn decode_all(b: &[u8]) -> io::Result<Vec<Self>> {
        let (samples, rest) = b.as_chunks::<{ Self::LEN }>();
        if !rest.is_empty() {
            return Err(bad("incomplete input sample"));
        }
        samples.iter().map(Self::decode).collect()
    }

    fn decode(b: &[u8; Self::LEN]) -> io::Result<Self> {
        let f = |i: usize, lo: f32| {
            let v = f32::from_le_bytes(b[4 + i * 4..8 + i * 4].try_into().unwrap());
            if v.is_finite() { Ok(v.clamp(lo, 1.0)) } else { Err(bad("input isn't a number")) }
        };
        Ok(Self {
            tool: match b[0] {
                0 => Tool::Finger,
                1 => Tool::Pen,
                2 => Tool::Eraser,
                _ => return Err(bad("unknown input tool")),
            },
            phase: match b[1] {
                0 => Phase::Down,
                1 => Phase::Move,
                2 => Phase::Up,
                3 => Phase::Cancel,
                4 => Phase::Hover,
                _ => return Err(bad("unknown input phase")),
            },
            id: b[2],
            button: b[3] != 0,
            x: f(0, 0.0)?,
            y: f(1, 0.0)?,
            pressure: f(2, 0.0)?,
            tilt_x: f(3, -1.0)?,
            tilt_y: f(4, -1.0)?,
            time_ms: u32::from_le_bytes(b[24..28].try_into().unwrap()),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Button {
    Left = 0,
    Right = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Pointer {
    Move = 0,
    Down = 1,
    Drag = 2,
    Up = 3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ScrollPhase {
    Began = 0,
    Changed = 1,
    Ended = 2,
    MomentumBegan = 3,
    MomentumChanged = 4,
    MomentumEnded = 5,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PenState {
    pub pressure: f32,
    pub tilt_x: f32,
    pub tilt_y: f32,
}

/// Something for the platform to do. Positions are in desktop points, from the
/// top left of the tablet's display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Pointer { kind: Pointer, button: Button, x: f32, y: f32, clicks: u8, pen: Option<PenState> },
    /// Content follows the fingers: positive `dy` moves it down.
    Scroll { dx: f32, dy: f32, phase: ScrollPhase },
    /// The pen came near the screen or left it.
    Proximity { near: bool, eraser: bool },
}

type Point = (f32, f32);

#[derive(Clone, Copy, Debug)]
struct Finger {
    id: u8,
    at: Point,
}

#[derive(Debug)]
enum Gesture {
    Idle,
    /// One finger is down and could still become anything.
    Undecided { from: Point, since: Instant },
    Drag { clicks: u8 },
    TwoFingers { from: Point, last: Point, since: Instant, scrolling: bool },
    /// Finished; wait for every finger to lift.
    Spent,
}

struct Momentum {
    velocity: Point,
    last: Instant,
    began: bool,
}

struct PenDown {
    button: Button,
    clicks: u8,
}

pub struct Recognizer {
    size: Point,
    fingers: Vec<Finger>,
    gesture: Gesture,
    /// Recent scroll movement: (tablet time, dx, dy).
    trail: Vec<(u32, f32, f32)>,
    momentum: Option<Momentum>,
    last_click: Option<(Instant, Point, u8)>,
    pen_near: Option<Tool>,
    pen_down: Option<PenDown>,
    pen_at: Point,
    pen_seen: Option<Instant>,
    out: Vec<Action>,
}

fn distance(a: Point, b: Point) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

impl Default for Recognizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Recognizer {
    pub fn new() -> Self {
        Self {
            size: (1.0, 1.0),
            fingers: Vec::new(),
            gesture: Gesture::Idle,
            trail: Vec::new(),
            momentum: None,
            last_click: None,
            pen_near: None,
            pen_down: None,
            pen_at: (0.0, 0.0),
            pen_seen: None,
            out: Vec::new(),
        }
    }

    /// Sets the desktop size in points and lets go of anything in progress.
    pub fn set_size(&mut self, width: f32, height: f32) -> Vec<Action> {
        let out = self.release();
        self.size = (width.max(1.0), height.max(1.0));
        out
    }

    /// Releases every held button. Must be called when the tablet disconnects,
    /// or the computer would be left with a button stuck down.
    pub fn release(&mut self) -> Vec<Action> {
        self.end_pen();
        self.cancel_fingers();
        self.stop_momentum();
        self.fingers.clear();
        self.gesture = Gesture::Idle;
        std::mem::take(&mut self.out)
    }

    pub fn sample(&mut self, s: Sample, now: Instant) -> Vec<Action> {
        // Stay inside the last point, so the pointer can't leave the display.
        let at = (s.x * (self.size.0 - 1.0), s.y * (self.size.1 - 1.0));
        match s.tool {
            Tool::Finger => self.finger(s, at, now),
            _ => self.pen(s, at, now),
        }
        std::mem::take(&mut self.out)
    }

    /// Handles everything that depends on time passing. Returns the actions
    /// and how long until it needs to run again.
    pub fn tick(&mut self, now: Instant) -> (Vec<Action>, Option<Duration>) {
        let mut next: Option<Duration> = None;
        let mut wake = |d: Duration| next = Some(next.map_or(d, |n| n.min(d)));
        if let Gesture::Undecided { from, since } = self.gesture {
            let held = now.duration_since(since);
            if held >= LONG_PRESS {
                self.click(Button::Right, from, now);
                self.gesture = Gesture::Spent;
            } else {
                wake(LONG_PRESS - held);
            }
        }
        if self.pen_near.is_some() && self.pen_down.is_none() {
            let quiet = self.pen_seen.map_or(PEN_GONE, |t| now.duration_since(t));
            if quiet >= PEN_GONE {
                self.end_pen();
            } else {
                wake(PEN_GONE - quiet);
            }
        }
        if let Some(m) = &mut self.momentum {
            let dt = now.duration_since(m.last).as_secs_f32().min(0.05);
            if dt > 0.0 {
                m.last = now;
                let (dx, dy) = (m.velocity.0 * dt, m.velocity.1 * dt);
                let k = (-dt / MOMENTUM_DECAY_S).exp();
                m.velocity = (m.velocity.0 * k, m.velocity.1 * k);
                let phase = if m.began { ScrollPhase::MomentumChanged } else { ScrollPhase::MomentumBegan };
                m.began = true;
                let slow = distance(m.velocity, (0.0, 0.0)) < MOMENTUM_STOP;
                self.out.push(Action::Scroll { dx, dy, phase });
                if slow {
                    self.stop_momentum();
                }
            }
            if self.momentum.is_some() {
                wake(FRAME);
            }
        }
        (std::mem::take(&mut self.out), next)
    }

    fn slop(&self) -> f32 {
        self.size.0.max(self.size.1) * SLOP
    }

    fn pointer(&mut self, kind: Pointer, button: Button, at: Point, clicks: u8, pen: Option<PenState>) {
        self.out.push(Action::Pointer { kind, button, x: at.0, y: at.1, clicks, pen });
    }

    /// Which click of a double or triple click a press at `at` is.
    fn count_click(&mut self, at: Point, now: Instant) -> u8 {
        let clicks = match self.last_click {
            Some((t, p, n)) if now.duration_since(t) < DOUBLE_CLICK && distance(p, at) < self.slop() * 2.5 => n % 3 + 1,
            _ => 1,
        };
        self.last_click = Some((now, at, clicks));
        clicks
    }

    fn click(&mut self, button: Button, at: Point, now: Instant) {
        let clicks = if button == Button::Left { self.count_click(at, now) } else { 1 };
        self.pointer(Pointer::Move, button, at, 0, None);
        self.pointer(Pointer::Down, button, at, clicks, None);
        self.pointer(Pointer::Up, button, at, clicks, None);
    }

    fn stop_momentum(&mut self) {
        if self.momentum.take().is_some_and(|m| m.began) {
            self.out.push(Action::Scroll { dx: 0.0, dy: 0.0, phase: ScrollPhase::MomentumEnded });
        }
    }

    fn cancel_fingers(&mut self) {
        match self.gesture {
            Gesture::Drag { clicks } => {
                if let Some(at) = self.fingers.first().map(|f| f.at) {
                    self.pointer(Pointer::Up, Button::Left, at, clicks, None);
                }
            }
            Gesture::TwoFingers { scrolling: true, .. } => {
                self.out.push(Action::Scroll { dx: 0.0, dy: 0.0, phase: ScrollPhase::Ended });
            }
            _ => {}
        }
        self.gesture = if self.fingers.is_empty() { Gesture::Idle } else { Gesture::Spent };
    }

    fn center(&self) -> Point {
        let n = self.fingers.len().max(1) as f32;
        let sum = self.fingers.iter().fold((0.0, 0.0), |a, f| (a.0 + f.at.0, a.1 + f.at.1));
        (sum.0 / n, sum.1 / n)
    }

    fn finger(&mut self, s: Sample, at: Point, now: Instant) {
        match s.phase {
            Phase::Down => {
                self.stop_momentum();
                let pen_nearby = self.pen_down.is_some() || self.pen_seen.is_some_and(|t| now.duration_since(t) < PALM_GUARD);
                if self.fingers.iter().any(|f| f.id == s.id) {
                    // It never lifted as far as we know, so we missed something.
                    self.cancel_fingers();
                    self.fingers.clear();
                    self.gesture = Gesture::Idle;
                }
                self.fingers.push(Finger { id: s.id, at });
                if pen_nearby {
                    return self.cancel_fingers();
                }
                match (&self.gesture, self.fingers.len()) {
                    (Gesture::Idle, 1) => self.gesture = Gesture::Undecided { from: at, since: now },
                    (Gesture::Undecided { since, .. }, 2) => {
                        let (c, since) = (self.center(), *since);
                        self.trail.clear();
                        self.gesture = Gesture::TwoFingers { from: c, last: c, since, scrolling: false };
                    }
                    // A drag keeps going whatever else touches the screen.
                    (Gesture::Drag { .. }, _) => {}
                    _ => self.cancel_fingers(),
                }
            }
            Phase::Move => {
                let Some(i) = self.fingers.iter().position(|f| f.id == s.id) else { return };
                self.fingers[i].at = at;
                self.moved(i, at, s.time_ms, now);
            }
            Phase::Up => {
                let Some(i) = self.fingers.iter().position(|f| f.id == s.id) else { return };
                self.lifted(i, at, s.time_ms, now);
                self.fingers.remove(i);
                if self.fingers.is_empty() {
                    self.gesture = Gesture::Idle;
                }
            }
            Phase::Cancel => {
                if self.fingers.iter().any(|f| f.id == s.id) {
                    self.cancel_fingers();
                    self.fingers.retain(|f| f.id != s.id);
                    if self.fingers.is_empty() {
                        self.gesture = Gesture::Idle;
                    }
                }
            }
            Phase::Hover => {}
        }
    }

    fn moved(&mut self, i: usize, at: Point, time_ms: u32, now: Instant) {
        let slop = self.slop();
        match self.gesture {
            Gesture::Undecided { from, .. } if distance(from, at) > slop => {
                let clicks = self.count_click(from, now);
                self.pointer(Pointer::Move, Button::Left, from, 0, None);
                self.pointer(Pointer::Down, Button::Left, from, clicks, None);
                self.pointer(Pointer::Drag, Button::Left, at, clicks, None);
                self.gesture = Gesture::Drag { clicks };
            }
            Gesture::Drag { clicks } if i == 0 => self.pointer(Pointer::Drag, Button::Left, at, clicks, None),
            Gesture::TwoFingers { from, last, since, scrolling } => {
                let c = self.center();
                if !scrolling && distance(from, c) <= slop {
                    return;
                }
                if !scrolling {
                    // Scrolling goes to whatever is under the pointer.
                    self.pointer(Pointer::Move, Button::Left, from, 0, None);
                }
                let (dx, dy) = (c.0 - last.0, c.1 - last.1);
                let phase = if scrolling { ScrollPhase::Changed } else { ScrollPhase::Began };
                self.out.push(Action::Scroll { dx, dy, phase });
                self.trail.push((time_ms, dx, dy));
                self.trail.retain(|t| time_ms.wrapping_sub(t.0) <= 80);
                self.gesture = Gesture::TwoFingers { from, last: c, since, scrolling: true };
            }
            _ => {}
        }
    }

    fn lifted(&mut self, i: usize, at: Point, time_ms: u32, now: Instant) {
        match self.gesture {
            Gesture::Undecided { from, .. } => self.click(Button::Left, from, now),
            Gesture::Drag { clicks } if i == 0 => {
                self.pointer(Pointer::Up, Button::Left, at, clicks, None);
                self.gesture = Gesture::Spent;
            }
            Gesture::TwoFingers { from, since, scrolling, .. } => {
                if scrolling {
                    self.out.push(Action::Scroll { dx: 0.0, dy: 0.0, phase: ScrollPhase::Ended });
                    self.start_momentum(time_ms, now);
                } else if now.duration_since(since) < TWO_FINGER_TAP {
                    self.click(Button::Right, from, now);
                }
                self.gesture = Gesture::Spent;
            }
            _ => {}
        }
    }

    fn start_momentum(&mut self, time_ms: u32, now: Instant) {
        self.trail.retain(|t| time_ms.wrapping_sub(t.0) <= 80);
        let Some(first) = self.trail.first() else { return };
        // The first entry's movement happened before its own timestamp.
        let span = time_ms.wrapping_sub(first.0).max(8) as f32 / 1000.0;
        let sum = self.trail[1..].iter().fold((0.0, 0.0), |a, t| (a.0 + t.1, a.1 + t.2));
        let velocity = (sum.0 / span, sum.1 / span);
        if distance(velocity, (0.0, 0.0)) >= MOMENTUM_MIN {
            self.momentum = Some(Momentum { velocity, last: now, began: false });
        }
    }

    fn pen(&mut self, s: Sample, at: Point, now: Instant) {
        self.stop_momentum();
        if !self.fingers.is_empty() && !matches!(self.gesture, Gesture::Spent) {
            self.cancel_fingers(); // It was a palm.
        }
        self.pen_seen = Some(now);
        self.pen_at = at;
        if self.pen_near != Some(s.tool) {
            self.end_pen();
            self.pen_near = Some(s.tool);
            self.out.push(Action::Proximity { near: true, eraser: s.tool == Tool::Eraser });
        }
        let state = PenState { pressure: s.pressure, tilt_x: s.tilt_x, tilt_y: s.tilt_y };
        match (s.phase, &self.pen_down) {
            (Phase::Down, None) => {
                let button = if s.button { Button::Right } else { Button::Left };
                let clicks = if s.button { 1 } else { self.count_click(at, now) };
                self.pen_down = Some(PenDown { button, clicks });
                self.pointer(Pointer::Move, button, at, 0, Some(PenState { pressure: 0.0, ..state }));
                self.pointer(Pointer::Down, button, at, clicks, Some(state));
            }
            (Phase::Down | Phase::Move, Some(p)) => {
                let (button, clicks) = (p.button, p.clicks);
                self.pointer(Pointer::Drag, button, at, clicks, Some(state));
            }
            (Phase::Up | Phase::Cancel | Phase::Hover, Some(_)) => self.lift_pen(state),
            (Phase::Hover, None) => {
                self.pointer(Pointer::Move, Button::Left, at, 0, Some(PenState { pressure: 0.0, ..state }));
            }
            _ => {}
        }
    }

    fn lift_pen(&mut self, state: PenState) {
        if let Some(p) = self.pen_down.take() {
            self.pointer(Pointer::Up, p.button, self.pen_at, p.clicks, Some(PenState { pressure: 0.0, ..state }));
        }
    }

    fn end_pen(&mut self) {
        self.lift_pen(PenState::default());
        if let Some(tool) = self.pen_near.take() {
            self.out.push(Action::Proximity { near: false, eraser: tool == Tool::Eraser });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rig {
        r: Recognizer,
        t0: Instant,
        ms: u64,
        out: Vec<Action>,
    }

    impl Rig {
        fn new() -> Self {
            let mut r = Recognizer::new();
            r.set_size(1001.0, 1001.0);
            Self { r, t0: Instant::now(), ms: 1000, out: Vec::new() }
        }

        #[allow(clippy::too_many_arguments)]
        fn send(&mut self, tool: Tool, phase: Phase, id: u8, x: f32, y: f32, button: bool, pressure: f32) {
            let s = Sample {
                tool, phase, id, button, x: x / 1000.0, y: y / 1000.0, pressure, tilt_x: 0.2, tilt_y: -0.1,
                time_ms: self.ms as u32,
            };
            let a = self.r.sample(s, self.now());
            self.out.extend(a);
        }

        fn touch(&mut self, phase: Phase, id: u8, x: f32, y: f32) {
            self.send(Tool::Finger, phase, id, x, y, false, 1.0);
        }

        fn now(&self) -> Instant {
            self.t0 + Duration::from_millis(self.ms)
        }

        /// Lets time pass, ticking like the real caller does.
        fn wait(&mut self, ms: u64) {
            for _ in 0..ms {
                self.ms += 1;
                let (a, _) = self.r.tick(self.now());
                self.out.extend(a);
            }
        }

        /// Pointer actions as short text, for example "down L 100,200 x1".
        fn said(&mut self) -> Vec<String> {
            std::mem::take(&mut self.out)
                .iter()
                .map(|a| match a {
                    Action::Pointer { kind, button, x, y, clicks, .. } => {
                        let k = format!("{kind:?}").to_lowercase();
                        let b = if *button == Button::Left { "L" } else { "R" };
                        if *kind == Pointer::Move { format!("move {x:.0},{y:.0}") } else { format!("{k} {b} {x:.0},{y:.0} x{clicks}") }
                    }
                    Action::Scroll { phase, .. } => format!("{phase:?}"),
                    Action::Proximity { near, .. } => format!("near {near}"),
                })
                .collect()
        }
    }

    #[test]
    fn tap_clicks_and_double_tap_double_clicks() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 100.0, 200.0);
        r.wait(60);
        assert!(r.said().is_empty(), "nothing may happen before the finger lifts");
        r.touch(Phase::Up, 0, 102.0, 200.0);
        assert_eq!(r.said(), ["move 100,200", "down L 100,200 x1", "up L 100,200 x1"]);
        r.wait(120);
        r.touch(Phase::Down, 0, 104.0, 203.0);
        r.touch(Phase::Up, 0, 104.0, 203.0);
        assert_eq!(r.said()[1], "down L 104,203 x2");
        r.wait(600);
        r.touch(Phase::Down, 0, 104.0, 203.0);
        r.touch(Phase::Up, 0, 104.0, 203.0);
        assert_eq!(r.said()[1], "down L 104,203 x1");
    }

    #[test]
    fn drag_starts_where_the_finger_landed() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 100.0, 100.0);
        r.touch(Phase::Move, 0, 104.0, 100.0);
        assert!(r.said().is_empty());
        r.touch(Phase::Move, 0, 150.0, 100.0);
        r.touch(Phase::Down, 1, 600.0, 600.0);
        r.touch(Phase::Move, 0, 200.0, 100.0);
        r.touch(Phase::Up, 0, 200.0, 100.0);
        assert_eq!(r.said(), [
            "move 100,100", "down L 100,100 x1", "drag L 150,100 x1", "drag L 200,100 x1", "up L 200,100 x1",
        ]);
        r.touch(Phase::Move, 1, 700.0, 600.0);
        r.touch(Phase::Up, 1, 700.0, 600.0);
        assert!(r.said().is_empty());
    }

    #[test]
    fn long_press_right_clicks_once() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 300.0, 300.0);
        r.wait(499);
        assert!(r.said().is_empty());
        r.wait(300);
        assert_eq!(r.said(), ["move 300,300", "down R 300,300 x1", "up R 300,300 x1"]);
        r.touch(Phase::Move, 0, 500.0, 300.0);
        r.touch(Phase::Up, 0, 500.0, 300.0);
        assert!(r.said().is_empty());
    }

    #[test]
    fn a_lost_lift_does_not_block_the_next_touch() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 100.0, 100.0);
        r.touch(Phase::Move, 0, 200.0, 100.0);
        r.said();
        r.wait(900);
        r.touch(Phase::Down, 0, 500.0, 500.0);
        r.touch(Phase::Up, 0, 500.0, 500.0);
        assert_eq!(r.said(), ["up L 200,100 x1", "move 500,500", "down L 500,500 x1", "up L 500,500 x1"]);
    }

    #[test]
    fn two_fingers_scroll_with_momentum_that_a_touch_stops() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 400.0, 400.0);
        r.touch(Phase::Down, 1, 500.0, 400.0);
        let mut moved = 0.0;
        for i in 1..=20 {
            r.wait(8);
            r.touch(Phase::Move, 0, 400.0, 400.0 + i as f32 * 10.0);
            r.touch(Phase::Move, 1, 500.0, 400.0 + i as f32 * 10.0);
        }
        for a in &r.out {
            if let Action::Scroll { dy, .. } = a {
                moved += dy;
            }
        }
        assert!((moved - 200.0).abs() < 0.01, "content must follow the fingers exactly: {moved}");
        let s = r.said();
        assert_eq!(s[0], "move 450,400");
        assert_eq!(s[1], "Began");
        r.touch(Phase::Up, 0, 400.0, 600.0);
        assert_eq!(r.said(), ["Ended"]);
        r.touch(Phase::Up, 1, 500.0, 600.0);
        r.wait(100);
        assert_eq!(r.said()[..2], ["MomentumBegan", "MomentumChanged"]);
        r.touch(Phase::Down, 0, 100.0, 100.0);
        assert_eq!(r.said(), ["MomentumEnded"]);
    }

    #[test]
    fn momentum_ends_by_itself_and_a_still_finish_has_none() {
        let mut r = Rig::new();
        for stop_first in [false, true] {
            r.touch(Phase::Down, 0, 400.0, 400.0);
            r.touch(Phase::Down, 1, 500.0, 400.0);
            for i in 1..=10 {
                r.wait(8);
                r.touch(Phase::Move, 0, 400.0, 400.0 + i as f32 * 10.0);
                r.touch(Phase::Move, 1, 500.0, 400.0 + i as f32 * 10.0);
            }
            if stop_first {
                r.wait(200);
            }
            r.touch(Phase::Up, 0, 400.0, 500.0);
            r.touch(Phase::Up, 1, 500.0, 500.0);
            r.said();
            r.wait(4000);
            let s = r.said();
            if stop_first {
                assert!(s.is_empty());
            } else {
                assert_eq!(s.last().unwrap(), "MomentumEnded");
                assert_eq!(r.r.tick(r.now()).1, None, "must go back to sleep");
            }
        }
    }

    #[test]
    fn two_finger_tap_right_clicks() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 400.0, 400.0);
        r.touch(Phase::Down, 1, 500.0, 400.0);
        r.wait(80);
        r.touch(Phase::Up, 1, 500.0, 400.0);
        r.touch(Phase::Up, 0, 400.0, 400.0);
        assert_eq!(r.said(), ["move 450,400", "down R 450,400 x1", "up R 450,400 x1"]);
    }

    #[test]
    fn pen_acts_at_once_with_pressure() {
        let mut r = Rig::new();
        r.send(Tool::Pen, Phase::Hover, 0, 100.0, 100.0, false, 0.0);
        r.send(Tool::Pen, Phase::Down, 0, 100.0, 100.0, false, 0.3);
        r.send(Tool::Pen, Phase::Move, 0, 101.0, 100.0, false, 0.8);
        let Action::Pointer { pen: Some(p), .. } = r.out[r.out.len() - 1] else { panic!() };
        assert_eq!((p.pressure, p.tilt_x), (0.8, 0.2));
        r.send(Tool::Pen, Phase::Up, 0, 101.0, 100.0, false, 0.0);
        assert_eq!(r.said(), [
            "near true", "move 100,100", "move 100,100", "down L 100,100 x1", "drag L 101,100 x1", "up L 101,100 x1",
        ]);
        r.wait(260);
        assert_eq!(r.said(), ["near false"]);
    }

    #[test]
    fn side_button_right_clicks_until_the_pen_lifts() {
        let mut r = Rig::new();
        r.send(Tool::Pen, Phase::Down, 0, 100.0, 100.0, true, 0.3);
        r.send(Tool::Pen, Phase::Up, 0, 100.0, 100.0, false, 0.0);
        assert_eq!(r.said()[2..], ["down R 100,100 x1", "up R 100,100 x1"]);
    }

    #[test]
    fn palms_are_ignored_around_pen_use() {
        let mut r = Rig::new();
        // The palm lands first, then the pen.
        r.touch(Phase::Down, 0, 700.0, 700.0);
        r.touch(Phase::Move, 0, 760.0, 700.0);
        r.said();
        r.send(Tool::Pen, Phase::Down, 0, 100.0, 100.0, false, 0.5);
        assert_eq!(r.said()[0], "up L 760,700 x1", "the palm's drag must let go");
        r.touch(Phase::Move, 0, 800.0, 700.0);
        r.touch(Phase::Down, 1, 650.0, 700.0);
        r.touch(Phase::Up, 1, 650.0, 700.0);
        r.send(Tool::Pen, Phase::Up, 0, 100.0, 100.0, false, 0.0);
        r.said();
        r.touch(Phase::Up, 0, 800.0, 700.0);
        r.touch(Phase::Down, 2, 650.0, 700.0);
        r.touch(Phase::Up, 2, 650.0, 700.0);
        assert!(r.said().is_empty(), "too soon after the pen");
        r.wait(600);
        r.said();
        r.touch(Phase::Down, 3, 650.0, 700.0);
        r.touch(Phase::Up, 3, 650.0, 700.0);
        assert_eq!(r.said().len(), 3, "touch works again");
    }

    #[test]
    fn nothing_stays_pressed_after_release_or_cancel() {
        let mut r = Rig::new();
        r.touch(Phase::Down, 0, 100.0, 100.0);
        r.touch(Phase::Move, 0, 200.0, 100.0);
        r.said();
        r.out = r.r.release();
        assert_eq!(r.said(), ["up L 200,100 x1"]);
        r.send(Tool::Pen, Phase::Down, 0, 50.0, 50.0, false, 0.5);
        r.said();
        r.out = r.r.release();
        assert_eq!(r.said(), ["up L 50,50 x1", "near false"]);
        r.wait(1000);
        r.touch(Phase::Down, 0, 100.0, 100.0);
        r.touch(Phase::Cancel, 0, 100.0, 100.0);
        r.wait(1000);
        assert!(r.said().is_empty(), "a cancelled touch must do nothing");
    }

    #[test]
    fn samples_round_trip_and_bad_ones_are_refused() {
        let s = Sample {
            tool: Tool::Pen, phase: Phase::Move, id: 3, button: true, x: 0.25, y: 0.5, pressure: 0.75, tilt_x: -0.5,
            tilt_y: 0.5, time_ms: 12345,
        };
        let mut b = Vec::new();
        s.encode(&mut b);
        s.encode(&mut b);
        assert_eq!(Sample::decode_all(&b).unwrap(), [s, s]);
        assert!(Sample::decode_all(&b[..30]).is_err());
        let mut nan = b.clone();
        nan[4..8].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(Sample::decode_all(&nan).is_err());
        let mut far = b.clone();
        far[4..8].copy_from_slice(&900f32.to_le_bytes());
        assert_eq!(Sample::decode_all(&far).unwrap()[0].x, 1.0);
        b[0] = 9;
        assert!(Sample::decode_all(&b).is_err());
    }
}
