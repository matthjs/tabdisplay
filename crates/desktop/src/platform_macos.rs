//! Safe wrappers around the Swift layer in native/macos.

use super::StreamParams;
use std::ffi::c_void;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tabdisplay_core::host::Session;
use tabdisplay_core::protocol::{length_prefixed_to_annex_b, StreamConfig};

type Ptr = *mut c_void;

unsafe extern "C" {
    fn td_display_create(width_mm: f64, height_mm: f64) -> Ptr;
    fn td_display_configure(d: Ptr, px_w: u32, px_h: u32, pt_w: u32, pt_h: u32, hz: f64) -> u32;
    fn td_display_destroy(d: Ptr);
    fn td_main_display(w: *mut u32, h: *mut u32) -> u32;
    fn td_screen_permission(ask: bool) -> bool;
    fn td_open_screen_settings();
    #[allow(clippy::too_many_arguments)]
    fn td_stream_start(
        display: u32,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        context: Ptr,
        begin: extern "C" fn(Ptr, bool) -> bool,
        skipped: extern "C" fn(Ptr),
        packet: extern "C" fn(Ptr, *const u8, isize, bool, u64, *const u8, isize),
        failed: extern "C" fn(Ptr, i32),
        error: *mut i32,
    ) -> Ptr;
    fn td_stream_slot_free(s: Ptr);
    fn td_stream_keyframe(s: Ptr);
    fn td_stream_stop(s: Ptr);
}

pub fn screen_permission(ask: bool) -> bool {
    unsafe { td_screen_permission(ask) }
}

pub fn open_screen_settings() {
    unsafe { td_open_screen_settings() }
}

/// (ID, width, height) of the main display, in pixels.
pub fn main_display() -> (u32, u32, u32) {
    let (mut w, mut h) = (0, 0);
    let id = unsafe { td_main_display(&mut w, &mut h) };
    (id, w, h)
}

/// A virtual monitor. Dropping it removes it from the desktop.
pub struct Display(Ptr);

// Only the controller thread uses it, and the Swift object isn't thread-bound.
unsafe impl Send for Display {}

impl Display {
    pub fn new(width_mm: f64, height_mm: f64) -> Option<Self> {
        let p = unsafe { td_display_create(width_mm, height_mm) };
        (!p.is_null()).then_some(Self(p))
    }

    pub fn configure(&mut self, px: (u32, u32), pt: (u32, u32), hz: u32) -> Option<u32> {
        let id = unsafe { td_display_configure(self.0, px.0, px.1, pt.0, pt.1, hz as f64) };
        (id != 0).then_some(id)
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        unsafe { td_display_destroy(self.0) }
    }
}

struct Context {
    session: Arc<Session>,
    announced: AtomicBool,
    width: u32,
    height: u32,
    fps: u32,
    failed: Box<dyn Fn(i32) + Send + Sync>,
}

/// A running capture-and-encode pipeline feeding one session.
pub struct Stream {
    raw: Ptr,
    context: *mut Context,
}

// The Swift side moves every call onto its own queue.
unsafe impl Send for Stream {}
unsafe impl Sync for Stream {}

impl Stream {
    pub fn start(p: &StreamParams, session: Arc<Session>, failed: impl Fn(i32) + Send + Sync + 'static) -> Result<Self, i32> {
        let context = Box::into_raw(Box::new(Context {
            session,
            announced: AtomicBool::new(false),
            width: p.width,
            height: p.height,
            fps: p.fps,
            failed: Box::new(failed),
        }));
        let mut error = 0;
        let raw = unsafe {
            td_stream_start(
                p.display, p.width, p.height, p.fps, p.bitrate, context.cast(),
                on_begin, on_skipped, on_packet, on_failed, &mut error,
            )
        };
        if raw.is_null() {
            // Swift has already stopped, so nothing can use the context now.
            drop(unsafe { Box::from_raw(context) });
            return Err(error);
        }
        Ok(Self { raw, context })
    }

    pub fn slot_free(&self) {
        unsafe { td_stream_slot_free(self.raw) }
    }

    pub fn keyframe(&self) {
        unsafe { td_stream_keyframe(self.raw) }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        // No callback runs after stop returns, so the context can go.
        unsafe {
            td_stream_stop(self.raw);
            drop(Box::from_raw(self.context));
        }
    }
}

/// Runs a callback, keeping any panic from unwinding into Swift.
fn with<T>(p: Ptr, fallback: T, f: impl FnOnce(&Context) -> T) -> T {
    let c = unsafe { &*p.cast::<Context>() };
    catch_unwind(AssertUnwindSafe(|| f(c))).unwrap_or(fallback)
}

extern "C" fn on_begin(p: Ptr, retry: bool) -> bool {
    with(p, false, |c| c.session.begin_frame(retry))
}

extern "C" fn on_skipped(p: Ptr) {
    with(p, (), |c| c.session.frame_skipped())
}

extern "C" fn on_failed(p: Ptr, code: i32) {
    with(p, (), |c| (c.failed)(code))
}

extern "C" fn on_packet(p: Ptr, data: *const u8, len: isize, key: bool, age_us: u64, sets: *const u8, sets_len: isize) {
    with(p, (), |c| {
        let bytes = |p: *const u8, n: isize| {
            if p.is_null() || n <= 0 { &[][..] } else { unsafe { std::slice::from_raw_parts(p, n as usize) } }
        };
        let (data, sets) = (bytes(data, len), bytes(sets, sets_len));
        if data.is_empty() {
            return c.session.frame_dropped();
        }
        if key && !c.announced.swap(true, Ordering::AcqRel) {
            c.session.send_config(&StreamConfig {
                width: c.width,
                height: c.height,
                fps: c.fps,
                parameter_sets: sets.to_vec(),
            });
        }
        let mut frame = Vec::with_capacity(sets.len() + data.len());
        frame.extend_from_slice(sets);
        frame.extend_from_slice(data);
        if !c.announced.load(Ordering::Acquire) || length_prefixed_to_annex_b(&mut frame[sets.len()..]).is_err() {
            return c.session.frame_dropped();
        }
        c.session.send_video(frame, key, age_us);
    })
}
