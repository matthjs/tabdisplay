//! Everything TabDisplay's desktop and tablet sides share: the wire protocol,
//! the host and client ends of a session, flow control and statistics.
//!
//! This crate never touches raw frames. Platform layers capture, encode and
//! decode with the hardware; only compressed video passes through here.

pub mod client;
pub mod flow;
pub mod host;
pub mod protocol;
pub mod stats;

/// Port used on the loopback interface at both ends of the USB tunnel.
pub const DEFAULT_PORT: u16 = 27270;
