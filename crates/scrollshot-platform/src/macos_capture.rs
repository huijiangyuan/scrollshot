use std::ffi::c_void;
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{
    SCContentFilter, SCRunningApplication, SCScreenshotManager, SCShareableContent,
    SCStreamConfiguration, SCWindow,
};
use scrollshot_core::{PixelFormat, ScrollFrame};

use crate::{CaptureError, DisplayInfo, PlatformCapturer, ScreenRect};

#[repr(C)]
#[derive(Clone, Copy)]
struct RawCGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawCGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RawCGRect {
    origin: RawCGPoint,
    size: RawCGSize,
}

const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGImageGetWidth(image: *const c_void) -> usize;
    fn CGImageGetHeight(image: *const c_void) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(space: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(ctx: *mut c_void, rect: RawCGRect, image: *const c_void);
    fn CGContextRelease(ctx: *mut c_void);
}

struct SendRetained<T>(Retained<T>);
unsafe impl<T> Send for SendRetained<T> {}
unsafe impl<T> Sync for SendRetained<T> {}

pub struct MacRegionCapturer {
    rect: ScreenRect,
    display: DisplayInfo,
    filter: SendRetained<SCContentFilter>,
    config: SendRetained<SCStreamConfiguration>,
}

impl MacRegionCapturer {
    pub fn new(rect: ScreenRect, display: DisplayInfo) -> Result<Self, CaptureError> {
        let own_pid = std::process::id() as i32;
        let target_display_id = display.id;

        let (tx, rx) = mpsc::channel::<Result<SendRetained<SCContentFilter>, CaptureError>>();
        let tx = Mutex::new(Some(tx));

        let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
            let Some(sender) = tx.lock().ok().and_then(|mut guard| guard.take()) else {
                return;
            };
            if !err.is_null() {
                let msg = unsafe { (*err).localizedDescription().to_string() };
                let _ = sender.send(Err(CaptureError::PermissionDenied(msg)));
                return;
            }
            if content.is_null() {
                let _ = sender.send(Err(CaptureError::CaptureFailed(
                    "SCShareableContent returned null".to_string(),
                )));
                return;
            }
            let result = unsafe {
                let content_ref = &*content;
                let displays = content_ref.displays();
                let found_display = displays.iter().find(|d| d.displayID() == target_display_id);
                let Some(sc_display) = found_display else {
                    return {
                        let _ = sender.send(Err(CaptureError::DisplayNotFound));
                    };
                };

                let apps = content_ref.applications();
                let mut excluded: Vec<Retained<SCRunningApplication>> = Vec::new();
                for app in apps.iter() {
                    if app.processID() == own_pid {
                        excluded.push(app);
                    }
                }
                let excluded_refs: Vec<&SCRunningApplication> =
                    excluded.iter().map(|a| a.as_ref()).collect();
                let excluded_array = NSArray::from_slice(&excluded_refs);
                let empty_windows: Retained<NSArray<SCWindow>> = NSArray::new();

                let filter =
                    SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                        SCContentFilter::alloc(),
                        &sc_display,
                        &excluded_array,
                        &empty_windows,
                    );
                Ok(SendRetained(filter))
            };
            let _ = sender.send(result);
        });

        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                false,
                true,
                &block,
            );
        }

        let filter = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| CaptureError::CaptureFailed("获取屏幕内容超时".to_string()))??;

        let local_x = (rect.x - display.bounds.x).max(0.0);
        let local_y = (rect.y - display.bounds.y).max(0.0);
        let local_w = rect.width.min((display.bounds.width - local_x).max(1.0));
        let local_h = rect.height.min((display.bounds.height - local_y).max(1.0));

        let pixel_w = (local_w * display.scale).round().max(1.0) as usize;
        let pixel_h = (local_h * display.scale).round().max(1.0) as usize;

        let config = unsafe {
            let cfg = SCStreamConfiguration::new();
            cfg.setSourceRect(CGRect::new(
                CGPoint::new(local_x, local_y),
                CGSize::new(local_w, local_h),
            ));
            cfg.setWidth(pixel_w);
            cfg.setHeight(pixel_h);
            cfg.setShowsCursor(false);
            SendRetained(cfg)
        };

        Ok(Self {
            rect,
            display,
            filter,
            config,
        })
    }
}

unsafe fn cg_image_to_rgba_frame(image: *const c_void) -> Result<ScrollFrame, CaptureError> {
    let width = CGImageGetWidth(image);
    let height = CGImageGetHeight(image);
    if width == 0 || height == 0 {
        return Err(CaptureError::CaptureFailed("空图像帧".to_string()));
    }
    let row_bytes = width * 4;
    let mut pixels = vec![0u8; row_bytes * height];
    let color_space = CGColorSpaceCreateDeviceRGB();
    if color_space.is_null() {
        return Err(CaptureError::CaptureFailed(
            "无法创建 sRGB 色彩空间".to_string(),
        ));
    }
    let ctx = CGBitmapContextCreate(
        pixels.as_mut_ptr() as *mut c_void,
        width,
        height,
        8,
        row_bytes,
        color_space,
        K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
    );
    CGColorSpaceRelease(color_space);
    if ctx.is_null() {
        return Err(CaptureError::CaptureFailed(
            "无法创建 CGContext".to_string(),
        ));
    }
    CGContextDrawImage(
        ctx,
        RawCGRect {
            origin: RawCGPoint { x: 0.0, y: 0.0 },
            size: RawCGSize {
                width: width as f64,
                height: height as f64,
            },
        },
        image,
    );
    CGContextRelease(ctx);
    Ok(ScrollFrame::new(width, height, pixels, PixelFormat::Rgba))
}

impl PlatformCapturer for MacRegionCapturer {
    fn display(&self) -> DisplayInfo {
        self.display
    }

    fn region(&self) -> ScreenRect {
        self.rect
    }

    fn capture_frame(&self) -> Result<ScrollFrame, CaptureError> {
        let (tx, rx) = mpsc::channel::<Result<ScrollFrame, CaptureError>>();
        let tx = Mutex::new(Some(tx));

        let block = RcBlock::new(move |image: *mut CGImage, err: *mut NSError| {
            let Some(sender) = tx.lock().ok().and_then(|mut guard| guard.take()) else {
                return;
            };
            if !err.is_null() {
                let msg = unsafe { (*err).localizedDescription().to_string() };
                let _ = sender.send(Err(CaptureError::CaptureFailed(msg)));
                return;
            }
            if image.is_null() {
                let _ = sender.send(Err(CaptureError::CaptureFailed(
                    "ScreenCaptureKit 返回空帧".to_string(),
                )));
                return;
            }
            let frame = unsafe { cg_image_to_rgba_frame(image as *const c_void) };
            let _ = sender.send(frame);
        });

        unsafe {
            SCScreenshotManager::captureImageWithFilter_configuration_completionHandler(
                &self.filter.0,
                &self.config.0,
                Some(&block),
            );
        }

        rx.recv_timeout(Duration::from_secs(3))
            .map_err(|_| CaptureError::CaptureFailed("抓帧超时".to_string()))?
    }

    fn wait_for_scroll_settle(
        &self,
        previous_fingerprint: u64,
        max_wait_ms: u64,
        quiet_ms: u64,
        no_change_ms: u64,
    ) -> Result<Option<ScrollFrame>, CaptureError> {
        let start = Instant::now();
        let max_wait = Duration::from_millis(max_wait_ms);
        let quiet = Duration::from_millis(quiet_ms);
        let no_change = Duration::from_millis(no_change_ms);

        let mut last_fp = previous_fingerprint;
        let mut last_change: Option<Instant> = None;
        let mut latest_frame: Option<ScrollFrame> = None;

        loop {
            std::thread::sleep(Duration::from_millis(30));
            let frame = self.capture_frame()?;
            let fp = frame.fingerprint();
            let now = Instant::now();

            if fp != last_fp {
                last_fp = fp;
                last_change = Some(now);
                latest_frame = Some(frame);
            } else if let Some(changed_at) = last_change {
                latest_frame = Some(frame);
                if now.duration_since(changed_at) >= quiet {
                    return Ok(latest_frame);
                }
            } else if now.duration_since(start) >= no_change {
                return Ok(None);
            }

            if now.duration_since(start) >= max_wait {
                return Ok(latest_frame);
            }
        }
    }
}
