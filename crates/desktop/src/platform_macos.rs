//! Safe wrappers around the Swift layer in native/macos.

use super::StreamParams;
use std::ffi::{c_char, c_void, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tabdisplay_core::host::Session;
use tabdisplay_core::input::Action;
use tabdisplay_core::protocol::{length_prefixed_to_annex_b, PointerImage, PointerState, StreamConfig};

type Ptr = *mut c_void;

unsafe extern "C" {
    fn td_display_create(width_mm: f64, height_mm: f64) -> Ptr;
    fn td_display_configure(d: Ptr, px_w: u32, px_h: u32, pt_w: u32, pt_h: u32, hz: f64) -> u32;
    fn td_display_destroy(d: Ptr);
    fn td_main_display(w: *mut u32, h: *mut u32) -> u32;
    fn td_screen_permission(ask: bool) -> bool;
    fn td_open_screen_settings();
    fn td_input_permission(ask: bool) -> bool;
    fn td_open_input_settings();
    fn td_display_size(display: u32, w: *mut f32, h: *mut f32);
    #[allow(clippy::too_many_arguments)]
    fn td_input_pointer(
        display: u32,
        kind: i32,
        button: i32,
        x: f32,
        y: f32,
        clicks: i32,
        is_pen: bool,
        pressure: f32,
        tilt_x: f32,
        tilt_y: f32,
    );
    fn td_input_proximity(near: bool, eraser: bool);
    fn td_input_scroll(dx: f32, dy: f32, phase: i32);
    #[allow(clippy::too_many_arguments)]
    fn td_stream_start(
        display: u32,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u32,
        separate_pointer: bool,
        context: Ptr,
        begin: extern "C" fn(Ptr, bool) -> bool,
        skipped: extern "C" fn(Ptr),
        packet: extern "C" fn(Ptr, *const u8, isize, bool, u64, *const u8, isize),
        failed: extern "C" fn(Ptr, i32),
        pointer: extern "C" fn(Ptr, f32, f32, i32),
        pointer_image: extern "C" fn(Ptr, u32, u32, u32, u32, *const u8, isize),
        error: *mut i32,
    ) -> Ptr;
    fn td_stream_slot_free(s: Ptr);
    fn td_stream_set_bitrate(s: Ptr, bitrate: u32);
    fn td_stream_keyframe(s: Ptr);
    fn td_stream_stop(s: Ptr);

    // Bonjour, from libSystem.
    #[allow(clippy::too_many_arguments)]
    fn DNSServiceRegister(
        service: *mut Ptr,
        flags: u32,
        interface: u32,
        name: *const c_char,
        kind: *const c_char,
        domain: *const c_char,
        host: *const c_char,
        port_be: u16,
        txt_len: u16,
        txt: *const u8,
        callback: *const c_void,
        context: Ptr,
    ) -> i32;
    fn DNSServiceRefDeallocate(service: Ptr);
}

/// Announces this computer on the local network until dropped.
pub struct Advert(Ptr);

// The system's DNS-SD client allows use from any one thread at a time.
unsafe impl Send for Advert {}

impl Advert {
    pub fn new(port: u16, id: &str) -> Option<Self> {
        let kind = CString::new("_tabdisplay._tcp").unwrap();
        let entry = format!("id={id}");
        let mut txt = vec![entry.len() as u8];
        txt.extend_from_slice(entry.as_bytes());
        let mut service = std::ptr::null_mut();
        let null = std::ptr::null();
        // No name: the system uses the computer's own and resolves clashes.
        let error = unsafe {
            DNSServiceRegister(
                &mut service, 0, 0, null, kind.as_ptr(), null, null, port.to_be(),
                txt.len() as u16, txt.as_ptr(), std::ptr::null(), std::ptr::null_mut(),
            )
        };
        (error == 0).then_some(Self(service))
    }
}

impl Drop for Advert {
    fn drop(&mut self) {
        unsafe { DNSServiceRefDeallocate(self.0) }
    }
}

pub fn screen_permission(ask: bool) -> bool {
    unsafe { td_screen_permission(ask) }
}

pub fn open_screen_settings() {
    unsafe { td_open_screen_settings() }
}

pub fn input_permission(ask: bool) -> bool {
    unsafe { td_input_permission(ask) }
}

pub fn open_input_settings() {
    unsafe { td_open_input_settings() }
}

/// A display's size in desktop points.
pub fn display_size(display: u32) -> (f32, f32) {
    let (mut w, mut h) = (0.0, 0.0);
    unsafe { td_display_size(display, &mut w, &mut h) };
    (w, h)
}

/// Carries out one action from the tablet.
pub fn perform(display: u32, action: &Action) {
    match *action {
        Action::Pointer { kind, button, x, y, clicks, pen } => {
            let p = pen.unwrap_or_default();
            unsafe {
                td_input_pointer(
                    display, kind as i32, button as i32, x, y, clicks as i32,
                    pen.is_some(), p.pressure, p.tilt_x, p.tilt_y,
                )
            }
        }
        Action::Scroll { dx, dy, phase } => unsafe { td_input_scroll(dx, dy, phase as i32) },
        Action::Proximity { near, eraser } => unsafe { td_input_proximity(near, eraser) },
    }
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
                p.display, p.width, p.height, p.fps, p.bitrate, p.separate_pointer, context.cast(),
                on_begin, on_skipped, on_packet, on_failed, on_pointer, on_pointer_image, &mut error,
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

    pub fn set_bitrate(&self, bitrate: u32) {
        unsafe { td_stream_set_bitrate(self.raw, bitrate) }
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

extern "C" fn on_pointer(p: Ptr, x: f32, y: f32, state: i32) {
    with(p, (), |c| c.session.send_pointer(PointerState::from_u8(state as u8), x, y))
}

extern "C" fn on_pointer_image(p: Ptr, width: u32, height: u32, hot_x: u32, hot_y: u32, rgba: *const u8, len: isize) {
    with(p, (), |c| {
        if !rgba.is_null() && len > 0 {
            let rgba = unsafe { std::slice::from_raw_parts(rgba, len as usize) }.to_vec();
            c.session.send_pointer_image(&PointerImage { width, height, hot_x, hot_y, rgba });
        }
    })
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
