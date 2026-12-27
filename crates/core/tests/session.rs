//! Runs a real host and client against each other over loopback.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;
use tabdisplay_core::client::{Client, ConnectError, Incoming};
use tabdisplay_core::host::{Host, HostConfig, HostEvent, Listener, Session};
use tabdisplay_core::protocol::*;
use tabdisplay_core::secure::{self, RejectReason, Token};
use tabdisplay_core::Link;

const TOKEN: [u8; TOKEN_LEN] = [42; TOKEN_LEN];
const DISPLAY: DisplayInfo = DisplayInfo { width: 2560, height: 1600, dpi: 274, refresh_hz: 120 };

struct Rig {
    host: Host,
    listener: Listener,
    rx: Receiver<HostEvent>,
}

impl Rig {
    fn addr(&self) -> SocketAddr {
        ([127, 0, 0, 1], self.listener.port()).into()
    }

    fn connect(&self, token: Token) -> Result<Arc<Client>, ConnectError> {
        Client::connect(self.addr(), &token, DISPLAY, true)
    }
}

fn rig(link: Link, max: usize) -> Rig {
    let (tx, rx) = channel();
    let host = Host::new(HostConfig { token: TOKEN, max_in_flight: max, max_in_flight_wifi: max, max_encoding: max }, move |e| {
        let _ = tx.send(e);
    });
    let listener = host.listen(link, 0).unwrap();
    Rig { host, listener, rx }
}

fn wait<T>(rx: &Receiver<HostEvent>, f: impl Fn(HostEvent) -> Option<T>) -> T {
    loop {
        if let Some(v) = f(rx.recv_timeout(Duration::from_secs(5)).expect("event")) {
            return v;
        }
    }
}

fn connected(rx: &Receiver<HostEvent>) -> Arc<Session> {
    wait(rx, |e| match e {
        HostEvent::Connected(s, d) => {
            assert_eq!(d, DISPLAY);
            Some(s)
        }
        _ => None,
    })
}

#[test]
fn streams_video_and_frees_slots() {
    let rig = rig(Link::Usb, 1);
    let rx = &rig.rx;
    let c = rig.connect(TOKEN).unwrap();
    let s = connected(rx);
    let config = StreamConfig { width: 2560, height: 1600, fps: 120, parameter_sets: vec![1, 2, 3] };
    s.send_config(&config);
    assert!(s.begin_frame(false));
    let frame: Vec<u8> = (0..300_000u32).map(|i| i as u8).collect();
    s.send_video(frame.clone(), true, 5000);
    assert!(!s.begin_frame(false), "second frame must wait");

    assert_eq!(c.next().unwrap(), Incoming::Config(config));
    let Incoming::Video(h) = c.next().unwrap() else { panic!("expected video") };
    assert_eq!((h.seq, h.flags, h.len as usize), (1, FLAG_KEYFRAME, frame.len()));
    let mut got = vec![0; frame.len()];
    c.read_video(&mut got).unwrap();
    assert!(got == frame);

    c.decoded(1, 4000).unwrap();
    wait(rx, |e| matches!(e, HostEvent::SlotFree(_)).then_some(()));
    assert!(s.begin_frame(true));
    c.rendered(1, 0).unwrap();
    let r = wait(rx, |e| match e {
        HostEvent::Report(_, r) if r.rendered > 0 => Some(r),
        _ => None,
    });
    assert!(r.total_ms.0 >= 5.0, "delay must include time before sending: {r:?}");
    assert_eq!(r.decode_ms.0, 4.0);
}

#[test]
fn rejects_wrong_token() {
    let rig = rig(Link::Usb, 3);
    let rx = &rig.rx;
    match rig.connect([1; TOKEN_LEN]) {
        Err(ConnectError::Rejected(r)) => assert_eq!(r, RejectReason::Token as u8),
        _ => panic!("must be rejected"),
    }
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn survives_garbage_and_silent_peers() {
    let rig = rig(Link::Usb, 3);
    let rx = &rig.rx;
    let _silent = TcpStream::connect(rig.addr()).unwrap();
    let mut junk = TcpStream::connect(rig.addr()).unwrap();
    junk.write_all(&[0xFF; 4096]).unwrap();
    let _ = junk.read(&mut [0; 16]);
    let _c = rig.connect(TOKEN).unwrap();
    connected(rx);
}

#[test]
fn new_connection_replaces_old_and_rotation_is_reported() {
    let rig = rig(Link::Usb, 3);
    let rx = &rig.rx;
    let a = rig.connect(TOKEN).unwrap();
    let first = connected(rx);
    let b = rig.connect(TOKEN).unwrap();
    let mut second = 0;
    let mut gone = 0;
    while second == 0 || gone == 0 {
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            HostEvent::Connected(s, _) => second = s.id,
            HostEvent::Disconnected(id) => gone = id,
            _ => {}
        }
    }
    assert_eq!(gone, first.id);
    assert!(a.next().is_err());
    let portrait = DisplayInfo { width: 1600, height: 2560, ..DISPLAY };
    b.send_display(portrait).unwrap();
    let got = wait(rx, |e| match e {
        HostEvent::Display(id, d) => Some((id, d)),
        _ => None,
    });
    assert_eq!(got, (second, portrait));
}

#[test]
fn reports_disconnect() {
    let rig = rig(Link::Usb, 3);
    let rx = &rig.rx;
    let c = rig.connect(TOKEN).unwrap();
    let s = connected(rx);
    c.close();
    let id = wait(rx, |e| match e {
        HostEvent::Disconnected(id) => Some(id),
        _ => None,
    });
    assert_eq!(id, s.id);
}

#[test]
fn a_replayed_handshake_cannot_take_over() {
    let rig = rig(Link::Wifi, 3);
    let rx = &rig.rx;
    let real = rig.connect(TOKEN).unwrap();
    let s = connected(rx);
    // Completes the handshake but never proves it can decrypt.
    let mut fake = TcpStream::connect(rig.addr()).unwrap();
    secure::connect(&mut fake, &TOKEN).unwrap().unwrap();
    fake.write_all(&[32, 0]).unwrap();
    fake.write_all(&[7; 32]).unwrap();
    s.send_stats("still here");
    assert_eq!(real.next().unwrap(), Incoming::Stats("still here".into()));
    while let Ok(e) = rx.recv_timeout(Duration::from_millis(100)) {
        assert!(!matches!(e, HostEvent::Connected(..) | HostEvent::Disconnected(_)));
    }
}

#[test]
fn forgetting_tablets_disconnects_and_unpairs() {
    let rig = rig(Link::Wifi, 3);
    let _c = rig.connect(TOKEN).unwrap();
    connected(&rig.rx);
    rig.host.disconnect(Some(Link::Usb));
    rig.host.set_token([9; TOKEN_LEN]);
    wait(&rig.rx, |e| matches!(e, HostEvent::Disconnected(_)).then_some(()));
    assert!(matches!(rig.connect(TOKEN), Err(ConnectError::Rejected(_))));
    assert!(rig.connect([9; TOKEN_LEN]).is_ok());
}

#[test]
fn dropping_a_listener_closes_its_port() {
    let rig = rig(Link::Wifi, 3);
    let addr = rig.addr();
    drop(rig.listener);
    assert!(TcpStream::connect(addr).is_err());
}

#[test]
fn only_wifi_adapts_its_bitrate() {
    for (link, want) in [(Link::Usb, 100), (Link::Wifi, 40)] {
        let rig = rig(link, 3);
        let _c = rig.connect(TOKEN).unwrap();
        assert_eq!(connected(&rig.rx).choose_bitrate(100_000_000), want * 1_000_000);
    }
}

#[test]
fn input_reaches_the_host_in_order() {
    use tabdisplay_core::input::{Phase, Sample, Tool};
    let rig = rig(Link::Wifi, 3);
    let c = rig.connect(TOKEN).unwrap();
    let mut sent = Vec::new();
    let mut bytes = Vec::new();
    for i in 0..5u32 {
        let s = Sample {
            tool: Tool::Pen, phase: Phase::Move, id: 0, button: false, x: i as f32 / 10.0, y: 0.5, pressure: 0.5,
            tilt_x: 0.0, tilt_y: 0.0, time_ms: i,
        };
        s.encode(&mut bytes);
        sent.push(s);
    }
    c.input(&bytes).unwrap();
    let got = wait(&rig.rx, |e| if let HostEvent::Input(_, s) = e { Some(s) } else { None });
    assert_eq!(got, sent);
}

#[test]
fn pointer_overtakes_video_and_reports_its_delay() {
    let rig = rig(Link::Usb, 100);
    let c = rig.connect(TOKEN).unwrap();
    let s = connected(&rig.rx);
    assert!(s.draws_pointer);
    let image = PointerImage { width: 2, height: 2, hot_x: 1, hot_y: 1, rgba: vec![7; 16] };
    s.send_pointer_image(&image);
    assert_eq!(c.next().unwrap(), Incoming::PointerImage(image));
    // Fill the connection until the sender blocks, then move.
    for _ in 0..20 {
        assert!(s.begin_frame(false));
        s.send_video(vec![1; 2_000_000], false, 0);
    }
    std::thread::sleep(Duration::from_millis(100));
    for i in 0..=10 {
        s.send_pointer(PointerState::Visible, i as f32 / 10.0, 0.5);
    }
    let (mut frames, mut moves) = (0, Vec::new());
    while frames < 20 {
        match c.next().unwrap() {
            Incoming::Video(h) => {
                c.skip_video(h.len as usize).unwrap();
                frames += 1;
            }
            Incoming::Pointer(p) => moves.push((frames, p)),
            _ => {}
        }
    }
    let [(after, p)] = moves[..] else { panic!("only the newest position should arrive: {moves:?}") };
    assert!(after < 19, "sent after {after} frames");
    assert_eq!((p.x, p.state), (1.0, PointerState::Visible));
    assert_ne!(p.time_us, 0);
    c.pointer_shown(p.time_us, 0).unwrap();
    let r = wait(&rig.rx, |e| match e {
        HostEvent::Report(_, r) if r.pointer_ms.0 > 0.0 => Some(r),
        _ => None,
    });
    assert!(r.pointer_ms.0 >= 1.0, "{r:?}");
}
