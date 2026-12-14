use std::ffi::{c_char, c_void, CStr};

use objc2::runtime::{AnyObject, Bool};
use objc2::{class, msg_send};
use objc2_core_foundation::{CGPoint as CfPoint, CGRect as CfRect, CGSize as CfSize};

use crate::{DisplayInfo, ScreenRect};

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

type CGDirectDisplayID = u32;
type CGEventRef = *mut c_void;
type CGEventSourceRef = *const c_void;
type CGDisplayModeRef = *const c_void;
type CFTypeRef = *const c_void;
type CFDictionaryRef = *const c_void;

const K_CG_SCROLL_EVENT_UNIT_PIXEL: u32 = 0;
const K_CG_HID_EVENT_TAP: u32 = 0;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn CGMainDisplayID() -> CGDirectDisplayID;
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut CGDirectDisplayID,
        display_count: *mut u32,
    ) -> i32;
    fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
    fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeGetWidth(mode: CGDisplayModeRef) -> usize;
    fn CGDisplayModeRelease(mode: CGDisplayModeRef);
    fn CGWarpMouseCursorPosition(new_cursor_position: CGPoint) -> i32;
    fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
    fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventSetLocation(event: CGEventRef, location: CGPoint);
    fn CGEventPost(tap: u32, event: CGEventRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFDictionaryRef;
    static kCFBooleanTrue: CFTypeRef;
    static kCFTypeDictionaryKeyCallBacks: c_void;
    static kCFTypeDictionaryValueCallBacks: c_void;
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
}

#[link(name = "AppKit", kind = "framework")]
extern "C" {}

const NS_WINDOW_STYLE_MASK_TITLED: usize = 1 << 0;
const NS_WINDOW_STYLE_MASK_RESIZABLE: usize = 1 << 3;
const NS_STATUS_WINDOW_LEVEL: isize = 25;
const NS_POPUP_MENU_WINDOW_LEVEL: isize = 101;

/// Locks an overlay `NSWindow` (matched by window title) so macOS AppKit can never move
/// or resize it during mouse drags, aligns its exact Cocoa frame across multi-monitor /
/// mixed-DPI setups, and configures click passthrough + window level.
///
/// Must be called on the main UI thread. Returns `true` if the target window was found.
pub fn lock_overlay_window(title: &str, rect: ScreenRect, mouse_passthrough: bool) -> bool {
    unsafe {
        let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let windows: *const AnyObject = msg_send![app, windows];
        if windows.is_null() {
            return false;
        }
        let count: usize = msg_send![windows, count];
        let main_h = CGDisplayBounds(CGMainDisplayID()).size.height;
        let target_frame = CfRect::new(
            CfPoint::new(rect.x, main_h - (rect.y + rect.height)),
            CfSize::new(rect.width, rect.height),
        );
        let target_level = if mouse_passthrough {
            NS_STATUS_WINDOW_LEVEL
        } else {
            NS_POPUP_MENU_WINDOW_LEVEL
        };

        for idx in 0..count {
            let win: *mut AnyObject = msg_send![windows, objectAtIndex: idx];
            if win.is_null() {
                continue;
            }
            let title_obj: *const AnyObject = msg_send![win, title];
            if title_obj.is_null() {
                continue;
            }
            let utf8: *const c_char = msg_send![title_obj, UTF8String];
            if utf8.is_null() {
                continue;
            }
            let Ok(win_title) = CStr::from_ptr(utf8).to_str() else {
                continue;
            };
            if win_title != title {
                continue;
            }

            // Hard-lock window against ANY mouse drag or resize gesture.
            let movable: Bool = msg_send![win, isMovable];
            if movable.as_bool() {
                let _: () = msg_send![win, setMovable: Bool::NO];
            }
            let bg_movable: Bool = msg_send![win, isMovableByWindowBackground];
            if bg_movable.as_bool() {
                let _: () = msg_send![win, setMovableByWindowBackground: Bool::NO];
            }
            let mask: usize = msg_send![win, styleMask];
            let stripped = mask & !(NS_WINDOW_STYLE_MASK_RESIZABLE | NS_WINDOW_STYLE_MASK_TITLED);
            if stripped != mask {
                let _: () = msg_send![win, setStyleMask: stripped];
            }
            let ignores: Bool = msg_send![win, ignoresMouseEvents];
            if ignores.as_bool() != mouse_passthrough {
                let _: () = msg_send![win, setIgnoresMouseEvents: Bool::new(mouse_passthrough)];
            }
            let level: isize = msg_send![win, level];
            if level != target_level {
                let _: () = msg_send![win, setLevel: target_level];
            }
            let cur: CfRect = msg_send![win, frame];
            let drifted = (cur.origin.x - target_frame.origin.x).abs() > 0.5
                || (cur.origin.y - target_frame.origin.y).abs() > 0.5
                || (cur.size.width - target_frame.size.width).abs() > 0.5
                || (cur.size.height - target_frame.size.height).abs() > 0.5;
            if drifted {
                let _: () = msg_send![win, setFrame: target_frame, display: Bool::YES];
            }
            if !mouse_passthrough {
                let is_key: Bool = msg_send![win, isKeyWindow];
                if !is_key.as_bool() {
                    let _: () = msg_send![win, makeKeyAndOrderFront: std::ptr::null::<AnyObject>()];
                }
            }
            return true;
        }
        false
    }
}

pub fn has_screen_capture_permission() -> bool {
    unsafe { CGPreflightScreenCaptureAccess() }
}

pub fn request_screen_capture_permission() -> bool {
    unsafe { CGRequestScreenCaptureAccess() }
}

pub fn has_accessibility_permission() -> bool {
    unsafe { AXIsProcessTrusted() }
}

pub fn request_accessibility_permission() -> bool {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let dict = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks as *const c_void,
            &kCFTypeDictionaryValueCallBacks as *const c_void,
        );
        if dict.is_null() {
            return AXIsProcessTrusted();
        }
        let trusted = AXIsProcessTrustedWithOptions(dict);
        CFRelease(dict as CFTypeRef);
        trusted
    }
}

pub fn list_displays() -> Vec<DisplayInfo> {
    unsafe {
        let main_id = CGMainDisplayID();
        let mut ids = [0u32; 16];
        let mut count: u32 = 0;
        let err = CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count);
        if err != 0 || count == 0 {
            let bounds = CGDisplayBounds(main_id);
            return vec![DisplayInfo {
                id: main_id,
                bounds: ScreenRect::new(
                    bounds.origin.x,
                    bounds.origin.y,
                    bounds.size.width,
                    bounds.size.height,
                ),
                scale: display_scale(main_id),
                is_main: true,
            }];
        }
        ids[..count as usize]
            .iter()
            .map(|&id| {
                let b = CGDisplayBounds(id);
                DisplayInfo {
                    id,
                    bounds: ScreenRect::new(b.origin.x, b.origin.y, b.size.width, b.size.height),
                    scale: display_scale(id),
                    is_main: id == main_id,
                }
            })
            .collect()
    }
}

unsafe fn display_scale(display: CGDirectDisplayID) -> f64 {
    let mode = CGDisplayCopyDisplayMode(display);
    if mode.is_null() {
        return 2.0;
    }
    let px = CGDisplayModeGetPixelWidth(mode) as f64;
    let pt = CGDisplayModeGetWidth(mode) as f64;
    CGDisplayModeRelease(mode);
    if pt > 0.0 && px >= pt {
        (px / pt).clamp(1.0, 4.0)
    } else {
        1.0
    }
}

pub fn mouse_location() -> (f64, f64) {
    unsafe {
        let event = CGEventCreate(std::ptr::null());
        if event.is_null() {
            return (0.0, 0.0);
        }
        let pt = CGEventGetLocation(event);
        CFRelease(event as CFTypeRef);
        (pt.x, pt.y)
    }
}

pub fn warp_cursor_to(x: f64, y: f64) {
    unsafe {
        let _ = CGWarpMouseCursorPosition(CGPoint { x, y });
    }
}

/// Posts smooth horizontal pixel-unit scroll wheel micro-events.
/// Negative `delta_points` scrolls right (reveals content further right); positive scrolls left.
pub fn post_scroll_horizontal_pixels(x: f64, y: f64, delta_points: i32) {
    if delta_points == 0 {
        return;
    }
    let sign = if delta_points < 0 { -1 } else { 1 };
    let mut remaining = delta_points.abs();
    let max_chunk = 28;
    while remaining > 0 {
        let step = remaining.min(max_chunk);
        remaining -= step;
        unsafe {
            let event = CGEventCreateScrollWheelEvent2(
                std::ptr::null(),
                K_CG_SCROLL_EVENT_UNIT_PIXEL,
                2,
                0,
                sign * step,
                0,
            );
            if !event.is_null() {
                CGEventSetLocation(event, CGPoint { x, y });
                CGEventPost(K_CG_HID_EVENT_TAP, event);
                CFRelease(event as CFTypeRef);
            }
        }
        if remaining > 0 {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
}

/// Posts smooth pixel-unit scroll wheel micro-events so apps like WPS/Excel/Electron
/// do not trigger fast-flick scroll acceleration and jump past the viewport.
pub fn post_scroll_pixels(x: f64, y: f64, delta_points: i32) {
    if delta_points == 0 {
        return;
    }
    let sign = if delta_points < 0 { -1 } else { 1 };
    let mut remaining = delta_points.abs();
    let max_chunk = 28;
    while remaining > 0 {
        let step = remaining.min(max_chunk);
        remaining -= step;
        unsafe {
            let event = CGEventCreateScrollWheelEvent2(
                std::ptr::null(),
                K_CG_SCROLL_EVENT_UNIT_PIXEL,
                1,
                sign * step,
                0,
                0,
            );
            if !event.is_null() {
                CGEventSetLocation(event, CGPoint { x, y });
                CGEventPost(K_CG_HID_EVENT_TAP, event);
                CFRelease(event as CFTypeRef);
            }
        }
        if remaining > 0 {
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }
}
