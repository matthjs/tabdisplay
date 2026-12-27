//! The tablet end of a session.

use crate::protocol::*;
use crate::secure::{self, SecureReader, SecureWriter, Token};
use std::io::{self, BufReader, Read};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// The USB tunnel can accept a connection after the cable is gone. A computer
/// that is really there answers at once, so give up early and try Wi-Fi.
const USB_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(500);
const PEER_TIMEOUT: Duration = Duration::from_secs(4);
const PING_EVERY: Duration = Duration::from_secs(1);

#[derive(Debug)]
pub enum ConnectError {
    Rejected(u8),
    Io(io::Error),
}

impl From<io::Error> for ConnectError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, PartialEq)]
pub enum Incoming {
    Config(StreamConfig),
    /// The payload follows; call `read_video` before `next` again.
    Video(Header),
    Settings(ClientSettings),
    Stats(String),
}

pub struct Client {
    reader: Mutex<SecureReader<BufReader<TcpStream>>>,
    writer: Mutex<SecureWriter<TcpStream>>,
    socket: TcpStream,
    epoch: Instant,
}

impl Client {
    pub fn connect(addr: SocketAddr, token: &Token, display: DisplayInfo) -> Result<Arc<Self>, ConnectError> {
        let mut s = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(if addr.ip().is_loopback() { USB_HANDSHAKE_TIMEOUT } else { CONNECT_TIMEOUT }))?;
        s.set_write_timeout(Some(PEER_TIMEOUT))?;
        crate::priority::raise_socket(&s);
        let keys = secure::connect(&mut s, token)?.map_err(ConnectError::Rejected)?;
        let mut writer = keys.writer(s.try_clone()?);
        let mut reader = keys.reader(BufReader::with_capacity(256 * 1024, s.try_clone()?));
        writer.send(Header::new(Kind::Hello), &display.encode())?;
        if Header::read(&mut reader)?.kind != Kind::Welcome {
            return Err(bad("unexpected reply to hello").into());
        }
        s.set_read_timeout(Some(PEER_TIMEOUT))?;
        let client = Arc::new(Self {
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
            socket: s,
            epoch: Instant::now(),
        });
        let weak = Arc::downgrade(&client);
        thread::Builder::new().name("td-ping".into()).spawn(move || {
            while let Some(c) = weak.upgrade() {
                let mut h = Header::new(Kind::Ping);
                h.time_us = c.epoch.elapsed().as_micros() as u64;
                if c.send(h, &[]).is_err() {
                    c.close();
                    return;
                }
                drop(c);
                thread::sleep(PING_EVERY);
            }
        })?;
        Ok(client)
    }

    /// Blocks until something the app must act on arrives.
    pub fn next(&self) -> io::Result<Incoming> {
        let mut r = self.reader.lock().unwrap();
        loop {
            let h = Header::read(&mut *r)?;
            if h.kind == Kind::Video {
                return Ok(Incoming::Video(h));
            }
            let p = read_payload(&mut *r, &h)?;
            match h.kind {
                Kind::Config => return Ok(Incoming::Config(StreamConfig::decode(&p)?)),
                Kind::Settings => return Ok(Incoming::Settings(ClientSettings::decode(&p)?)),
                Kind::Stats => return Ok(Incoming::Stats(String::from_utf8_lossy(&p).into_owned())),
                Kind::Pong => {}
                _ => return Err(bad("unexpected message from desktop")),
            }
        }
    }

    /// Reads a frame straight into the decoder's own input buffer.
    pub fn read_video(&self, into: &mut [u8]) -> io::Result<()> {
        self.reader.lock().unwrap().read_exact(into)
    }

    /// Discards a frame the decoder can't take.
    pub fn skip_video(&self, len: usize) -> io::Result<()> {
        let mut r = self.reader.lock().unwrap();
        let n = io::copy(&mut (&mut *r).take(len as u64), &mut io::sink())?;
        if n == len as u64 { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
    }

    pub fn send_display(&self, d: DisplayInfo) -> io::Result<()> {
        self.send(Header::new(Kind::Display), &d.encode())
    }

    pub fn decoded(&self, seq: u64, took_us: u64) -> io::Result<()> {
        self.send(Header { seq, time_us: took_us, ..Header::new(Kind::Decoded) }, &[])
    }

    /// `ago_us` is how long ago the frame reached the screen.
    pub fn rendered(&self, seq: u64, ago_us: u64) -> io::Result<()> {
        self.send(Header { seq, time_us: ago_us, ..Header::new(Kind::Rendered) }, &[])
    }

    /// Sends touches and pen readings, already in the wire format of
    /// `input::Sample`.
    pub fn input(&self, samples: &[u8]) -> io::Result<()> {
        self.send(Header::new(Kind::Input), samples)
    }

    pub fn request_keyframe(&self) -> io::Result<()> {
        self.send(Header::new(Kind::KeyframeRequest), &[])
    }

    pub fn close(&self) {
        let _ = self.socket.shutdown(Shutdown::Both);
    }

    fn send(&self, h: Header, payload: &[u8]) -> io::Result<()> {
        self.writer.lock().unwrap().send(h, payload)
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.close();
    }
}
