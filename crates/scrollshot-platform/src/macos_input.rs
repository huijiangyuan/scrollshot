use std::ffi::c_void;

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
