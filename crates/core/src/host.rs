//! The desktop end: accepts a tablet, authenticates it and streams video to it.

use crate::flow::FlowControl;
use crate::protocol::*;
use crate::stats::{Report, StatsWindow};
use std::collections::VecDeque;
use std::io::{self, BufReader};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// The tablet pings every second, so silence this long means it is gone.
const PEER_TIMEOUT: Duration = Duration::from_secs(4);
const TICK: Duration = Duration::from_secs(1);

pub enum HostEvent {
    Connected(Arc<Session>, DisplayInfo),
    /// The tablet was rotated or resized.
    Display(u64, DisplayInfo),
    KeyframeRequested(u64),
    /// A frame slot opened up, so a skipped frame can be sent now.
    SlotFree(u64),
    Report(u64, Report),
    Disconnected(u64),
}

type EventSink = Arc<dyn Fn(HostEvent) + Send + Sync>;

enum Out {
    Message(Header, Vec<u8>),
    Close,
}

struct State {
    flow: FlowControl,
    stats: StatsWindow,
    /// (sequence, capture time) of frames not yet shown.
    pending: VecDeque<(u64, u64)>,
}

pub struct Session {
    pub id: u64,
    socket: TcpStream,
    out: Sender<Out>,
    seq: AtomicU64,
    epoch: Instant,
    /// Set when a capture was skipped because every slot was taken.
    waiting: AtomicBool,
    state: Mutex<State>,
    events: EventSink,
}

impl Session {
    /// Microseconds on this session's clock. It starts well above zero, so
    /// frames captured just before the session began still get valid times.
    pub fn now_us(&self) -> u64 {
        60_000_000 + self.epoch.elapsed().as_micros() as u64
    }

    /// Asks to encode a newly captured frame. If this returns false, keep the
    /// frame and retry when `SlotFree` arrives.
    pub fn begin_frame(&self, is_retry: bool) -> bool {
        let mut s = self.state.lock().unwrap();
        if !is_retry {
            s.stats.captured += 1;
        }
        let ok = s.flow.try_begin(Instant::now());
        if !ok {
            self.waiting.store(true, Ordering::Release);
        }
        ok
    }

    /// A held frame was replaced by a newer one without being sent.
    pub fn frame_skipped(&self) {
        self.state.lock().unwrap().stats.skipped += 1;
    }

    /// The encoder dropped a frame that `begin_frame` admitted.
    pub fn frame_dropped(&self) {
        {
            let mut s = self.state.lock().unwrap();
            s.flow.encoded(None);
            s.stats.skipped += 1;
        }
        self.wake();
    }

    /// Tells the capture side about a free slot, if it is waiting for one.
    fn wake(&self) {
        if self.waiting.swap(false, Ordering::AcqRel) {
            (self.events)(HostEvent::SlotFree(self.id));
        }
    }

    /// Queues an encoded Annex B frame. `age_us` is the time since capture.
    pub fn send_video(&self, data: Vec<u8>, keyframe: bool, age_us: u64) {
        if data.len() > MAX_VIDEO {
            return self.frame_dropped();
        }
        let captured = self.now_us().saturating_sub(age_us);
        let mut s = self.state.lock().unwrap();
        // Assigned under the lock so queue order always matches sequence order.
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        s.flow.encoded(Some(seq));
        s.stats.sent += 1;
        s.stats.bytes += data.len() as u64;
        s.stats.encode.push_us(age_us);
        s.pending.push_back((seq, captured));
        if s.pending.len() > 240 {
            s.pending.pop_front();
        }
        let mut h = Header::new(Kind::Video);
        h.flags = if keyframe { FLAG_KEYFRAME } else { 0 };
        h.seq = seq;
        h.time_us = captured;
        let _ = self.out.send(Out::Message(h, data));
        drop(s);
        self.wake();
    }

    /// Announces a new stream. Must precede its first keyframe.
    pub fn send_config(&self, config: &StreamConfig) {
        self.send(Kind::Config, config.encode());
    }

    pub fn send_settings(&self, settings: ClientSettings) {
        self.send(Kind::Settings, settings.encode().to_vec());
    }

    pub fn send_stats(&self, text: &str) {
        self.send(Kind::Stats, text.as_bytes().to_vec());
    }

    /// Forgets frames in flight, for use when the encoder is replaced.
    pub fn reset_flow(&self) {
        let mut s = self.state.lock().unwrap();
        s.flow.reset();
        s.pending.clear();
    }

    pub fn close(&self) {
        let _ = self.out.send(Out::Close);
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    fn send(&self, kind: Kind, payload: Vec<u8>) {
        let _ = self.out.send(Out::Message(Header::new(kind), payload));
    }

    fn handle(&self, h: Header, payload: Vec<u8>, events: &EventSink) -> io::Result<()> {
        match h.kind {
            Kind::Display => events(HostEvent::Display(self.id, DisplayInfo::decode(&payload)?)),
            Kind::Decoded => {
                {
                    let mut s = self.state.lock().unwrap();
                    s.flow.decoded(h.seq, Instant::now());
                    s.stats.decode.push_us(h.time_us);
                }
                self.wake();
            }
            Kind::Rendered => {
                // `time_us` is how long the tablet held the report back.
                let shown = self.now_us().saturating_sub(h.time_us);
                let mut s = self.state.lock().unwrap();
                while let Some(&(seq, captured)) = s.pending.front() {
                    if seq > h.seq {
                        break;
                    }
                    s.pending.pop_front();
                    if seq == h.seq {
                        s.stats.rendered += 1;
                        s.stats.total.push_us(shown.saturating_sub(captured));
                    }
                }
            }
            Kind::KeyframeRequest => events(HostEvent::KeyframeRequested(self.id)),
            Kind::Ping => {
                let mut r = Header::new(Kind::Pong);
                r.time_us = h.time_us;
                let _ = self.out.send(Out::Message(r, Vec::new()));
            }
            _ => return Err(bad("unexpected message from tablet")),
        }
        Ok(())
    }
}

pub struct HostConfig {
    pub port: u16,
    pub token: [u8; TOKEN_LEN],
    /// Most frames allowed between capture and decode.
    pub max_in_flight: usize,
    /// Most of those allowed inside the encoder.
    pub max_encoding: usize,
}

/// Listens on loopback only. USB traffic arrives through adb's tunnel, so the
/// stream is never reachable from the network.
pub fn listen(config: HostConfig, events: impl Fn(HostEvent) + Send + Sync + 'static) -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.port))?;
    let port = listener.local_addr()?.port();
    let events: EventSink = Arc::new(events);
    let config = Arc::new(config);
    let current: Arc<Mutex<Option<Arc<Session>>>> = Arc::default();
    let ids = Arc::new(AtomicU64::new(0));
    thread::Builder::new().name("td-accept".into()).spawn(move || {
        for socket in listener.incoming() {
            let Ok(socket) = socket else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let (config, events, current, ids) = (config.clone(), events.clone(), current.clone(), ids.clone());
            // A thread per connection, so a silent peer can't block the next.
            let _ = thread::Builder::new().name("td-session".into()).spawn(move || {
                let _ = run_session(socket, &config, events, &current, &ids);
            });
        }
    })?;
    Ok(port)
}

fn same_token(a: &[u8; TOKEN_LEN], b: &[u8; TOKEN_LEN]) -> bool {
    a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn run_session(
    socket: TcpStream,
    config: &HostConfig,
    events: EventSink,
    current: &Mutex<Option<Arc<Session>>>,
    ids: &AtomicU64,
) -> io::Result<()> {
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    socket.set_write_timeout(Some(PEER_TIMEOUT))?;
    let mut reader = BufReader::new(socket.try_clone()?);
    let mut writer = socket.try_clone()?;

    let h = Header::read(&mut reader)?;
    if h.kind != Kind::Hello {
        return Err(bad("expected hello"));
    }
    let hello = Hello::decode(&read_payload(&mut reader, &h)?)?;
    let reject = if !same_token(&hello.token, &config.token) {
        Some(RejectReason::Token)
    } else if hello.version != VERSION {
        Some(RejectReason::Version)
    } else {
        None
    };
    if let Some(reason) = reject {
        return write_message(&mut writer, Header::new(Kind::Reject), &[reason as u8]);
    }
    write_message(&mut writer, Header::new(Kind::Welcome), &[])?;
    socket.set_read_timeout(Some(PEER_TIMEOUT))?;

    let (tx, rx) = channel();
    let session = Arc::new(Session {
        id: ids.fetch_add(1, Ordering::Relaxed) + 1,
        socket,
        out: tx,
        seq: AtomicU64::new(0),
        epoch: Instant::now(),
        waiting: AtomicBool::new(false),
        state: Mutex::new(State {
            flow: FlowControl::new(config.max_in_flight, config.max_encoding),
            stats: StatsWindow::default(),
            pending: VecDeque::new(),
        }),
        events: events.clone(),
    });
    // The newest tablet wins, so a reconnect never waits for the old timeout.
    if let Some(old) = current.lock().unwrap().replace(session.clone()) {
        old.close();
    }
    let write_thread = {
        let (session, events) = (session.clone(), events.clone());
        thread::Builder::new().name("td-send".into()).spawn(move || {
            write_loop(rx, &mut writer, &session, &events);
            session.close();
        })?
    };
    events(HostEvent::Connected(session.clone(), hello.display));
    let result = (|| loop {
        let h = Header::read(&mut reader)?;
        if h.kind == Kind::Video {
            return Err(bad("unexpected video from tablet"));
        }
        let payload = read_payload(&mut reader, &h)?;
        session.handle(h, payload, &events)?;
    })();
    session.close();
    let _ = write_thread.join();
    {
        let mut c = current.lock().unwrap();
        if c.as_ref().is_some_and(|c| c.id == session.id) {
            *c = None;
        }
    }
    events(HostEvent::Disconnected(session.id));
    result
}

fn write_loop(rx: Receiver<Out>, writer: &mut TcpStream, session: &Session, events: &EventSink) {
    let mut window = Instant::now();
    loop {
        match rx.recv_timeout(TICK.saturating_sub(window.elapsed())) {
            Ok(Out::Message(h, payload)) => {
                if write_message(writer, h, &payload).is_err() {
                    return;
                }
            }
            Ok(Out::Close) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        let elapsed = window.elapsed();
        if elapsed >= TICK {
            window = Instant::now();
            let report = session.state.lock().unwrap().stats.take(elapsed.as_secs_f32());
            events(HostEvent::Report(session.id, report));
        }
    }
}
