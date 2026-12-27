//! JNI bindings for `Native.kt`. Handles are keys into a table rather than
//! pointers, so a stale handle is an error instead of a crash.

use jni::objects::{JByteArray, JByteBuffer, JClass, JLongArray, JString};
use jni::sys::{jboolean, jbyteArray, jint, jlong};
use jni::JNIEnv;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use tabdisplay_core::client::{Client, ConnectError, Incoming};
use tabdisplay_core::protocol::{DisplayInfo, Kind};
use tabdisplay_core::secure::Token;

struct Entry {
    client: Arc<Client>,
    /// Payload of the last non-video message, until Kotlin collects it.
    bytes: Mutex<Vec<u8>>,
}

fn table() -> &'static Mutex<HashMap<i64, Arc<Entry>>> {
    static T: OnceLock<Mutex<HashMap<i64, Arc<Entry>>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

fn entry(handle: jlong) -> Option<Arc<Entry>> {
    table().lock().unwrap().get(&handle).cloned()
}

fn info(w: jint, h: jint, dpi: jint, hz: jint) -> DisplayInfo {
    DisplayInfo { width: w as u32, height: h as u32, dpi: dpi as u32, refresh_hz: hz as u32 }
}

/// Returns a handle, 0 if the desktop is unreachable, or minus the reason
/// for a rejection.
#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_connect(
    mut env: JNIEnv, _: JClass, host: JString, port: jint, token: JByteArray, w: jint, h: jint, dpi: jint, hz: jint,
    draws_pointer: jboolean,
) -> jlong {
    static NEXT: AtomicI64 = AtomicI64::new(1);
    let Some(token) = env.convert_byte_array(&token).ok().and_then(|t| Token::try_from(t).ok()) else {
        return 0;
    };
    let host = env.get_string(&host).map(String::from).unwrap_or_default();
    let Ok(ip) = host.parse::<std::net::IpAddr>() else { return 0 };
    match Client::connect((ip, port as u16).into(), &token, info(w, h, dpi, hz), draws_pointer != 0) {
        Ok(client) => {
            let handle = NEXT.fetch_add(1, Ordering::Relaxed);
            table().lock().unwrap().insert(handle, Arc::new(Entry { client, bytes: Mutex::default() }));
            handle
        }
        Err(ConnectError::Rejected(reason)) => -(reason.max(1) as jlong),
        Err(ConnectError::Io(_)) => 0,
    }
}

/// Waits for the next message and returns its kind, or -1 once the connection
/// is over. `meta` receives: video → sequence, length; config → width, height,
/// frame rate; settings → overlay, orientation, touch; pointer → state, x and y
/// in millionths, timestamp; pointer image → width, height, hot spot.
#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_next(
    env: JNIEnv, _: JClass, handle: jlong, meta: JLongArray,
) -> jint {
    let Some(e) = entry(handle) else { return -1 };
    let (kind, m, bytes) = match e.client.next() {
        Ok(Incoming::Video(h)) => (Kind::Video, [h.seq as i64, h.len as i64, 0, 0], None),
        Ok(Incoming::Config(c)) => {
            (Kind::Config, [c.width as i64, c.height as i64, c.fps as i64, 0], Some(c.parameter_sets))
        }
        Ok(Incoming::Settings(s)) => (Kind::Settings, [s.overlay as i64, s.orientation as i64, s.touch as i64, 0], None),
        Ok(Incoming::Stats(s)) => (Kind::Stats, [0; 4], Some(s.into_bytes())),
        Ok(Incoming::Pointer(p)) => {
            let place = |v: f32| (v * 1e6) as i64;
            (Kind::Pointer, [p.state as i64, place(p.x), place(p.y), p.time_us as i64], None)
        }
        Ok(Incoming::PointerImage(i)) => {
            (Kind::PointerImage, [i.width as i64, i.height as i64, i.hot_x as i64, i.hot_y as i64], Some(i.rgba))
        }
        Err(_) => return -1,
    };
    if let Some(b) = bytes {
        *e.bytes.lock().unwrap() = b;
    }
    if env.set_long_array_region(&meta, 0, &m).is_err() {
        return -1;
    }
    kind as jint
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_takeBytes(env: JNIEnv, _: JClass, handle: jlong) -> jbyteArray {
    let bytes = entry(handle).map(|e| std::mem::take(&mut *e.bytes.lock().unwrap())).unwrap_or_default();
    env.byte_array_from_slice(&bytes).map_or(std::ptr::null_mut(), |a| a.into_raw())
}

/// Reads the announced frame into the decoder's direct buffer. False means
/// the connection is broken.
#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_readVideo(
    env: JNIEnv, _: JClass, handle: jlong, buffer: JByteBuffer, len: jint,
) -> bool {
    let Some(e) = entry(handle) else { return false };
    let (Ok(p), Ok(cap)) = (env.get_direct_buffer_address(&buffer), env.get_direct_buffer_capacity(&buffer)) else {
        return false;
    };
    if len < 0 || len as usize > cap {
        return false;
    }
    // The decoder lends us this buffer until it is queued, after this returns.
    let into = unsafe { std::slice::from_raw_parts_mut(p, len as usize) };
    e.client.read_video(into).is_ok()
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_skipVideo(_: JNIEnv, _: JClass, handle: jlong, len: jint) -> bool {
    entry(handle).is_some_and(|e| e.client.skip_video(len.max(0) as usize).is_ok())
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_sendDisplay(
    _: JNIEnv, _: JClass, handle: jlong, w: jint, h: jint, dpi: jint, hz: jint,
) {
    if let Some(e) = entry(handle) {
        let _ = e.client.send_display(info(w, h, dpi, hz));
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_decoded(_: JNIEnv, _: JClass, handle: jlong, seq: jlong, us: jlong) {
    if let Some(e) = entry(handle) {
        let _ = e.client.decoded(seq as u64, us.max(0) as u64);
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_rendered(_: JNIEnv, _: JClass, handle: jlong, seq: jlong, us: jlong) {
    if let Some(e) = entry(handle) {
        let _ = e.client.rendered(seq as u64, us.max(0) as u64);
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_requestKeyframe(_: JNIEnv, _: JClass, handle: jlong) {
    if let Some(e) = entry(handle) {
        let _ = e.client.request_keyframe();
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_pointerShown(_: JNIEnv, _: JClass, handle: jlong, sent: jlong, us: jlong) {
    if let Some(e) = entry(handle) {
        let _ = e.client.pointer_shown(sent as u64, us.max(0) as u64);
    }
}

/// Sends `len` bytes of input samples from a direct buffer.
#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_input(env: JNIEnv, _: JClass, handle: jlong, buffer: JByteBuffer, len: jint) {
    let (Some(e), Ok(p), Ok(cap)) =
        (entry(handle), env.get_direct_buffer_address(&buffer), env.get_direct_buffer_capacity(&buffer))
    else {
        return;
    };
    // Kotlin fills this buffer on the same thread that calls us.
    let samples = unsafe { std::slice::from_raw_parts(p, cap.min(len.max(0) as usize)) };
    let _ = e.client.input(samples);
}

/// Unblocks `next` and forgets the connection.
#[no_mangle]
pub extern "system" fn Java_io_github_matthjs_tabdisplay_Native_close(_: JNIEnv, _: JClass, handle: jlong) {
    let e = table().lock().unwrap().remove(&handle);
    if let Some(e) = e {
        e.client.close();
    }
}
