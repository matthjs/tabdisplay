//! Runs a real host and client against each other over loopback.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;
use tabdisplay_core::client::{Client, ConnectError, Incoming};
use tabdisplay_core::host::{listen, HostConfig, HostEvent, Session};
use tabdisplay_core::protocol::*;

const TOKEN: [u8; TOKEN_LEN] = [42; TOKEN_LEN];
const DISPLAY: DisplayInfo = DisplayInfo { width: 2560, height: 1600, dpi: 274, refresh_hz: 120 };

fn host(max_in_flight: usize) -> (u16, Receiver<HostEvent>) {
    let (tx, rx) = channel();
    let port = listen(HostConfig { port: 0, token: TOKEN, max_in_flight, max_encoding: max_in_flight }, move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    (port, rx)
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
    let (port, rx) = host(1);
    let c = Client::connect(port, TOKEN, DISPLAY).unwrap();
    let s = connected(&rx);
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
    wait(&rx, |e| matches!(e, HostEvent::SlotFree(_)).then_some(()));
    assert!(s.begin_frame(true));
    c.rendered(1, 0).unwrap();
    let r = wait(&rx, |e| match e {
        HostEvent::Report(_, r) if r.rendered > 0 => Some(r),
        _ => None,
    });
    assert!(r.total_ms.0 >= 5.0, "delay must include time before sending: {r:?}");
    assert_eq!(r.decode_ms.0, 4.0);
}

#[test]
fn rejects_wrong_token() {
    let (port, rx) = host(3);
    match Client::connect(port, [1; TOKEN_LEN], DISPLAY) {
        Err(ConnectError::Rejected(r)) => assert_eq!(r, RejectReason::Token as u8),
        _ => panic!("must be rejected"),
    }
    assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn survives_garbage_and_silent_peers() {
    let (port, rx) = host(3);
    let _silent = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut junk = TcpStream::connect(("127.0.0.1", port)).unwrap();
    junk.write_all(&[0xFF; 4096]).unwrap();
    let _ = junk.read(&mut [0; 16]);
    let _c = Client::connect(port, TOKEN, DISPLAY).unwrap();
    connected(&rx);
}

#[test]
fn new_connection_replaces_old_and_rotation_is_reported() {
    let (port, rx) = host(3);
    let a = Client::connect(port, TOKEN, DISPLAY).unwrap();
    let first = connected(&rx);
    let b = Client::connect(port, TOKEN, DISPLAY).unwrap();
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
    let got = wait(&rx, |e| match e {
        HostEvent::Display(id, d) => Some((id, d)),
        _ => None,
    });
    assert_eq!(got, (second, portrait));
}

#[test]
fn reports_disconnect() {
    let (port, rx) = host(3);
    let c = Client::connect(port, TOKEN, DISPLAY).unwrap();
    let s = connected(&rx);
    c.close();
    let id = wait(&rx, |e| match e {
        HostEvent::Disconnected(id) => Some(id),
        _ => None,
    });
    assert_eq!(id, s.id);
}
