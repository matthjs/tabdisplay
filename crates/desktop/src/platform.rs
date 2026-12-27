//! What each operating system has to provide. Adding one means writing this
//! module's `Display`, `Stream` and helper functions for it.

#[cfg(target_os = "macos")]
#[path = "platform_macos.rs"]
mod imp;

#[cfg(not(target_os = "macos"))]
compile_error!("TabDisplay only supports macOS so far; Windows and Linux are planned.");

pub use imp::*;

pub struct StreamParams {
    pub display: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    /// Report the mouse pointer separately and leave it out of the video.
    pub separate_pointer: bool,
}
