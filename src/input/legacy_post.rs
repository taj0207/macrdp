//! Login-window input path (`--login-window`, #237).
//!
//! At the macOS login window a root LoginWindow-session agent cannot reach the
//! password field with `CGEventPost`: posting at the HID tap hangs the calling
//! thread, posting at the session tap is silently dropped. The deprecated
//! `CGPostMouseEvent` / `CGPostKeyboardEvent` do work there — the same calls
//! Chrome Remote Desktop uses for the mouse before macOS 27. Verified live on
//! macOS 26.6 with `spikes/loginwindow-probe`; neither the posting thread,
//! explicit flags, NSApplication init nor the signing identity (self-signed,
//! Apple Development, Developer ID) made `CGEventPost` keys land.
//!
//! So instead of a second input pipeline, every event `input.rs` already builds
//! goes through [`post`], which re-issues it via the legacy calls when
//! [`enable`] was called. Off (the normal session) it is one relaxed atomic load
//! and a plain `CGEventPost` at the HID tap, byte-for-byte the old behaviour.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, EventField};
use core_graphics::geometry::CGPoint;
use foreign_types::ForeignType;
use tracing::{info, warn};

use crate::keyboard_layout::KeyboardLayout;

static LEGACY: AtomicBool = AtomicBool::new(false);

/// character -> (keycode, shift, option) on the login window's Latin layout.
type KeyMap = HashMap<char, (u16, bool, bool)>;
static KEYS: OnceLock<KeyMap> = OnceLock::new();

/// Route all input through the legacy posting calls from now on. Call on the
/// main thread (it reads the active input source).
pub fn enable() {
    // shortcut: read once at start. Input methods don't matter (password fields
    // stay on the Latin layout); re-read it if people switch between two Latin
    // layouts on the login window itself.
    match KeyboardLayout::current_ascii().or_else(|| KeyboardLayout::resolve("us")) {
        Some(mut layout) => drop(KEYS.set(layout.reverse_map())),
        None => warn!("no keyboard layout: typed text won't reach the login window"),
    }
    LEGACY.store(true, Ordering::Relaxed);
}

#[allow(improper_ctypes)]
extern "C" {
    // Deprecated since 10.6 but still exported. If Apple removes them the
    // binary fails to load, which only the login-window build would notice;
    // the fallback is the authorization-plugin login (spikes/loginwindow-autologin).
    fn CGPostMouseEvent(pos: CGPoint, update_cursor: u32, button_count: u32, left: u32, ...)
        -> i32;
    fn CGPostKeyboardEvent(ch: u16, keycode: u16, down: u32) -> i32;
    fn CGPostScrollWheelEvent(wheel_count: u32, wheel1: i32, ...) -> i32;
    fn CGEventKeyboardGetUnicodeString(
        ev: *mut core_graphics::sys::CGEvent,
        max_len: usize,
        actual_len: *mut usize,
        buf: *mut u16,
    );
}

/// What the legacy calls need that a `CGEvent` doesn't carry by itself.
#[derive(Default)]
struct State {
    left: bool,
    right: bool,
    middle: bool,
    /// Modifier keycodes currently held, so a repeated FlagsChanged doesn't
    /// become a second press/release.
    held_mods: u128,
}

static STATE: Mutex<State> = Mutex::new(State {
    left: false,
    right: false,
    middle: false,
    held_mods: 0,
});

pub fn post(ev: &CGEvent) {
    if !LEGACY.load(Ordering::Relaxed) {
        ev.post(CGEventTapLocation::HID);
        return;
    }
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let ty = ev.get_type();
    match ty {
        CGEventType::KeyDown | CGEventType::KeyUp => {
            let vk = ev.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
            let mut ch = [0u16; 4];
            let mut n = 0usize;
            unsafe {
                CGEventKeyboardGetUnicodeString(ev.as_ptr(), ch.len(), &mut n, ch.as_mut_ptr())
            };
            let down = matches!(ty, CGEventType::KeyDown);
            unsafe { CGPostKeyboardEvent(if n > 0 { ch[0] } else { 0 }, vk, u32::from(down)) };
        }
        CGEventType::FlagsChanged => {
            let vk = ev.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
            let Some(down) = modifier_down(vk, ev.get_flags()) else {
                return;
            };
            let bit = 1u128 << (vk & 127);
            if (st.held_mods & bit != 0) == down {
                return;
            }
            st.held_mods ^= bit;
            unsafe { CGPostKeyboardEvent(0, vk, u32::from(down)) };
        }
        CGEventType::ScrollWheel => {
            let dy = ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_1) as i32;
            let dx = ev.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_2) as i32;
            unsafe { CGPostScrollWheelEvent(2, dy, dx) };
        }
        _ => {
            match ty {
                CGEventType::LeftMouseDown => st.left = true,
                CGEventType::LeftMouseUp => st.left = false,
                CGEventType::RightMouseDown => st.right = true,
                CGEventType::RightMouseUp => st.right = false,
                CGEventType::OtherMouseDown => st.middle = true,
                CGEventType::OtherMouseUp => st.middle = false,
                CGEventType::MouseMoved
                | CGEventType::LeftMouseDragged
                | CGEventType::RightMouseDragged
                | CGEventType::OtherMouseDragged => {}
                _ => return,
            }
            let p = ev.location();
            unsafe {
                CGPostMouseEvent(
                    p,
                    1,
                    3,
                    u32::from(st.left),
                    u32::from(st.right),
                    u32::from(st.middle),
                )
            };
        }
    }
}

/// Post typed text that `ev` carries only as a Unicode string on keycode 0 (phone
/// keyboards, translated layouts). `CGPostKeyboardEvent` goes by keycode, so
/// there each character is typed as the real key that produces it, press and
/// release together, on the `down` event.
pub fn post_text(ev: &CGEvent, utf16: &[u16], down: bool) {
    if !LEGACY.load(Ordering::Relaxed) {
        ev.post(CGEventTapLocation::HID);
        return;
    }
    if !down {
        return;
    }
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    for ch in char::decode_utf16(utf16.iter().copied()) {
        let strokes = ch
            .ok()
            .and_then(|c| text_strokes(KEYS.get()?, c, st.held_mods));
        let Some(strokes) = strokes else {
            // Never log the character: it is likely part of a password.
            warn!("typed character has no key on the login window's layout; dropped");
            continue;
        };
        for (ch, vk, down) in strokes {
            unsafe { CGPostKeyboardEvent(ch, vk, u32::from(down)) };
        }
    }
}

/// Log in: type `password` into the login window and press Return. False, with
/// nothing typed, if it can't be typed exactly. Blocks for about two seconds.
///
/// Two things learned the hard way (2026-12-29): never hold [`STATE`] here, or a
/// call that hangs takes the client's mouse and keyboard with it; and don't ask for
/// the Caps Lock state, `CGEventSourceFlagsState` is the likely call that hung.
pub fn submit_password(password: &str) -> bool {
    const A: u16 = 0x00;
    const DELETE: u16 = 0x33;
    const RETURN: u16 = 0x24;
    let strokes: Option<Vec<_>> = KEYS
        .get()
        .and_then(|k| password.chars().map(|c| text_strokes(k, c, 0)).collect());
    let Some(strokes) = strokes else {
        warn!("a password character has no key on the login window's layout; not typing it");
        return false;
    };
    let press = |vk| vec![(0, vk, true), (0, vk, false)];
    let type_all = |strokes: Vec<Vec<(u16, u16, bool)>>| {
        for (ch, vk, down) in strokes.into_iter().flatten() {
            unsafe { CGPostKeyboardEvent(ch, vk, u32::from(down)) };
            std::thread::sleep(Duration::from_millis(12));
        }
    };
    // The window first shows only the account's picture; a typed letter swaps in the
    // password field, with an animation. Then clear that letter and anything else.
    type_all(vec![press(A)]);
    std::thread::sleep(Duration::from_secs(1));
    info!("login window: awake, typing the password");
    type_all(vec![press(DELETE); password.chars().count() + 4]);
    type_all(strokes);
    type_all(vec![press(RETURN)]);
    true
}

/// The (char, keycode, down) sequence that types `c`: the modifiers that differ
/// from what the client holds are flipped around the key, then put back.
fn text_strokes(keys: &KeyMap, c: char, held: u128) -> Option<Vec<(u16, u16, bool)>> {
    let &(vk, shift, option) = keys.get(&c)?;
    let mut flips = Vec::new();
    for (want, left, right) in [(shift, 0x38u16, 0x3Cu16), (option, 0x3A, 0x3D)] {
        let held: Vec<u16> = [left, right]
            .into_iter()
            .filter(|m| held & (1 << m) != 0)
            .collect();
        if want && held.is_empty() {
            flips.push((left, true));
        } else if !want {
            flips.extend(held.into_iter().map(|m| (m, false)));
        }
    }
    let ch = c as u32 as u16; // every char in the map comes from one UTF-16 unit
    let before = flips.iter().map(|&(m, down)| (0, m, down));
    let after = flips.iter().rev().map(|&(m, down)| (0, m, !down));
    Some(
        before
            .chain([(ch, vk, true), (ch, vk, false)])
            .chain(after)
            .collect(),
    )
}

/// Whether a FlagsChanged for modifier keycode `vk` carrying `flags` is a press.
/// `None` for a keycode that isn't a modifier input.rs posts.
fn modifier_down(vk: u16, flags: CGEventFlags) -> Option<bool> {
    let mask = match vk {
        0x38 | 0x3C => CGEventFlags::CGEventFlagShift,
        0x3B | 0x3E => CGEventFlags::CGEventFlagControl,
        0x3A | 0x3D => CGEventFlags::CGEventFlagAlternate,
        0x37 | 0x36 => CGEventFlags::CGEventFlagCommand,
        0x39 => CGEventFlags::CGEventFlagAlphaShift,
        _ => return None,
    };
    Some(flags.contains(mask))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifier_press_follows_its_own_flag() {
        let shift = CGEventFlags::CGEventFlagShift;
        assert_eq!(modifier_down(0x38, shift), Some(true));
        assert_eq!(modifier_down(0x3C, CGEventFlags::empty()), Some(false));
        assert_eq!(modifier_down(0x37, shift), Some(false)); // Cmd released while Shift held
        assert_eq!(modifier_down(0x00, shift), None);
    }

    #[test]
    fn text_is_typed_with_its_real_key() {
        let (b, shift) = (0x0B, 0x38);
        // Hand-built: the TIS lookups crash when tests call them in parallel.
        let keys = KeyMap::from([('b', (b, false, false)), ('B', (b, true, false))]);
        let ch = |c: char| c as u16;
        assert_eq!(
            text_strokes(&keys, 'b', 0).unwrap(),
            [(ch('b'), b, true), (ch('b'), b, false)]
        );
        let upper = [(ch('B'), b, true), (ch('B'), b, false)];
        assert_eq!(
            text_strokes(&keys, 'B', 0).unwrap(),
            [(0, shift, true), upper[0], upper[1], (0, shift, false)]
        );
        // The client already holds Shift: it must not be pressed or released.
        assert_eq!(text_strokes(&keys, 'B', 1 << shift).unwrap(), upper);
        // Held Shift is lifted for an unshifted character, then restored.
        assert_eq!(
            text_strokes(&keys, 'b', 1 << shift).unwrap(),
            [
                (0, shift, false),
                (ch('b'), b, true),
                (ch('b'), b, false),
                (0, shift, true)
            ]
        );
        assert_eq!(text_strokes(&keys, '好', 0), None);
    }
}
