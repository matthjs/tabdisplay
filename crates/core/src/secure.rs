//! The encrypted channel under every session, over USB and Wi-Fi alike.
//!
//! Pairing gives both sides the same 32-byte secret (the token), handed over
//! through `adb` while the tablet is plugged in. Each connection then runs the
//! Noise `NNpsk0` handshake with it: only holders of the token can connect,
//! the token itself is never sent, and recordings can't be decrypted later.
//!
//! On the wire: a clear-text preface with the protocol version, the handshake,
//! then records of a 2-byte length and up to 65535 bytes of ciphertext.

use crate::protocol::{bad, Header, HEADER_LEN, TOKEN_LEN, VERSION};
use sha2::{Digest, Sha256};
use snow::{Builder, HandshakeState, StatelessTransportState};
use std::io::{self, Read, Write};
use std::sync::Arc;

pub type Token = [u8; TOKEN_LEN];

const PATTERN: &str = "Noise_NNpsk0_25519_AESGCM_SHA256";
const MAGIC: &[u8; 4] = b"TDSP";
const TAG: usize = 16;
const MAX_RECORD: usize = 65535;
const MAX_PLAIN: usize = MAX_RECORD - TAG;
const OK: u8 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RejectReason {
    Version = 1,
    Token = 2,
}

/// Names a computer on the network without revealing anything about its token.
pub fn public_id(token: &Token) -> String {
    let mut h = Sha256::new();
    h.update(b"tabdisplay-id");
    h.update(token);
    h.finalize()[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn builder(token: &Token) -> io::Result<Builder<'_>> {
    static PROLOGUE: [u8; 6] = {
        let v = VERSION.to_le_bytes();
        [MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], v[0], v[1]]
    };
    Builder::new(PATTERN.parse().map_err(noise)?).prologue(&PROLOGUE).and_then(|b| b.psk(0, token)).map_err(noise)
}

fn noise(e: snow::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, e.to_string())
}

fn read_short(r: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut n = [0; 2];
    r.read_exact(&mut n)?;
    let n = u16::from_le_bytes(n) as usize;
    if n > 256 {
        return Err(bad("oversized handshake"));
    }
    let mut b = vec![0; n];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn step(h: &mut HandshakeState) -> io::Result<Vec<u8>> {
    let mut b = vec![0; 256];
    let n = h.write_message(&[], &mut b[2..]).map_err(noise)?;
    b[..2].copy_from_slice(&(n as u16).to_le_bytes());
    b.truncate(n + 2);
    Ok(b)
}

/// The tablet's half. `Ok(Err(reason))` means the computer said no.
pub fn connect<S: Read + Write>(s: &mut S, token: &Token) -> io::Result<Result<Keys, u8>> {
    let mut h = builder(token)?.build_initiator().map_err(noise)?;
    let mut first = MAGIC.to_vec();
    first.extend_from_slice(&VERSION.to_le_bytes());
    first.extend(step(&mut h)?);
    s.write_all(&first)?;
    let mut status = [0];
    s.read_exact(&mut status)?;
    if status[0] != OK {
        return Ok(Err(status[0]));
    }
    h.read_message(&read_short(s)?, &mut [0; 256]).map_err(noise)?;
    Keys::new(h).map(Ok)
}

/// The computer's half. The peer is only proven live once a first record from
/// it decrypts, because a recorded handshake could be replayed up to here.
pub fn accept<S: Read + Write>(s: &mut S, token: &Token) -> io::Result<Keys> {
    let mut preface = [0; 6];
    s.read_exact(&mut preface)?;
    if &preface[..4] != MAGIC {
        return Err(bad("not a TabDisplay tablet"));
    }
    let hello = read_short(s)?;
    if preface[4..] != VERSION.to_le_bytes() {
        s.write_all(&[RejectReason::Version as u8])?;
        return Err(bad("different protocol version"));
    }
    let mut h = builder(token)?.build_responder().map_err(noise)?;
    if h.read_message(&hello, &mut [0; 256]).is_err() {
        s.write_all(&[RejectReason::Token as u8])?;
        return Err(bad("tablet isn't paired"));
    }
    let mut reply = vec![OK];
    reply.extend(step(&mut h)?);
    s.write_all(&reply)?;
    Keys::new(h)
}

/// Session keys, shared by the reading and writing threads.
#[derive(Clone)]
pub struct Keys(Arc<StatelessTransportState>);

impl Keys {
    fn new(h: HandshakeState) -> io::Result<Self> {
        Ok(Self(Arc::new(h.into_stateless_transport_mode().map_err(noise)?)))
    }

    pub fn writer<W: Write>(&self, inner: W) -> SecureWriter<W> {
        SecureWriter { inner, keys: self.clone(), nonce: 0, plain: Vec::new(), out: Vec::new() }
    }

    pub fn reader<R: Read>(&self, inner: R) -> SecureReader<R> {
        SecureReader { inner, keys: self.clone(), nonce: 0, record: Vec::new(), plain: vec![0; MAX_RECORD], at: 0, end: 0 }
    }
}

pub struct SecureWriter<W> {
    inner: W,
    keys: Keys,
    nonce: u64,
    plain: Vec<u8>,
    out: Vec<u8>,
}

impl<W: Write> SecureWriter<W> {
    /// Sends one message, filling in the header's length.
    pub fn send(&mut self, mut header: Header, payload: &[u8]) -> io::Result<()> {
        header.len = u32::try_from(payload.len()).map_err(|_| bad("message too large"))?;
        let (head, rest) = payload.split_at(payload.len().min(MAX_PLAIN - HEADER_LEN));
        self.plain.clear();
        self.plain.extend_from_slice(&header.encode());
        self.plain.extend_from_slice(head);
        self.out.clear();
        let plain = std::mem::take(&mut self.plain);
        self.seal(&plain)?;
        self.plain = plain;
        for chunk in rest.chunks(MAX_PLAIN) {
            self.seal(chunk)?;
        }
        // One write, so the network sees whole frames.
        self.inner.write_all(&self.out)
    }

    fn seal(&mut self, plain: &[u8]) -> io::Result<()> {
        let at = self.out.len();
        self.out.resize(at + 2 + plain.len() + TAG, 0);
        let n = self.keys.0.write_message(self.nonce, plain, &mut self.out[at + 2..]).map_err(noise)?;
        self.nonce += 1;
        self.out[at..at + 2].copy_from_slice(&(n as u16).to_le_bytes());
        Ok(())
    }
}

/// Decrypts records and presents their contents as a plain byte stream.
pub struct SecureReader<R> {
    inner: R,
    keys: Keys,
    nonce: u64,
    record: Vec<u8>,
    plain: Vec<u8>,
    at: usize,
    end: usize,
}

impl<R: Read> Read for SecureReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.at == self.end {
            let mut n = [0; 2];
            self.inner.read_exact(&mut n)?;
            let n = u16::from_le_bytes(n) as usize;
            if n < TAG {
                return Err(bad("short record"));
            }
            self.record.resize(n, 0);
            self.inner.read_exact(&mut self.record)?;
            let direct = out.len() >= n;
            let into = if direct { &mut *out } else { &mut self.plain[..] };
            let len = self.keys.0.read_message(self.nonce, &self.record, into).map_err(noise)?;
            self.nonce += 1;
            if direct && len > 0 {
                return Ok(len);
            }
            (self.at, self.end) = (0, if direct { 0 } else { len });
        }
        let n = out.len().min(self.end - self.at);
        out[..n].copy_from_slice(&self.plain[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Kind;
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    fn keys() -> (Keys, Keys) {
        let (mut a, mut b) = pair();
        let host = thread::spawn(move || accept(&mut b, &[5; 32]).unwrap());
        (connect(&mut a, &[5; 32]).unwrap().unwrap(), host.join().unwrap())
    }

    #[test]
    fn messages_of_every_awkward_size_survive() {
        let (a, b) = keys();
        let sizes = [0, 1, MAX_PLAIN - HEADER_LEN, MAX_PLAIN - HEADER_LEN + 1, MAX_PLAIN * 2, 700_001];
        let mut wire = Vec::new();
        let mut w = a.writer(&mut wire);
        for (i, &n) in sizes.iter().enumerate() {
            w.send(Header { seq: i as u64, ..Header::new(Kind::Video) }, &vec![i as u8 + 1; n]).unwrap();
        }
        let mut r = b.reader(&wire[..]);
        for (i, &n) in sizes.iter().enumerate() {
            let h = Header::read(&mut r).unwrap();
            assert_eq!((h.seq, h.len as usize), (i as u64, n));
            let mut got = vec![0; n];
            r.read_exact(&mut got).unwrap();
            assert!(got.iter().all(|&x| x == i as u8 + 1));
        }
    }

    #[test]
    fn altered_replayed_and_readable_data_is_impossible() {
        let (a, b) = keys();
        let mut wire = Vec::new();
        a.writer(&mut wire).send(Header::new(Kind::Stats), b"private words").unwrap();
        assert!(!wire.windows(7).any(|w| w == b"private"));
        let mut twice = wire.clone();
        twice.extend_from_slice(&wire);
        let mut r = b.reader(&twice[..]);
        Header::read(&mut r).unwrap();
        r.read_exact(&mut [0; 13]).unwrap();
        assert!(Header::read(&mut r).is_err(), "a replayed record must fail");
        let mut bad = wire;
        *bad.last_mut().unwrap() ^= 1;
        assert!(Header::read(&mut b.reader(&bad[..])).is_err());
    }

    #[test]
    fn wrong_token_is_refused() {
        let (mut a, mut b) = pair();
        let host = thread::spawn(move || accept(&mut b, &[1; 32]).is_err());
        assert_eq!(connect(&mut a, &[2; 32]).unwrap().err(), Some(RejectReason::Token as u8));
        assert!(host.join().unwrap());
    }

    #[test]
    fn different_version_is_explained() {
        let (mut a, mut b) = pair();
        let host = thread::spawn(move || accept(&mut b, &[1; 32]).is_err());
        a.write_all(&[b"TDSP".as_slice(), &(VERSION + 1).to_le_bytes(), &[1, 0, 9]].concat()).unwrap();
        let mut status = [0];
        a.read_exact(&mut status).unwrap();
        assert_eq!(status[0], RejectReason::Version as u8);
        assert!(host.join().unwrap());
    }

    #[test]
    fn id_is_stable_and_does_not_contain_the_token() {
        assert_eq!(public_id(&[0xAB; 32]), public_id(&[0xAB; 32]));
        assert_ne!(public_id(&[0xAB; 32]), public_id(&[0xAC; 32]));
        assert_eq!(public_id(&[0xAB; 32]).len(), 16);
        assert!(!public_id(&[0xAB; 32]).contains("abab"));
    }
}
