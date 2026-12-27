//! Everything TabDisplay's desktop and tablet sides share: the wire protocol,
//! encryption, the host and client ends of a session, flow control and statistics.
//!
//! This crate never touches raw frames. Platform layers capture, encode and
//! decode with the hardware; only compressed video passes through here.

pub mod client;
pub mod flow;
pub mod host;
pub mod input;
pub mod priority;
pub mod protocol;
pub mod rate;
pub mod secure;
pub mod stats;

/// Port used on the loopback interface at both ends of the USB tunnel.
pub const DEFAULT_PORT: u16 = 27270;

/// Port tablets connect to over the local network.
pub const WIFI_PORT: u16 = 27271;

/// How a tablet reached this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    Usb,
    Wifi,
}

impl std::fmt::Display for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::Usb => "USB",
            Self::Wifi => "Wi-Fi",
        })
    }
}
