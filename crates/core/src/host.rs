//! The desktop end: accepts a tablet, authenticates it and streams video to it.

use crate::flow::FlowControl;
use crate::input::Sample;
use crate::priority;
use crate::protocol::*;
use crate::rate::RateControl;
use crate::secure::{self, SecureReader, SecureWriter, Token};
use crate::stats::{Report, StatsWindow};
use crate::Link;
use std::collections::VecDeque;
use std::io::{self, BufReader};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// The tablet pings every second, so silence this long means it is gone.
const PEER_TIMEOUT: Duration = Duration::from_secs(4);
/// How often a pointer movement is timed.
const POINTER_TIMED_EVERY: Duration = Duration::from_millis(50);
const TICK: Duration = Duration::from_secs(1);
/// Unauthenticated connections allowed at once, so strangers on the network
/// can't use up threads.
const MAX_HANDSHAKES: usize = 8;
/// Where Wi-Fi starts before anything is known about the network.
const WIFI_START_BITRATE: u32 = 40_000_000;

pub enum HostEvent {
    Connected(Arc<Session>, DisplayInfo),
    /// The tablet was rotated or resized.
    Display(u64, DisplayInfo),
    KeyframeRequested(u64),
    Input(u64, Vec<Sample>),
    /// A frame slot opened up, so a skipped frame can be sent now.
    SlotFree(u64),
    /// The network can carry more or less than before.
    Bitrate(u64, u32),
    Report(u64, Report),
    Disconnected(u64),
}

type EventSink = Arc<dyn Fn(HostEvent) + Send + Sync>;

enum Out {
    Message(Header, Vec<u8>),
    /// The pointer moved; its position is in `Session::pointer`.
    Pointer,
    Close,
}

struct State {
    flow: FlowControl,
    stats: StatsWindow,
    /// Frames not yet shown.
    pending: VecDeque<Pending>,
    /// Only for Wi-Fi; a cable's speed doesn't vary.
    rate: Option<RateControl>,
}

struct Pending {
    seq: u64,
    captured: u64,
    sent: u64,
    bytes: usize,
}

pub struct Session {
    pub id: u64,
    pub link: Link,
    /// The tablet draws the mouse pointer, so it needn't be in the video.
    pub draws_pointer: bool,
    /// Newest position not sent yet. Only the latest one matters.
    pointer: Mutex<Option<PointerMove>>,
    pointer_timed: Mutex<Option<Instant>>,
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
        let sent = self.now_us();
        let captured = sent.saturating_sub(age_us);
        let mut s = self.state.lock().unwrap();
        // Assigned under the lock so queue order always matches sequence order.
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        s.flow.encoded(Some(seq));
        s.stats.sent += 1;
        s.stats.bytes += data.len() as u64;
        s.stats.encode.push_us(age_us);
        s.pending.push_back(Pending { seq, captured, sent, bytes: data.len() });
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

    /// The bitrate to encode at, given the most the user wants.
    pub fn choose_bitrate(&self, max: u32) -> u32 {
        self.state.lock().unwrap().rate.as_mut().map_or(max, |r| r.set_max(max))
    }

    /// Announces a new stream. Must precede its first keyframe.
    pub fn send_config(&self, config: &StreamConfig) {
        self.send(Kind::Config, config.encode());
    }

    pub fn send_pointer(&self, state: PointerState, x: f32, y: f32) {
        let mut time_us = 0;
        if state == PointerState::Visible {
            let mut t = self.pointer_timed.lock().unwrap();
            if t.is_none_or(|t| t.elapsed() >= POINTER_TIMED_EVERY) {
                *t = Some(Instant::now());
                time_us = self.now_us();
            }
        }
        let mut slot = self.pointer.lock().unwrap();
        // Keep a timestamp that is still waiting, or its delay goes unnoticed.
        if let Some(old) = slot.as_ref().filter(|o| o.time_us != 0) {
            time_us = old.time_us;
        }
        if slot.replace(PointerMove { state, x, y, time_us }).is_none() {
            let _ = self.out.send(Out::Pointer);
        }
    }

    pub fn send_pointer_image(&self, image: &PointerImage) {
        self.send(Kind::PointerImage, image.encode());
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
                let change = {
                    let (now, mut s) = (self.now_us(), self.state.lock().unwrap());
                    let s = &mut *s;
                    s.flow.decoded(h.seq, Instant::now());
                    s.stats.decode.push_us(h.time_us);
                    s.pending.iter().find(|p| p.seq == h.seq).and_then(|p| {
                        let transit = now.saturating_sub(p.sent).saturating_sub(h.time_us);
                        s.stats.network.push_us(transit);
                        s.rate.as_mut()?.delivered(transit, p.bytes, Instant::now())
                    })
                };
                self.wake();
                if let Some(bitrate) = change {
                    events(HostEvent::Bitrate(self.id, bitrate));
                }
            }
            Kind::Rendered => {
                // `time_us` is how long the tablet held the report back.
                let shown = self.now_us().saturating_sub(h.time_us);
                let mut s = self.state.lock().unwrap();
                while s.pending.front().is_some_and(|p| p.seq <= h.seq) {
                    let p = s.pending.pop_front().unwrap();
                    if p.seq == h.seq {
                        s.stats.rendered += 1;
                        s.stats.total.push_us(shown.saturating_sub(p.captured));
                    }
                }
            }
            Kind::PointerShown => {
                let us = if h.seq == 0 { h.time_us } else { self.now_us().saturating_sub(h.seq).saturating_sub(h.time_us) };
                self.state.lock().unwrap().stats.pointer.push_us(us);
            }
            Kind::Input => events(HostEvent::Input(self.id, Sample::decode_all(&payload)?)),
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
    pub token: Token,
    /// Most frames allowed between capture and decode, over USB and Wi-Fi.
    pub max_in_flight: usize,
    pub max_in_flight_wifi: usize,
    /// Most of those allowed inside the encoder.
    pub max_encoding: usize,
}

struct Shared {
    config: HostConfig,
    token: Mutex<Token>,
    events: EventSink,
    current: Mutex<Option<Arc<Session>>>,
    ids: AtomicU64,
    handshakes: AtomicUsize,
}

/// Accepts tablets on any number of listeners. One tablet streams at a time.
#[derive(Clone)]
pub struct Host(Arc<Shared>);

/// Stops listening when dropped. Connected sessions carry on.
pub struct Listener {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Listener {
    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Wakes the accept call, then waits for it to release the port.
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.addr.port()));
        if TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok() {
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}

impl Host {
    pub fn new(config: HostConfig, events: impl Fn(HostEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(Shared {
            token: Mutex::new(config.token),
            config,
            events: Arc::new(events),
            current: Mutex::default(),
            ids: AtomicU64::new(0),
            handshakes: AtomicUsize::new(0),
        }))
    }

    /// USB listens on loopback only, where adb's tunnel ends.
    pub fn listen(&self, link: Link, port: u16) -> io::Result<Listener> {
        let ip = match link {
            Link::Usb => Ipv4Addr::LOCALHOST,
            Link::Wifi => Ipv4Addr::UNSPECIFIED,
        };
        let listener = TcpListener::bind((ip, port))?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, stopped) = (self.0.clone(), stop.clone());
        let thread = thread::Builder::new().name("td-accept".into()).spawn(move || {
            for socket in listener.incoming() {
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                let Ok(socket) = socket else {
                    thread::sleep(Duration::from_millis(100));
                    continue;
                };
                if shared.handshakes.fetch_add(1, Ordering::AcqRel) >= MAX_HANDSHAKES {
                    shared.handshakes.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                // A thread per connection, so a silent peer can't block the next.
                let s = shared.clone();
                let spawned = thread::Builder::new().name("td-session".into()).spawn(move || {
                    let ready = handshake(socket, &s);
                    s.handshakes.fetch_sub(1, Ordering::AcqRel);
                    if let Ok(peer) = ready {
                        let _ = run_session(peer, link, &s);
                    }
                });
                if spawned.is_err() {
                    shared.handshakes.fetch_sub(1, Ordering::AcqRel);
                }
            }
        })?;
        Ok(Listener { addr, stop, thread: Some(thread) })
    }

    /// Replaces the pairing secret, which disconnects and unpairs every tablet.
    pub fn set_token(&self, token: Token) {
        *self.0.token.lock().unwrap() = token;
        self.disconnect(None);
    }

    /// Ends the current session, or only one using `link`.
    pub fn disconnect(&self, link: Option<Link>) {
        if let Some(s) = self.0.current.lock().unwrap().as_ref() {
            if link.is_none_or(|l| l == s.link) {
                s.close();
            }
        }
    }
}

struct Peer {
    socket: TcpStream,
    reader: SecureReader<BufReader<TcpStream>>,
    writer: SecureWriter<TcpStream>,
    display: DisplayInfo,
    draws_pointer: bool,
}

fn handshake(mut socket: TcpStream, shared: &Shared) -> io::Result<Peer> {
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    socket.set_write_timeout(Some(PEER_TIMEOUT))?;
    priority::raise_socket(&socket);
    let token = *shared.token.lock().unwrap();
    let keys = secure::accept(&mut socket, &token)?;
    let mut reader = keys.reader(BufReader::new(socket.try_clone()?));
    let mut writer = keys.writer(socket.try_clone()?);
    // Decrypting this proves the tablet is live and not a recording.
    let h = Header::read(&mut reader)?;
    if h.kind != Kind::Hello {
        return Err(bad("expected hello"));
    }
    let display = DisplayInfo::decode(&read_payload(&mut reader, &h)?)?;
    let draws_pointer = h.flags & FLAG_DRAWS_POINTER != 0;
    writer.send(Header::new(Kind::Welcome), &[])?;
    socket.set_read_timeout(Some(PEER_TIMEOUT))?;
    Ok(Peer { socket, reader, writer, display, draws_pointer })
}

fn run_session(peer: Peer, link: Link, shared: &Shared) -> io::Result<()> {
    priority::raise_thread();
    let Peer { socket, mut reader, mut writer, display, draws_pointer } = peer;
    let events = shared.events.clone();
    let max = match link {
        Link::Usb => shared.config.max_in_flight,
        Link::Wifi => shared.config.max_in_flight_wifi,
    };
    let (tx, rx) = channel();
    let session = Arc::new(Session {
        id: shared.ids.fetch_add(1, Ordering::Relaxed) + 1,
        link,
        draws_pointer,
        pointer: Mutex::default(),
        pointer_timed: Mutex::default(),
        socket,
        out: tx,
        seq: AtomicU64::new(0),
        epoch: Instant::now(),
        waiting: AtomicBool::new(false),
        state: Mutex::new(State {
            flow: FlowControl::new(max, shared.config.max_encoding),
            stats: StatsWindow::default(),
            pending: VecDeque::new(),
            rate: (link == Link::Wifi).then(|| RateControl::new(WIFI_START_BITRATE, Instant::now())),
        }),
        events: events.clone(),
    });
    // The newest tablet wins, so a reconnect never waits for the old timeout.
    if let Some(old) = shared.current.lock().unwrap().replace(session.clone()) {
        old.close();
    }
    let write_thread = {
        let (session, events) = (session.clone(), events.clone());
        thread::Builder::new().name("td-send".into()).spawn(move || {
            priority::raise_thread();
            write_loop(rx, &mut writer, &session, &events);
            session.close();
        })?
    };
    events(HostEvent::Connected(session.clone(), display));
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
        let mut c = shared.current.lock().unwrap();
        if c.as_ref().is_some_and(|c| c.id == session.id) {
            *c = None;
        }
    }
    events(HostEvent::Disconnected(session.id));
    result
}

fn write_loop(rx: Receiver<Out>, writer: &mut SecureWriter<TcpStream>, session: &Session, events: &EventSink) {
    let mut window = Instant::now();
    // Goes ahead of any video that is still waiting.
    let pointer = |writer: &mut SecureWriter<TcpStream>| {
        let p = session.pointer.lock().unwrap().take();
        p.map_or(Ok(()), |p| writer.send(p.header(), &[]))
    };
    loop {
        match rx.recv_timeout(TICK.saturating_sub(window.elapsed())) {
            Ok(Out::Message(h, payload)) => {
                if pointer(writer).is_err() || writer.send(h, &payload).is_err() {
                    return;
                }
            }
            Ok(Out::Pointer) => {
                if pointer(writer).is_err() {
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
