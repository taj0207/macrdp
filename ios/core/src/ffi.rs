//! C API for the Swift app. Header: `ios/core/include/macrdp_mobile.h` (keep in sync).
//!
//! The event callback runs on the session thread; the Swift side hops to the main
//! queue itself. `mrc_close` both disconnects and frees the session.

use std::ffi::{CStr, CString, c_char, c_void};

use ironrdp::input::MouseButton;

use crate::{Config, Event, Input, Offer, Session, Transfer};

pub type EventCallback = extern "C" fn(ctx: *mut c_void, kind: i32, a: u32, b: u32, msg: *const c_char);

pub const EVENT_CONNECTED: i32 = 1;
pub const EVENT_FRAME: i32 = 2;
pub const EVENT_DISCONNECTED: i32 = 3;
pub const EVENT_AUDIO: i32 = 4;
pub const EVENT_CLIPBOARD: i32 = 5;
pub const EVENT_OFFER: i32 = 6;
pub const EVENT_IMAGE: i32 = 7;
pub const EVENT_FILES: i32 = 8;

struct Ctx(*mut c_void);
// SAFETY: the Swift side guarantees ctx stays valid until the DISCONNECTED event and
// is safe to use from any thread (it only dispatches to the main queue).
unsafe impl Send for Ctx {}

unsafe fn str_arg(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

/// # Safety
/// String arguments must be NUL-terminated (or null); `ctx` must outlive the session.
/// `hosts`: one or more addresses of the same Mac, separated by spaces.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mrc_connect(
    hosts: *const c_char,
    port: u16,
    user: *const c_char,
    pass: *const c_char,
    width: u16,
    height: u16,
    known_key: *const c_char,
    cb: EventCallback,
    ctx: *mut c_void,
) -> *mut Session {
    let config = unsafe {
        Config { hosts: str_arg(hosts).split_whitespace().map(str::to_owned).collect(), port, username: str_arg(user), password: str_arg(pass), width, height, known_key: (!known_key.is_null()).then(|| str_arg(known_key)) }
    };
    let ctx = Ctx(ctx);
    let on_event = move |e: Event| {
        let ctx = &ctx;
        match e {
            Event::Connected { width, height, key } => {
                let key = CString::new(key).unwrap_or_default();
                cb(ctx.0, EVENT_CONNECTED, width.into(), height.into(), key.as_ptr());
            }
            Event::Frame => cb(ctx.0, EVENT_FRAME, 0, 0, std::ptr::null()),
            Event::Audio { aac, data } => cb(ctx.0, EVENT_AUDIO, data.len() as u32, aac.into(), data.as_ptr().cast()),
            Event::Clipboard(text) => cb(ctx.0, EVENT_CLIPBOARD, text.len() as u32, 0, text.as_ptr().cast()),
            Event::Offer(offer) => {
                let (kind, kb) = match offer {
                    None => (0, 0),
                    Some(Offer::Image) => (1, 0),
                    Some(Offer::Files { count, bytes }) => (1 + count as u32, u32::try_from(bytes.div_ceil(1000)).unwrap_or(u32::MAX)),
                };
                cb(ctx.0, EVENT_OFFER, kind, kb, std::ptr::null());
            }
            Event::Image(bmp) => cb(ctx.0, EVENT_IMAGE, bmp.len() as u32, 0, bmp.as_ptr().cast()),
            Event::Files(t) => {
                let (percent, state) = match t {
                    Transfer::Percent(p) => (p, 0),
                    Transfer::Done => (100, 1),
                    Transfer::Failed => (0, 2),
                };
                cb(ctx.0, EVENT_FILES, percent, state, std::ptr::null());
            }
            Event::Disconnected { reason, retry } => {
                let msg = CString::new(reason.replace('\0', " ")).unwrap_or_default();
                cb(ctx.0, EVENT_DISCONNECTED, retry.into(), 0, msg.as_ptr());
            }
            Event::KeyChanged(key) => {
                let key = CString::new(key).unwrap_or_default();
                cb(ctx.0, EVENT_DISCONNECTED, 2, 0, key.as_ptr());
            }
        }
    };
    Box::into_raw(Box::new(Session::start(config, Box::new(on_event))))
}

fn with(s: *mut Session, input: Input) {
    // SAFETY: `s` comes from mrc_connect and is not used after mrc_close.
    if let Some(s) = unsafe { s.as_ref() } {
        s.send(input);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn mrc_mouse_move(s: *mut Session, x: u16, y: u16) {
    with(s, Input::MouseMove { x, y });
}

/// `button`: 0 = left, 1 = middle, 2 = right.
#[unsafe(no_mangle)]
pub extern "C" fn mrc_mouse_button(s: *mut Session, button: u8, down: bool) {
    let button = match button {
        1 => MouseButton::Middle,
        2 => MouseButton::Right,
        _ => MouseButton::Left,
    };
    with(s, Input::MouseButton { button, down });
}

#[unsafe(no_mangle)]
pub extern "C" fn mrc_wheel(s: *mut Session, vertical: bool, units: i16) {
    with(s, Input::Wheel { vertical, units });
}

#[unsafe(no_mangle)]
pub extern "C" fn mrc_key(s: *mut Session, scancode: u16, down: bool) {
    with(s, Input::Key { scancode, down });
}

#[unsafe(no_mangle)]
pub extern "C" fn mrc_unicode(s: *mut Session, ch: u32, down: bool) {
    if let Some(ch) = char::from_u32(ch) {
        with(s, Input::Unicode { ch, down });
    }
}

/// # Safety
/// `dir` must be NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mrc_fetch(s: *mut Session, dir: *const c_char) {
    with(s, Input::Fetch(unsafe { str_arg(dir) }.into()));
}

/// # Safety
/// `dir` must be NUL-terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mrc_send_files(s: *mut Session, dir: *const c_char) {
    with(s, Input::Send(unsafe { str_arg(dir) }.into()));
}

/// Copy the current frame into `dst` (RGBA, `w*h*4` bytes). Returns false if `dst`
/// is too small or there is no frame yet; `w`/`h`/`seq` are always filled.
///
/// # Safety
/// `dst` must point to `cap` writable bytes; out-pointers must be valid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mrc_copy_frame(s: *mut Session, dst: *mut u8, cap: usize, w: *mut u16, h: *mut u16, seq: *mut u64) -> bool {
    let Some(s) = (unsafe { s.as_ref() }) else { return false };
    s.with_frame(|f| unsafe {
        (*w, *h, *seq) = (f.width, f.height, f.seq);
        if f.rgba.is_empty() || f.rgba.len() > cap || dst.is_null() {
            return false;
        }
        std::ptr::copy_nonoverlapping(f.rgba.as_ptr(), dst, f.rgba.len());
        true
    })
}

/// Disconnect and free. The DISCONNECTED event still arrives afterwards.
#[unsafe(no_mangle)]
pub extern "C" fn mrc_close(s: *mut Session) {
    if !s.is_null() {
        drop(unsafe { Box::from_raw(s) });
    }
}
