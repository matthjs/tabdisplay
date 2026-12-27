//! Scheduling hints for threads and sockets that carry live video. All of them
//! are best effort: everything still works if the system refuses.

use std::io::{self, Read};
use std::net::TcpStream;

/// Runs the calling thread ahead of ordinary work, on a fast core.
pub fn raise_thread() {
    #[cfg(target_os = "macos")]
    {
        const QOS_CLASS_USER_INTERACTIVE: u32 = 0x21;
        unsafe extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, relative: i32) -> i32;
        }
        unsafe { pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0) };
    }
}

/// Marks a connection as interactive video, so Wi-Fi sends it ahead of bulk
/// traffic.
pub fn raise_socket(s: &TcpStream) {
    let _ = socket2::SockRef::from(s).set_tos_v4(0xA0);
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        const SOL_SOCKET: i32 = 0xFFFF;
        const SO_NET_SERVICE_TYPE: i32 = 0x1116;
        const NET_SERVICE_TYPE_VI: i32 = 3;
        unsafe extern "C" {
            fn setsockopt(fd: i32, level: i32, name: i32, value: *const i32, len: u32) -> i32;
        }
        unsafe { setsockopt(s.as_raw_fd(), SOL_SOCKET, SO_NET_SERVICE_TYPE, &NET_SERVICE_TYPE_VI, 4) };
    }
}

/// Reads a connection, confirming everything at once if it runs through adb.
///
/// adb holds a small message back until the previous one is confirmed, and
/// Linux delays confirmations by up to 40 ms in case it can combine them.
/// Together they make a moving pointer stutter whenever no video is flowing.
pub struct Prompt {
    pub socket: TcpStream,
    pub usb: bool,
}

impl Read for Prompt {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.socket.read(buf)?;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        if self.usb {
            use std::os::fd::AsRawFd;
            const IPPROTO_TCP: i32 = 6;
            const TCP_QUICKACK: i32 = 12;
            unsafe extern "C" {
                fn setsockopt(fd: i32, level: i32, name: i32, value: *const i32, len: u32) -> i32;
            }
            // Linux forgets this setting again, so it needs repeating.
            unsafe { setsockopt(self.socket.as_raw_fd(), IPPROTO_TCP, TCP_QUICKACK, &1, 4) };
        }
        Ok(n)
    }
}
