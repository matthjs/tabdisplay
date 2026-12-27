//! Wire format: a fixed 24-byte little-endian header followed by a payload.
//!
//! | offset | size | field                                   |
//! |--------|------|-----------------------------------------|
//! | 0      | 1    | message kind                            |
//! | 1      | 1    | flags                                   |
//! | 2      | 2    | reserved (zero)                         |
//! | 4      | 4    | payload length                          |
//! | 8      | 8    | sequence number                         |
//! | 16     | 8    | timestamp, microseconds, sender's clock |

use std::io::{self, Read, Write};

pub const VERSION: u16 = 1;
pub const HEADER_LEN: usize = 24;
pub const TOKEN_LEN: usize = 32;
/// Upper bound for one encoded frame.
pub const MAX_VIDEO: usize = 16 * 1024 * 1024;
/// Upper bound for every other message, so a bad peer can't make us allocate.
pub const MAX_CONTROL: usize = 64 * 1024;
pub const FLAG_KEYFRAME: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Hello = 1,
    Welcome = 2,
    Reject = 3,
    Display = 4,
    Config = 5,
    Video = 6,
    Decoded = 7,
    Rendered = 8,
    KeyframeRequest = 9,
    Ping = 10,
    Pong = 11,
    Settings = 12,
    Stats = 13,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Self> {
        use Kind::*;
        Some(match v {
            1 => Hello,
            2 => Welcome,
            3 => Reject,
            4 => Display,
            5 => Config,
            6 => Video,
            7 => Decoded,
            8 => Rendered,
            9 => KeyframeRequest,
            10 => Ping,
            11 => Pong,
            12 => Settings,
            13 => Stats,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub kind: Kind,
    pub flags: u8,
    pub len: u32,
    pub seq: u64,
    pub time_us: u64,
}

impl Header {
    pub fn new(kind: Kind) -> Self {
        Self { kind, flags: 0, len: 0, seq: 0, time_us: 0 }
    }

    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0] = self.kind as u8;
        b[1] = self.flags;
        b[4..8].copy_from_slice(&self.len.to_le_bytes());
        b[8..16].copy_from_slice(&self.seq.to_le_bytes());
        b[16..24].copy_from_slice(&self.time_us.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8; HEADER_LEN]) -> io::Result<Self> {
        let kind = Kind::from_u8(b[0]).ok_or_else(|| bad("unknown message kind"))?;
        let len = u32::from_le_bytes(b[4..8].try_into().unwrap());
        let limit = if kind == Kind::Video { MAX_VIDEO } else { MAX_CONTROL };
        if len as usize > limit {
            return Err(bad("message too large"));
        }
        Ok(Self {
            kind,
            flags: b[1],
            len,
            seq: u64::from_le_bytes(b[8..16].try_into().unwrap()),
            time_us: u64::from_le_bytes(b[16..24].try_into().unwrap()),
        })
    }

    pub fn read(r: &mut impl Read) -> io::Result<Self> {
        let mut b = [0u8; HEADER_LEN];
        r.read_exact(&mut b)?;
        Self::decode(&b)
    }
}

/// Writes a header and payload, filling in the header's length.
pub fn write_message(w: &mut impl Write, mut header: Header, payload: &[u8]) -> io::Result<()> {
    header.len = u32::try_from(payload.len()).map_err(|_| bad("message too large"))?;
    // One write for small messages, so they leave in one packet.
    if payload.len() <= MAX_CONTROL {
        let mut b = Vec::with_capacity(HEADER_LEN + payload.len());
        b.extend_from_slice(&header.encode());
        b.extend_from_slice(payload);
        w.write_all(&b)
    } else {
        w.write_all(&header.encode())?;
        w.write_all(payload)
    }
}

pub fn read_payload(r: &mut impl Read, header: &Header) -> io::Result<Vec<u8>> {
    let mut b = vec![0u8; header.len as usize];
    r.read_exact(&mut b)?;
    Ok(b)
}

pub fn bad(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// The tablet's drawable area, in its current orientation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub refresh_hz: u32,
}

impl DisplayInfo {
    pub const LEN: usize = 16;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        for (i, v) in [self.width, self.height, self.dpi, self.refresh_hz].iter().enumerate() {
            b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    pub fn decode(b: &[u8]) -> io::Result<Self> {
        if b.len() < Self::LEN {
            return Err(bad("short display info"));
        }
        let f = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        let d = Self { width: f(0), height: f(1), dpi: f(2), refresh_hz: f(3) };
        let side = 320..=4096;
        if !side.contains(&d.width) || !side.contains(&d.height) || !(24..=240).contains(&d.refresh_hz) {
            return Err(bad("implausible display info"));
        }
        Ok(d)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub version: u16,
    pub token: [u8; TOKEN_LEN],
    pub display: DisplayInfo,
}

impl Hello {
    pub const LEN: usize = 2 + TOKEN_LEN + DisplayInfo::LEN;

    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(Self::LEN);
        b.extend_from_slice(&self.version.to_le_bytes());
        b.extend_from_slice(&self.token);
        b.extend_from_slice(&self.display.encode());
        b
    }

    pub fn decode(b: &[u8]) -> io::Result<Self> {
        if b.len() < Self::LEN {
            return Err(bad("short hello"));
        }
        Ok(Self {
            version: u16::from_le_bytes([b[0], b[1]]),
            token: b[2..2 + TOKEN_LEN].try_into().unwrap(),
            display: DisplayInfo::decode(&b[2 + TOKEN_LEN..])?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RejectReason {
    Version = 1,
    Token = 2,
}

/// Video stream parameters. `parameter_sets` is Annex B VPS/SPS/PPS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub parameter_sets: Vec<u8>,
}

impl StreamConfig {
    pub fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(12 + self.parameter_sets.len());
        for v in [self.width, self.height, self.fps] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&self.parameter_sets);
        b
    }

    pub fn decode(b: &[u8]) -> io::Result<Self> {
        if b.len() < 12 {
            return Err(bad("short stream config"));
        }
        let f = |i: usize| u32::from_le_bytes(b[i * 4..i * 4 + 4].try_into().unwrap());
        Ok(Self { width: f(0), height: f(1), fps: f(2), parameter_sets: b[12..].to_vec() })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Orientation {
    #[default]
    Auto = 0,
    Landscape = 1,
    Portrait = 2,
}

/// Settings chosen on the desktop that the tablet applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientSettings {
    pub overlay: bool,
    pub orientation: Orientation,
}

impl ClientSettings {
    pub fn encode(&self) -> [u8; 2] {
        [self.overlay as u8, self.orientation as u8]
    }

    pub fn decode(b: &[u8]) -> io::Result<Self> {
        if b.len() < 2 {
            return Err(bad("short settings"));
        }
        Ok(Self {
            overlay: b[0] != 0,
            orientation: match b[1] {
                1 => Orientation::Landscape,
                2 => Orientation::Portrait,
                _ => Orientation::Auto,
            },
        })
    }
}

/// Replaces the 4-byte NAL lengths VideoToolbox emits with Annex B start codes,
/// in place. Fails without panicking if the lengths don't add up.
pub fn length_prefixed_to_annex_b(data: &mut [u8]) -> io::Result<()> {
    let mut i = 0;
    while i < data.len() {
        let rest = data.len() - i;
        if rest < 4 {
            return Err(bad("truncated NAL length"));
        }
        let n = u32::from_be_bytes(data[i..i + 4].try_into().unwrap()) as usize;
        if n == 0 || n > rest - 4 {
            return Err(bad("NAL length out of range"));
        }
        data[i..i + 4].copy_from_slice(&[0, 0, 0, 1]);
        i += 4 + n;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_round_trip() {
        let h = Header { kind: Kind::Video, flags: FLAG_KEYFRAME, len: 1234, seq: u64::MAX - 1, time_us: 99 };
        assert_eq!(Header::decode(&h.encode()).unwrap(), h);
    }

    #[test]
    fn rejects_unknown_kind_and_oversized_messages() {
        let mut b = Header::new(Kind::Ping).encode();
        b[0] = 200;
        assert!(Header::decode(&b).is_err());
        let mut h = Header::new(Kind::Hello);
        h.len = MAX_CONTROL as u32 + 1;
        assert!(Header::decode(&h.encode()).is_err());
        h.kind = Kind::Video;
        assert!(Header::decode(&h.encode()).is_ok());
        h.len = MAX_VIDEO as u32 + 1;
        assert!(Header::decode(&h.encode()).is_err());
    }

    #[test]
    fn payloads_round_trip() {
        let d = DisplayInfo { width: 2560, height: 1600, dpi: 274, refresh_hz: 120 };
        let h = Hello { version: VERSION, token: [7; TOKEN_LEN], display: d };
        assert_eq!(Hello::decode(&h.encode()).unwrap(), h);
        let c = StreamConfig { width: 1600, height: 2560, fps: 120, parameter_sets: vec![0, 0, 0, 1, 64] };
        assert_eq!(StreamConfig::decode(&c.encode()).unwrap(), c);
        let s = ClientSettings { overlay: true, orientation: Orientation::Portrait };
        assert_eq!(ClientSettings::decode(&s.encode()).unwrap(), s);
    }

    #[test]
    fn rejects_implausible_displays() {
        let ok = DisplayInfo { width: 2560, height: 1600, dpi: 274, refresh_hz: 120 };
        for d in [
            DisplayInfo { width: 0, ..ok },
            DisplayInfo { height: 100_000, ..ok },
            DisplayInfo { refresh_hz: 0, ..ok },
        ] {
            assert!(DisplayInfo::decode(&d.encode()).is_err());
        }
        assert!(DisplayInfo::decode(&[0; 3]).is_err());
    }

    #[test]
    fn annex_b_conversion() {
        let mut d = vec![0, 0, 0, 2, 0xAA, 0xBB, 0, 0, 0, 1, 0xCC];
        length_prefixed_to_annex_b(&mut d).unwrap();
        assert_eq!(d, [0, 0, 0, 1, 0xAA, 0xBB, 0, 0, 0, 1, 0xCC]);
        assert!(length_prefixed_to_annex_b(&mut [0, 0, 0, 9, 1]).is_err());
        assert!(length_prefixed_to_annex_b(&mut [0xFF, 0xFF, 0xFF, 0xFF, 1]).is_err());
        assert!(length_prefixed_to_annex_b(&mut [0, 0, 1]).is_err());
    }
}
