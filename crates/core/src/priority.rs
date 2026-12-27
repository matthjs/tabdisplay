//! Scheduling hints for threads and sockets that carry live video. All of them
//! are best effort: everything still works if the system refuses.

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
