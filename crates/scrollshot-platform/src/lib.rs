use std::fmt;

use scrollshot_core::ScrollFrame;

#[cfg(target_os = "macos")]
pub mod macos_capture;
#[cfg(target_os = "macos")]
pub mod macos_input;

/// Rectangle in global display points (origin at top-left of main display, matching macOS Quartz / egui).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn mid_x(&self) -> f64 {
        self.x + self.width * 0.5
    }

    pub fn mid_y(&self) -> f64 {
        self.y + self.height * 0.5
    }

    pub fn contains_point(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.width && py >= self.y && py <= self.y + self.height
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub bounds: ScreenRect,
    pub scale: f64,
    pub is_main: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionStatus {
    pub screen_recording: bool,
    pub accessibility: bool,
}

#[derive(Debug)]
pub enum CaptureError {
    UnsupportedPlatform,
    PermissionDenied(String),
    DisplayNotFound,
    InvalidRegion,
    CaptureFailed(String),
}

impl fmt::Display for CaptureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => write!(f, "当前仅支持 macOS 平台"),
            Self::PermissionDenied(msg) => write!(f, "权限未授予: {msg}"),
            Self::DisplayNotFound => write!(f, "未找到对应的显示器"),
            Self::InvalidRegion => write!(f, "选区过小或无效（至少 40×40 pt）"),
            Self::CaptureFailed(msg) => write!(f, "截屏失败: {msg}"),
        }
    }
}

impl std::error::Error for CaptureError {}

/// Platform abstraction for region capture & scroll injection.
pub trait PlatformCapturer: Send {
    fn display(&self) -> DisplayInfo;
    fn region(&self) -> ScreenRect;
    fn capture_frame(&self) -> Result<ScrollFrame, CaptureError>;
    /// Polls after a programmatic scroll until the region settles, or returns `Ok(None)` if nothing changed.
    fn wait_for_scroll_settle(
        &self,
        previous_fingerprint: u64,
        max_wait_ms: u64,
        quiet_ms: u64,
        no_change_ms: u64,
    ) -> Result<Option<ScrollFrame>, CaptureError>;
}

pub fn check_permissions() -> PermissionStatus {
    #[cfg(target_os = "macos")]
    {
        PermissionStatus {
            screen_recording: macos_input::has_screen_capture_permission(),
            accessibility: macos_input::has_accessibility_permission(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        PermissionStatus {
            screen_recording: false,
            accessibility: false,
        }
    }
}

pub fn request_screen_recording_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_input::request_screen_capture_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn request_accessibility_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_input::request_accessibility_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn list_displays() -> Vec<DisplayInfo> {
    #[cfg(target_os = "macos")]
    {
        macos_input::list_displays()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

pub fn display_for_rect(rect: ScreenRect) -> Option<DisplayInfo> {
    let displays = list_displays();
    let cx = rect.mid_x();
    let cy = rect.mid_y();
    displays
        .iter()
        .copied()
        .find(|d| d.bounds.contains_point(cx, cy))
        .or_else(|| displays.into_iter().find(|d| d.is_main))
}

/// Returns the current global cursor position in Quartz display points (top-left origin).
pub fn mouse_location() -> (f64, f64) {
    #[cfg(target_os = "macos")]
    {
        macos_input::mouse_location()
    }
    #[cfg(not(target_os = "macos"))]
    {
        (0.0, 0.0)
    }
}

/// Locks an overlay window natively on macOS so it cannot be dragged or resized,
/// aligns its exact screen rect, and configures click passthrough.
pub fn lock_overlay_window(title: &str, rect: ScreenRect, mouse_passthrough: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_input::lock_overlay_window(title, rect, mouse_passthrough)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (title, rect, mouse_passthrough);
        false
    }
}

pub fn warp_cursor_to(x: f64, y: f64) {
    #[cfg(target_os = "macos")]
    macos_input::warp_cursor_to(x, y);
    #[cfg(not(target_os = "macos"))]
    let _ = (x, y);
}

/// Posts a horizontal pixel scroll wheel event at `(x, y)`. Negative `delta_points` scrolls right; positive scrolls left.
pub fn post_scroll_horizontal_pixels(x: f64, y: f64, delta_points: i32) {
    #[cfg(target_os = "macos")]
    macos_input::post_scroll_horizontal_pixels(x, y, delta_points);
    #[cfg(not(target_os = "macos"))]
    let _ = (x, y, delta_points);
}

/// Posts a pixel scroll wheel event at `(x, y)`. Negative `delta_points` scrolls down; positive scrolls up.
pub fn post_scroll_pixels(x: f64, y: f64, delta_points: i32) {
    #[cfg(target_os = "macos")]
    macos_input::post_scroll_pixels(x, y, delta_points);
    #[cfg(not(target_os = "macos"))]
    let _ = (x, y, delta_points);
}

pub fn create_capturer(rect: ScreenRect) -> Result<Box<dyn PlatformCapturer>, CaptureError> {
    #[cfg(target_os = "macos")]
    {
        if rect.width < 40.0 || rect.height < 40.0 {
            return Err(CaptureError::InvalidRegion);
        }
        let display = display_for_rect(rect).ok_or(CaptureError::DisplayNotFound)?;
        let cap = macos_capture::MacRegionCapturer::new(rect, display)?;
        Ok(Box::new(cap))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = rect;
        Err(CaptureError::UnsupportedPlatform)
    }
}
