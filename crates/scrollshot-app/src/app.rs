use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{self, Color32, CornerRadius, Margin, RichText, Stroke, Vec2};
use scrollshot_core::{
    transpose_rgba, AutoScrollAction, AutoScrollOutcome, AutoScrollPlanner, CaptureSummary,
    OutputFormat, PageBasis, PageMetrics, ScrollDirection, ScrollSpeed, ScrollStitcher,
    SegmentConfig, SplitMode, StitchStep, StreamingSegmenter,
};
use scrollshot_platform::{
    check_permissions, create_capturer, display_for_rect, list_displays,
    post_scroll_horizontal_pixels, post_scroll_pixels, request_accessibility_permission,
    request_screen_recording_permission, warp_cursor_to, DisplayInfo, PermissionStatus, ScreenRect,
};

use crate::overlay::{show_capture_frame, show_region_selector, RegionSelectorState};
use crate::theme::{
    self, ACCENT, AMBER, AMBER_SOFT, BG_CANVAS, BG_ELEVATED, BG_WELL, BORDER_SUBTLE, DANGER,
    EMERALD, EMERALD_SOFT, SKY, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppPhase {
    /// Configure output/segmentation and start Step 1.
    Configure,
    /// Step 1: Fullscreen drag-to-select region.
    SelectingRegion,
    /// Step 2: Region locked with transparent border; main window stays stationary in place.
    Capturing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SplitModeKind {
    Unlimited,
    ByHeight,
    ByPages,
    ByFileSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageBasisKind {
    A4,
    Viewport,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusTone {
    Ready,
    Auto,
    Manual,
    Realign,
    Done,
    Warning,
}

enum WorkerCommand {
    SetAutomatic(bool),
    SetSpeed(ScrollSpeed),
    Finish,
    Cancel,
}

enum WriterTask {
    Push(Vec<u8>),
    Finish(Sender<Result<CaptureSummary, String>>),
}

struct PreviewSnapshot {
    width: usize,
    height: usize,
    rgba: Vec<u8>,
    revision: u64,
}

struct LiveCaptureState {
    running: bool,
    automatic: bool,
    status: String,
    tone: StatusTone,
    error: Option<String>,
    width_px: usize,
    viewport_px: usize,
    total_height_px: usize,
    segments_saved: usize,
    saved_png_bytes: u64,
    scale: f64,
    preview: Option<PreviewSnapshot>,
    summary: Option<CaptureSummary>,
}

impl Default for LiveCaptureState {
    fn default() -> Self {
        Self {
            running: false,
            automatic: false,
            status: String::new(),
            tone: StatusTone::Ready,
            error: None,
            width_px: 0,
            viewport_px: 0,
            total_height_px: 0,
            segments_saved: 0,
            saved_png_bytes: 0,
            scale: 2.0,
            preview: None,
            summary: None,
        }
    }
}

pub struct ScrollShotApp {
    ctx: egui::Context,
    phase: AppPhase,
    permissions: PermissionStatus,
    last_perm_check: Instant,
    displays: Vec<DisplayInfo>,
    selected_display_idx: usize,
    region: Option<ScreenRect>,
    selector: RegionSelectorState,
    capture_session_id: u64,
    reselect_after_cancel: bool,

    // Segmentation & output settings
    direction: ScrollDirection,
    output_format: OutputFormat,
    split_kind: SplitModeKind,
    height_limit_px: usize,
    pages_per_segment: f64,
    page_basis_kind: PageBasisKind,
    custom_page_px: usize,
    file_size_mb: f64,
    smart_seam: bool,
    scroll_speed: ScrollSpeed,
    output_root: PathBuf,
    always_on_top: bool,

    // Active capture session
    live: Arc<Mutex<LiveCaptureState>>,
    cmd_tx: Option<Sender<WorkerCommand>>,
    preview_texture: Option<egui::TextureHandle>,
    preview_revision: u64,
    last_summary: Option<CaptureSummary>,
}

impl ScrollShotApp {
    pub fn new(ctx: egui::Context) -> Self {
        let displays = list_displays();
        let output_root = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Desktop")
            .join("ScrollShot");

        Self {
            ctx,
            phase: AppPhase::Configure,
            permissions: check_permissions(),
            last_perm_check: Instant::now(),
            displays,
            selected_display_idx: 0,
            region: None,
            selector: RegionSelectorState::default(),
            capture_session_id: 0,
            reselect_after_cancel: false,
            direction: ScrollDirection::Vertical,
            output_format: OutputFormat::Png,
            split_kind: SplitModeKind::ByPages,
            height_limit_px: 15_000,
            pages_per_segment: 3.0,
            page_basis_kind: PageBasisKind::A4,
            custom_page_px: 3_000,
            file_size_mb: 5.0,
            smart_seam: true,
            scroll_speed: ScrollSpeed::Precise,
            output_root,
            always_on_top: true,
            live: Arc::new(Mutex::new(LiveCaptureState::default())),
            cmd_tx: None,
            preview_texture: None,
            preview_revision: 0,
            last_summary: None,
        }
    }

    fn current_page_basis(&self) -> PageBasis {
        match self.page_basis_kind {
            PageBasisKind::A4 => PageBasis::A4,
            PageBasisKind::Viewport => PageBasis::Viewport,
            PageBasisKind::Custom => PageBasis::CustomPixels(self.custom_page_px.max(200)),
        }
    }

    fn page_basis_short_label(&self) -> &'static str {
        match self.page_basis_kind {
            PageBasisKind::A4 => "A4 比例",
            PageBasisKind::Viewport => match self.direction {
                ScrollDirection::Vertical => "按屏高",
                ScrollDirection::Horizontal => "按屏宽",
            },
            PageBasisKind::Custom => "自定义页",
        }
    }

    fn current_split_mode(&self) -> SplitMode {
        match self.split_kind {
            SplitModeKind::Unlimited => SplitMode::Unlimited,
            SplitModeKind::ByHeight => SplitMode::ByHeight {
                max_height_px: self.height_limit_px.max(200),
            },
            SplitModeKind::ByPages => SplitMode::ByPages {
                pages_per_segment: self.pages_per_segment.max(0.25),
                basis: self.current_page_basis(),
            },
            SplitModeKind::ByFileSize => SplitMode::ByFileSize {
                max_bytes: ((self.file_size_mb.max(0.1)) * 1024.0 * 1024.0).round() as u64,
            },
        }
    }

    fn active_display(&self) -> DisplayInfo {
        if let Some(rect) = self.region {
            if let Some(d) = display_for_rect(rect) {
                return d;
            }
        }
        self.displays
            .get(self.selected_display_idx)
            .copied()
            .or_else(|| self.displays.first().copied())
            .unwrap_or(DisplayInfo {
                id: 0,
                bounds: ScreenRect::new(0.0, 0.0, 1440.0, 900.0),
                scale: 2.0,
                is_main: true,
            })
    }

    /// Step 1: Enter fullscreen transparent drag-to-select overlay without moving the main window.
    fn begin_region_selection(&mut self) {
        self.permissions = check_permissions();
        if !self.permissions.screen_recording {
            request_screen_recording_permission();
            if let Ok(mut live) = self.live.lock() {
                live.error = Some(
                    "请先授予「录屏」权限后再框选截屏（首次授权如提示重启请重开 App）。"
                        .to_string(),
                );
            }
            return;
        }
        if let Ok(mut live) = self.live.lock() {
            live.error = None;
        }
        self.displays = list_displays();
        let disp = self
            .displays
            .get(self.selected_display_idx)
            .copied()
            .unwrap_or_else(|| self.active_display());
        self.phase = AppPhase::SelectingRegion;
        // Temporarily drop main window below the AlwaysOnTop selector overlay so it never steals clicks.
        self.ctx
            .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                egui::WindowLevel::Normal,
            ));
        self.selector.start(disp);
    }

    /// Step 2: Lock selected region and transition in-place (NEVER move or resize the main window).
    fn enter_capture_phase(&mut self, rect: ScreenRect) {
        self.capture_session_id = self.capture_session_id.wrapping_add(1);
        self.region = Some(rect);
        if self.always_on_top {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop,
                ));
        }

        let display = display_for_rect(rect).unwrap_or_else(|| self.active_display());
        let timestamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
        let session_dir = self.output_root.join(format!("capture-{timestamp}"));
        let config = SegmentConfig {
            output_dir: session_dir,
            base_name: "scrollshot".to_string(),
            direction: self.direction,
            format: self.output_format,
            split_mode: self.current_split_mode(),
            page_basis: self.current_page_basis(),
            smart_seam: self.smart_seam,
            scale: display.scale,
        };

        let (tx, rx) = mpsc::channel();
        self.cmd_tx = Some(tx);
        self.last_summary = None;
        self.preview_texture = None;
        self.preview_revision = 0;
        self.phase = AppPhase::Capturing;

        let ready_status = match self.direction {
            ScrollDirection::Vertical => "就绪 · 框内向下滚动或开启自动滚动",
            ScrollDirection::Horizontal => "就绪 · 框内向右滚动或开启自动滚动",
        };
        if let Ok(mut live) = self.live.lock() {
            *live = LiveCaptureState {
                running: true,
                automatic: false,
                status: ready_status.to_string(),
                tone: StatusTone::Ready,
                scale: display.scale,
                ..Default::default()
            };
        }

        let live = Arc::clone(&self.live);
        let speed = self.scroll_speed;
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            run_capture_worker(rect, config, false, speed, rx, live, ctx);
        });
    }

    fn return_to_configure(&mut self) {
        self.phase = AppPhase::Configure;
        if self.always_on_top {
            self.ctx
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(
                    egui::WindowLevel::AlwaysOnTop,
                ));
        }
    }

    fn send_cmd(&mut self, cmd: WorkerCommand) {
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send(cmd);
        }
    }

    fn open_folder(path: &PathBuf) {
        let _ = std::fs::create_dir_all(path);
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("open").arg(path).spawn();
        }
    }

    #[allow(clippy::type_complexity)]
    fn poll_worker_state(
        &mut self,
    ) -> (
        bool,
        bool,
        String,
        StatusTone,
        Option<String>,
        usize,
        usize,
        usize,
        usize,
        u64,
        f64,
    ) {
        let mut live = self.live.lock().unwrap();
        if let Some(summary) = live.summary.take() {
            self.last_summary = Some(summary);
            self.cmd_tx = None;
        }
        let finished_now = !live.running && self.phase == AppPhase::Capturing;
        if !live.running && self.cmd_tx.is_some() {
            self.cmd_tx = None;
        }
        if let Some(snap) = &live.preview {
            if snap.revision != self.preview_revision {
                let color_image =
                    egui::ColorImage::from_rgba_unmultiplied([snap.width, snap.height], &snap.rgba);
                self.preview_texture = Some(self.ctx.load_texture(
                    "scrollshot_live_preview",
                    color_image,
                    egui::TextureOptions::LINEAR,
                ));
                self.preview_revision = snap.revision;
            }
        }
        let state = (
            live.running,
            live.automatic,
            live.status.clone(),
            live.tone,
            live.error.clone(),
            live.width_px,
            live.viewport_px,
            live.total_height_px,
            live.segments_saved,
            live.saved_png_bytes,
            live.scale.max(1.0),
        );
        drop(live);

        if finished_now {
            if self.reselect_after_cancel {
                self.reselect_after_cancel = false;
                self.begin_region_selection();
            } else {
                self.return_to_configure();
            }
        }
        state
    }
}

impl eframe::App for ScrollShotApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        if self.last_perm_check.elapsed() >= Duration::from_secs(2) {
            self.permissions = check_permissions();
            self.last_perm_check = Instant::now();
        }

        // Step 1: Fullscreen drag-to-select overlay.
        if self.phase == AppPhase::SelectingRegion {
            if let Some(rect) = show_region_selector(&ctx, &mut self.selector) {
                self.enter_capture_phase(rect);
            } else if !self.selector.active {
                self.return_to_configure();
            }
        }

        let (
            _running,
            automatic,
            status,
            tone,
            error,
            live_w,
            live_vp,
            live_h,
            segments_saved,
            saved_bytes,
            live_scale,
        ) = self.poll_worker_state();

        // Step 2: Transparent passthrough dashed border around active capture region.
        if self.phase == AppPhase::Capturing {
            if let Some(rect) = self.region {
                show_capture_frame(&ctx, rect, self.capture_session_id);
            }
            ctx.request_repaint_after(Duration::from_millis(80));
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.send_cmd(WorkerCommand::Cancel);
            } else if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.send_cmd(WorkerCommand::Finish);
            }
        }

        let panel_frame = egui::Frame::NONE
            .fill(BG_CANVAS)
            .inner_margin(Margin::symmetric(14, 12));

        // In Capturing phase, pin the speed switcher & action buttons inside a dedicated bottom
        // panel BEFORE CentralPanel so the live preview can NEVER push or occlude controls.
        if self.phase == AppPhase::Capturing {
            let footer_frame = egui::Frame::NONE.fill(BG_CANVAS).inner_margin(Margin {
                left: 14,
                right: 14,
                top: 6,
                bottom: 12,
            });
            egui::Panel::bottom("capturing_controls")
                .frame(footer_frame)
                .show_separator_line(false)
                .show(ui, |ui| {
                    self.ui_capturing_controls(ui, automatic, error.as_deref());
                });
        }

        egui::CentralPanel::default()
            .frame(panel_frame)
            .show(ui, |ui| {
                // Shared refined top bar (never jumps between phases!)
                self.ui_top_bar(ui, &ctx);
                ui.add_space(10.0);

                match self.phase {
                    AppPhase::Capturing => {
                        self.ui_capturing_view(
                            ui,
                            &status,
                            tone,
                            live_w,
                            live_vp,
                            live_h,
                            segments_saved,
                            saved_bytes,
                            live_scale,
                        );
                    }
                    AppPhase::Configure | AppPhase::SelectingRegion => {
                        self.ui_configure_view(ui, error.as_deref());
                    }
                }
            });
    }
}

impl ScrollShotApp {
    fn ui_top_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            theme::draw_app_badge(ui);
            ui.add_space(2.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("ScrollShot")
                            .size(16.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    egui::Frame::NONE
                        .fill(BG_ELEVATED)
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(5, 1))
                        .show(ui, |ui| {
                            ui.label(RichText::new("v0.1").size(10.0).color(TEXT_MUTED));
                        });
                });
                let subtitle = match self.phase {
                    AppPhase::Capturing => match self.direction {
                        ScrollDirection::Vertical => "第 2 步 · 纵向采集选区",
                        ScrollDirection::Horizontal => "第 2 步 · 横向采集选区",
                    },
                    AppPhase::SelectingRegion => "第 1 步 · 正在框选区域",
                    AppPhase::Configure => "无限制流式滚动截屏",
                };
                ui.label(RichText::new(subtitle).size(11.0).color(TEXT_MUTED));
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let pin_label = if self.always_on_top {
                    "置顶: 开"
                } else {
                    "置顶: 关"
                };
                if theme::chip_button(ui, pin_label, self.always_on_top).clicked() {
                    self.always_on_top = !self.always_on_top;
                    let level = if self.always_on_top {
                        egui::WindowLevel::AlwaysOnTop
                    } else {
                        egui::WindowLevel::Normal
                    };
                    ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn ui_capturing_view(
        &mut self,
        ui: &mut egui::Ui,
        status: &str,
        tone: StatusTone,
        live_w: usize,
        live_vp: usize,
        live_h: usize,
        segments_saved: usize,
        saved_bytes: u64,
        live_scale: f64,
    ) {
        // Single authoritative status pill
        let (pill_bg, pill_fg) = match tone {
            StatusTone::Auto => (ACCENT, Color32::WHITE),
            StatusTone::Manual | StatusTone::Ready => {
                (Color32::from_rgb(37, 99, 235), Color32::WHITE)
            }
            StatusTone::Realign => (AMBER, Color32::from_rgb(24, 24, 27)),
            StatusTone::Done => (EMERALD, Color32::WHITE),
            StatusTone::Warning => (DANGER, Color32::WHITE),
        };
        let content_w = ui.available_width().max(200.0);
        egui::Frame::NONE
            .fill(pill_bg)
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                let inner_w = (content_w - 20.0).max(160.0);
                ui.set_min_width(inner_w);
                ui.set_max_width(inner_w);
                ui.label(RichText::new(status).size(12.0).strong().color(pill_fg));
            });

        ui.add_space(8.0);

        // 3-column live telemetry cards
        let metrics = PageMetrics::compute(
            live_w.max(1),
            live_vp.max(1),
            live_h,
            self.current_split_mode(),
            self.current_page_basis(),
        );
        let is_horiz = self.direction == ScrollDirection::Horizontal;
        let pts = (live_h as f64 / live_scale).round() as usize;
        let gap = 7.0;
        let tile_w = ((content_w - gap * 2.0) / 3.0).max(80.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            theme::metric_tile(
                ui,
                tile_w,
                if is_horiz { "总宽度" } else { "总高度" },
                &format!("{live_h} px"),
                &format!("{pts} pt"),
            );
            theme::metric_tile(
                ui,
                tile_w,
                "换算页数",
                &format!("{:.1} 页", metrics.total_pages),
                self.page_basis_short_label(),
            );
            theme::metric_tile(
                ui,
                tile_w,
                "已落盘",
                &format!("{segments_saved} 段"),
                &format!("{:.1} MB", saved_bytes as f64 / (1024.0 * 1024.0)),
            );
        });

        ui.add_space(8.0);

        // Recessed live preview card — fills ONLY the remaining CentralPanel space above the
        // pinned bottom controls; never enlarges the window or clips/occludes buttons.
        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                theme::section_title(
                    ui,
                    if is_horiz {
                        "实时右侧预览"
                    } else {
                        "实时底部预览"
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(r) = self.region {
                        ui.label(
                            RichText::new(format!(
                                "选区 {}×{} pt",
                                r.width.round() as i32,
                                r.height.round() as i32
                            ))
                            .size(11.0)
                            .color(TEXT_MUTED),
                        );
                    }
                });
            });
            ui.add_space(4.0);
            egui::Frame::NONE
                .fill(BG_WELL)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(6))
                .show(ui, |ui| {
                    let box_w = (ui.available_width() - 2.0).max(80.0);
                    let box_h = (ui.available_height() - 2.0).max(48.0);
                    let (box_rect, _) =
                        ui.allocate_exact_size(Vec2::new(box_w, box_h), egui::Sense::hover());
                    if let Some(tex) = &self.preview_texture {
                        let size = tex.resolution_vec2();
                        if size.x > 0.0 && size.y > 0.0 {
                            let scale = (box_rect.width() / size.x).min(box_rect.height() / size.y);
                            let draw_size = size * scale;
                            let img_rect =
                                egui::Rect::from_center_size(box_rect.center(), draw_size);
                            ui.painter_at(box_rect).image(
                                tex.id(),
                                img_rect,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        }
                    }
                });
        });
    }

    fn ui_capturing_controls(&mut self, ui: &mut egui::Ui, automatic: bool, error: Option<&str>) {
        // Inline speed switcher (takes effect immediately!)
        ui.horizontal(|ui| {
            ui.label(RichText::new("节奏").size(12.0).color(TEXT_SECONDARY));
            if theme::segmented(
                ui,
                &mut self.scroll_speed,
                &[
                    (ScrollSpeed::Precise, "精准(表格)"),
                    (ScrollSpeed::Standard, "标准"),
                    (ScrollSpeed::Fast, "快速"),
                ],
            ) {
                self.send_cmd(WorkerCommand::SetSpeed(self.scroll_speed));
            }
        });

        ui.add_space(6.0);

        // Primary action controls
        let full_w = ui.available_width();
        let (auto_label, auto_fill) = if automatic {
            ("暂停自动滚动（切回手动）", AMBER)
        } else {
            ("开始自动滚动", ACCENT)
        };
        if theme::solid_button(ui, full_w, 36.0, auto_label, 14.0, auto_fill).clicked() {
            if !automatic && !check_permissions().accessibility {
                request_accessibility_permission();
                if let Ok(mut live) = self.live.lock() {
                    live.error = Some("自动滚动需要辅助功能权限，请授权后重试。".to_string());
                }
            } else {
                self.send_cmd(WorkerCommand::SetAutomatic(!automatic));
            }
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let gap = 7.0;
            let save_w = (full_w - gap * 2.0) * 0.44;
            let other_w = (full_w - save_w - gap * 2.0) * 0.5;
            ui.spacing_mut().item_spacing.x = gap;

            if theme::solid_button(ui, save_w, 32.0, "完成保存 ↵", 12.5, EMERALD).clicked() {
                self.send_cmd(WorkerCommand::Finish);
            }
            if theme::secondary_button(ui, other_w, 32.0, "重新框选").clicked() {
                self.reselect_after_cancel = true;
                self.send_cmd(WorkerCommand::Cancel);
            }
            if theme::secondary_button(ui, other_w, 32.0, "取消").clicked() {
                self.send_cmd(WorkerCommand::Cancel);
            }
        });

        if let Some(err) = error {
            ui.add_space(6.0);
            ui.colored_label(DANGER, err);
        }
    }

    fn ui_configure_view(&mut self, ui: &mut egui::Ui, error: Option<&str>) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // Missing permissions warning card
                if !self.permissions.screen_recording || !self.permissions.accessibility {
                    egui::Frame::NONE
                        .fill(AMBER_SOFT)
                        .stroke(Stroke::new(1.0, AMBER))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 9))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                if !self.permissions.screen_recording {
                                    ui.colored_label(AMBER, "需授予录屏权限");
                                    if theme::chip_button(ui, "去授权录屏", false).clicked() {
                                        request_screen_recording_permission();
                                    }
                                }
                                if !self.permissions.accessibility {
                                    ui.colored_label(AMBER, "自动滚动需辅助功能");
                                    if theme::chip_button(ui, "去授权辅助功能", false).clicked() {
                                        request_accessibility_permission();
                                    }
                                }
                            });
                        });
                    ui.add_space(10.0);
                }

                // Hero action card
                theme::card(ui, |ui| {
                    let full_w = ui.available_width();
                    if theme::solid_button(ui, full_w, 42.0, "框选截图区域", 15.0, ACCENT)
                        .clicked()
                    {
                        self.begin_region_selection();
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if let Some(prev) = self.region {
                            let label = format!(
                                "沿用上次 ({}×{} pt)",
                                prev.width.round() as i32,
                                prev.height.round() as i32
                            );
                            if theme::chip_button(ui, &label, false).clicked() {
                                self.enter_capture_phase(prev);
                            }
                        } else {
                            ui.label(
                                RichText::new("第 1 步划定选区，第 2 步开始手动或自动滚动")
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        }
                        if self.displays.len() > 1 {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    egui::ComboBox::from_id_salt("display_picker")
                                        .selected_text(format!(
                                            "显示器 {}",
                                            self.selected_display_idx + 1
                                        ))
                                        .show_ui(ui, |ui| {
                                            for (idx, d) in self.displays.iter().enumerate() {
                                                let label = format!(
                                                    "显示器 {} ({}×{})",
                                                    idx + 1,
                                                    d.bounds.width as i32,
                                                    d.bounds.height as i32
                                                );
                                                ui.selectable_value(
                                                    &mut self.selected_display_idx,
                                                    idx,
                                                    label,
                                                );
                                            }
                                        });
                                },
                            );
                        }
                    });
                });

                ui.add_space(10.0);

                // Segmentation & output card
                theme::card(ui, |ui| {
                    theme::section_title(ui, "滚动方向");
                    ui.add_space(5.0);
                    theme::segmented(
                        ui,
                        &mut self.direction,
                        &[
                            (ScrollDirection::Vertical, "纵向长图 ↓"),
                            (ScrollDirection::Horizontal, "横向宽图 →"),
                        ],
                    );

                    ui.add_space(10.0);
                    theme::section_title(ui, "输出格式");
                    ui.add_space(5.0);
                    theme::segmented(
                        ui,
                        &mut self.output_format,
                        &[
                            (OutputFormat::Png, "分段 PNG"),
                            (OutputFormat::Pdf, "多页 PDF"),
                            (OutputFormat::PngAndPdf, "PNG + PDF"),
                        ],
                    );

                    let is_horiz = self.direction == ScrollDirection::Horizontal;
                    ui.add_space(10.0);
                    theme::section_title(ui, "自动分段策略");
                    ui.add_space(5.0);
                    theme::segmented(
                        ui,
                        &mut self.split_kind,
                        &[
                            (SplitModeKind::Unlimited, "不限制"),
                            (SplitModeKind::ByPages, "按页数"),
                            (
                                SplitModeKind::ByHeight,
                                if is_horiz { "按宽度" } else { "按高度" },
                            ),
                            (SplitModeKind::ByFileSize, "按大小"),
                        ],
                    );

                    let disp = self.active_display();
                    let sample_rect = self
                        .region
                        .unwrap_or(ScreenRect::new(0.0, 0.0, 960.0, 700.0));
                    let raw_w = (sample_rect.width * disp.scale).round().max(1.0) as usize;
                    let raw_h = (sample_rect.height * disp.scale).round().max(1.0) as usize;
                    let (est_w, est_vp) = if is_horiz {
                        (raw_h, raw_w)
                    } else {
                        (raw_w, raw_h)
                    };

                    ui.add_space(8.0);
                    match self.split_kind {
                        SplitModeKind::Unlimited => {
                            ui.label(
                                RichText::new("整张连续导出不切段；数千行以上超长表建议开启分段以保持恒定内存。")
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        }
                        SplitModeKind::ByPages => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("每段").size(12.0).color(TEXT_SECONDARY));
                                ui.add(
                                    egui::DragValue::new(&mut self.pages_per_segment)
                                        .speed(0.25)
                                        .range(0.5..=100.0)
                                        .max_decimals(2)
                                        .suffix(" 页"),
                                );
                                for preset in [1.0, 3.0, 5.0] {
                                    let active = (self.pages_per_segment - preset).abs() < 0.01;
                                    if theme::chip_button(ui, &format!("{preset:.0}页"), active)
                                        .clicked()
                                    {
                                        self.pages_per_segment = preset;
                                    }
                                }
                            });
                            self.ui_page_basis_row(ui);
                            let metrics = PageMetrics::compute(
                                est_w,
                                est_vp,
                                0,
                                self.current_split_mode(),
                                self.current_page_basis(),
                            );
                            self.ui_conversion_hint(
                                ui,
                                &format!(
                                    "换算：每段 {:.2} 页 ≈ {} px（每页 {} px）",
                                    self.pages_per_segment,
                                    metrics.segment_target_px.unwrap_or(0),
                                    metrics.page_height_px
                                ),
                            );
                        }
                        SplitModeKind::ByHeight => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("每段").size(12.0).color(TEXT_SECONDARY));
                                ui.add(
                                    egui::DragValue::new(&mut self.height_limit_px)
                                        .speed(200)
                                        .range(500..=200_000)
                                        .suffix(" px"),
                                );
                                for preset in [10_000, 15_000, 20_000] {
                                    let active = self.height_limit_px == preset;
                                    if theme::chip_button(
                                        ui,
                                        &format!("{}k", preset / 1000),
                                        active,
                                    )
                                    .clicked()
                                    {
                                        self.height_limit_px = preset;
                                    }
                                }
                            });
                            self.ui_page_basis_row(ui);
                            let metrics = PageMetrics::compute(
                                est_w,
                                est_vp,
                                self.height_limit_px,
                                self.current_split_mode(),
                                self.current_page_basis(),
                            );
                            self.ui_conversion_hint(
                                ui,
                                &format!(
                                    "换算：{} px ≈ {:.2} 页（每页 {} px）",
                                    self.height_limit_px,
                                    metrics.segment_pages.unwrap_or(0.0),
                                    metrics.page_height_px
                                ),
                            );
                        }
                        SplitModeKind::ByFileSize => {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("上限").size(12.0).color(TEXT_SECONDARY));
                                ui.add(
                                    egui::DragValue::new(&mut self.file_size_mb)
                                        .speed(0.5)
                                        .range(0.2..=200.0)
                                        .max_decimals(1)
                                        .suffix(" MB"),
                                );
                                for preset in [2.0, 5.0, 10.0] {
                                    let active = (self.file_size_mb - preset).abs() < 0.05;
                                    if theme::chip_button(ui, &format!("{preset:.0}MB"), active)
                                        .clicked()
                                    {
                                        self.file_size_mb = preset;
                                    }
                                }
                            });
                            self.ui_page_basis_row(ui);
                            self.ui_conversion_hint(
                                ui,
                                "流式动态估算 PNG 压缩率，超限时自动二分找最佳切行",
                            );
                        }
                    }

                    if self.split_kind != SplitModeKind::Unlimited {
                        ui.add_space(6.0);
                        let seam_text = if is_horiz {
                            "智能空白缝切分（尽量不切穿文字或表格列）"
                        } else {
                            "智能空白缝切分（尽量不腰斩文字或表格行）"
                        };
                        ui.checkbox(
                            &mut self.smart_seam,
                            RichText::new(seam_text).size(12.0).color(TEXT_PRIMARY),
                        );
                    }
                });

                ui.add_space(10.0);

                // Scrolling & output directory card
                theme::card(ui, |ui| {
                    theme::section_title(ui, "自动滚动节奏");
                    ui.add_space(5.0);
                    theme::segmented(
                        ui,
                        &mut self.scroll_speed,
                        &[
                            (ScrollSpeed::Precise, "精准(表格)"),
                            (ScrollSpeed::Standard, "标准"),
                            (ScrollSpeed::Fast, "快速"),
                        ],
                    );

                    ui.add_space(10.0);
                    theme::section_title(ui, "保存目录");
                    ui.add_space(5.0);
                    egui::Frame::NONE
                        .fill(BG_WELL)
                        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(9, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let display_path = self.output_root.to_string_lossy().into_owned();
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::chip_button(ui, "打开", false).clicked() {
                                            Self::open_folder(&self.output_root);
                                        }
                                        if theme::chip_button(ui, "更改", false).clicked() {
                                            if let Some(dir) = rfd::FileDialog::new()
                                                .set_directory(&self.output_root)
                                                .pick_folder()
                                            {
                                                self.output_root = dir;
                                            }
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&display_path)
                                                            .size(11.5)
                                                            .monospace()
                                                            .color(TEXT_SECONDARY),
                                                    )
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    },
                                );
                            });
                        });
                });

                if let Some(err) = error {
                    ui.add_space(8.0);
                    ui.colored_label(DANGER, err);
                }

                // Last export summary card
                if let Some(summary) = &self.last_summary {
                    ui.add_space(10.0);
                    egui::Frame::NONE
                        .fill(EMERALD_SOFT)
                        .stroke(Stroke::new(1.0, EMERALD))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            let total_png: u64 =
                                summary.segments.iter().map(|s| s.png_bytes).sum();
                            let (cross_px, total_along_px, vp_axis_pts) = match summary.direction {
                                ScrollDirection::Vertical => (
                                    summary.width_px,
                                    summary.total_height_px,
                                    self.region.map(|r| r.height),
                                ),
                                ScrollDirection::Horizontal => (
                                    summary.total_height_px,
                                    summary.width_px,
                                    self.region.map(|r| r.width),
                                ),
                            };
                            let vp_px = vp_axis_pts
                                .map(|v| (v * self.active_display().scale).round() as usize)
                                .unwrap_or(1000);
                            let metrics = PageMetrics::compute(
                                cross_px.max(1),
                                vp_px.max(1),
                                total_along_px,
                                self.current_split_mode(),
                                self.current_page_basis(),
                            );
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "导出完成 · {} × {} px（约 {:.1} 页）",
                                            summary.width_px,
                                            summary.total_height_px,
                                            metrics.total_pages
                                        ))
                                        .size(12.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                    );
                                    let mut details = vec![format!("{} 段", summary.segments.len())];
                                    if total_png > 0 {
                                        details.push(format!(
                                            "PNG {:.2} MB",
                                            total_png as f64 / (1024.0 * 1024.0)
                                        ));
                                    }
                                    if summary.pdf_path.is_some() {
                                        details.push(format!(
                                            "PDF {:.2} MB",
                                            summary.pdf_bytes as f64 / (1024.0 * 1024.0)
                                        ));
                                    }
                                    ui.label(
                                        RichText::new(details.join(" · "))
                                            .size(11.5)
                                            .color(TEXT_SECONDARY),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if theme::solid_button(
                                            ui,
                                            74.0,
                                            28.0,
                                            "打开目录",
                                            11.5,
                                            EMERALD,
                                        )
                                        .clicked()
                                        {
                                            Self::open_folder(&summary.output_dir);
                                        }
                                    },
                                );
                            });
                        });
                }
            });
    }

    fn ui_page_basis_row(&mut self, ui: &mut egui::Ui) {
        let is_horiz = self.direction == ScrollDirection::Horizontal;
        ui.add_space(5.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if is_horiz { "页宽" } else { "页高" })
                    .size(12.0)
                    .color(TEXT_SECONDARY),
            );
            if theme::chip_button(ui, "A4 比例", self.page_basis_kind == PageBasisKind::A4)
                .clicked()
            {
                self.page_basis_kind = PageBasisKind::A4;
            }
            if theme::chip_button(
                ui,
                if is_horiz {
                    "选区屏宽"
                } else {
                    "选区屏高"
                },
                self.page_basis_kind == PageBasisKind::Viewport,
            )
            .clicked()
            {
                self.page_basis_kind = PageBasisKind::Viewport;
            }
            if theme::chip_button(ui, "自定义", self.page_basis_kind == PageBasisKind::Custom)
                .clicked()
            {
                self.page_basis_kind = PageBasisKind::Custom;
            }
            if self.page_basis_kind == PageBasisKind::Custom {
                ui.add(
                    egui::DragValue::new(&mut self.custom_page_px)
                        .speed(100)
                        .range(200..=50_000)
                        .suffix(" px"),
                );
            }
        });
    }

    fn ui_conversion_hint(&self, ui: &mut egui::Ui, text: &str) {
        ui.add_space(5.0);
        egui::Frame::NONE
            .fill(Color32::from_rgba_premultiplied(56, 189, 248, 22))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new(text).size(11.5).color(SKY));
            });
    }
}

fn downscale_preview(
    width: usize,
    height: usize,
    rgba: &[u8],
    max_width: usize,
) -> (usize, usize, Vec<u8>) {
    if width <= max_width || width == 0 || height == 0 {
        return (width, height, rgba.to_vec());
    }
    let out_w = max_width;
    let out_h = ((height as f64) * (out_w as f64 / width as f64))
        .round()
        .max(1.0) as usize;
    let mut out = vec![0u8; out_w * out_h * 4];
    for y in 0..out_h {
        let sy = (y * height / out_h).min(height - 1);
        for x in 0..out_w {
            let sx = (x * width / out_w).min(width - 1);
            let src = (sy * width + sx) * 4;
            let dst = (y * out_w + x) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (out_w, out_h, out)
}

struct CaptureLogger {
    file: Option<std::fs::File>,
}

impl CaptureLogger {
    fn open(dir: &PathBuf) -> Self {
        let _ = std::fs::create_dir_all(dir);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("capture.log"))
            .ok();
        Self { file }
    }

    fn log(&mut self, msg: &str) {
        if let Some(f) = self.file.as_mut() {
            let ts = Local::now().format("%H:%M:%S%.3f");
            let _ = writeln!(f, "[{ts}] {msg}");
        }
    }
}

fn run_capture_worker(
    region: ScreenRect,
    config: SegmentConfig,
    mut automatic: bool,
    speed: ScrollSpeed,
    cmd_rx: Receiver<WorkerCommand>,
    live: Arc<Mutex<LiveCaptureState>>,
    ctx: egui::Context,
) {
    let direction = config.direction;
    let is_horiz = direction == ScrollDirection::Horizontal;
    let orient = |frame: scrollshot_core::ScrollFrame| {
        if is_horiz {
            frame.transpose()
        } else {
            frame
        }
    };

    let mut logger = CaptureLogger::open(&config.output_dir);
    logger.log(&format!(
        "start region=({:.0},{:.0},{:.0}x{:.0}) dir={direction:?} speed={speed:?} split={:?} format={:?}",
        region.x, region.y, region.width, region.height, config.split_mode, config.format
    ));

    let fail = |msg: String, logger: &mut CaptureLogger| {
        logger.log(&format!("ERROR: {msg}"));
        if let Ok(mut s) = live.lock() {
            s.running = false;
            s.automatic = false;
            s.tone = StatusTone::Warning;
            s.error = Some(msg);
        }
        ctx.request_repaint();
    };

    let capturer = match create_capturer(region) {
        Ok(c) => c,
        Err(e) => {
            fail(e.to_string(), &mut logger);
            return;
        }
    };
    let display = capturer.display();

    let first_raw = match capturer.capture_frame() {
        Ok(f) => f,
        Err(e) => {
            fail(e.to_string(), &mut logger);
            return;
        }
    };
    let mut last_fp = first_raw.fingerprint();
    let raw_w = first_raw.width;
    let raw_h = first_raw.height;
    let first = orient(first_raw);
    let cross_px = first.width;
    let along_vp_px = first.height;
    logger.log(&format!(
        "first frame {}x{} px (oriented {}x{}, scale {:.1})",
        raw_w, raw_h, cross_px, along_vp_px, display.scale
    ));

    let mut stitcher = ScrollStitcher::new(first);
    let segmenter = match StreamingSegmenter::new(config, cross_px, along_vp_px) {
        Ok(s) => s,
        Err(e) => {
            fail(e.to_string(), &mut logger);
            return;
        }
    };

    // Dedicated async disk-writer thread so PNG/PDF encoding never stalls scrolling.
    let segments_saved = Arc::new(AtomicUsize::new(0));
    let saved_png_bytes = Arc::new(AtomicU64::new(0));
    let writer_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterTask>(4);
    {
        let mut seg = segmenter;
        let seg_count = Arc::clone(&segments_saved);
        let seg_bytes = Arc::clone(&saved_png_bytes);
        let werr = Arc::clone(&writer_err);
        std::thread::spawn(move || {
            while let Ok(task) = writer_rx.recv() {
                match task {
                    WriterTask::Push(rows) => match seg.push_rows(&rows) {
                        Ok(flushed) => {
                            if !flushed.is_empty() {
                                seg_count.store(seg.segments_saved(), Ordering::Relaxed);
                                seg_bytes.store(seg.total_png_bytes(), Ordering::Relaxed);
                            }
                        }
                        Err(e) => {
                            if let Ok(mut guard) = werr.lock() {
                                *guard = Some(e.to_string());
                            }
                            break;
                        }
                    },
                    WriterTask::Finish(reply) => {
                        let res = seg.finish().map_err(|e| e.to_string());
                        let _ = reply.send(res);
                        break;
                    }
                }
            }
        });
    }

    let mut planner = AutoScrollPlanner::with_speed(speed);
    let mut preview_rev: u64 = 1;
    let mut last_preview_time = Instant::now();
    let mut step_counter: usize = 0;

    {
        let preview = build_preview(&stitcher, along_vp_px, direction, preview_rev);
        if let Ok(mut s) = live.lock() {
            s.width_px = cross_px;
            s.viewport_px = along_vp_px;
            s.total_height_px = stitcher.total_height();
            s.status = if is_horiz {
                "就绪 · 框内向右滚动或开启自动滚动"
            } else {
                "就绪 · 框内向下滚动或开启自动滚动"
            }
            .to_string();
            s.tone = StatusTone::Ready;
            s.preview = Some(preview);
        }
        ctx.request_repaint();
    }

    let mut cancelled = false;
    let mut manual_lost_streak: usize = 0;
    let mut last_manual_log = Instant::now() - Duration::from_secs(1);

    'capture: loop {
        if let Some(err) = writer_err.lock().ok().and_then(|g| g.clone()) {
            fail(format!("后台写盘失败: {err}"), &mut logger);
            return;
        }

        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WorkerCommand::SetAutomatic(enable) => {
                    automatic = enable;
                    if automatic {
                        planner.reset();
                        warp_cursor_to(region.mid_x(), region.mid_y());
                        logger.log("automatic scrolling enabled");
                    } else {
                        logger.log("automatic scrolling paused -> manual");
                    }
                    if let Ok(mut s) = live.lock() {
                        s.automatic = automatic;
                        s.tone = if automatic {
                            StatusTone::Auto
                        } else {
                            StatusTone::Manual
                        };
                        s.status = if automatic {
                            if is_horiz {
                                "正在向右自动滚动…"
                            } else {
                                "正在向下自动滚动…"
                            }
                            .to_string()
                        } else if is_horiz {
                            "手动模式 · 在框内向右滚动".to_string()
                        } else {
                            "手动模式 · 在框内向下滚动".to_string()
                        };
                    }
                    ctx.request_repaint();
                }
                WorkerCommand::SetSpeed(new_speed) => {
                    planner.set_speed(new_speed);
                    logger.log(&format!("speed switched to {new_speed:?}"));
                }
                WorkerCommand::Finish => break 'capture,
                WorkerCommand::Cancel => {
                    cancelled = true;
                    break 'capture;
                }
            }
        }

        if automatic {
            let along_points = if is_horiz {
                region.width
            } else {
                region.height
            };
            let action =
                planner.next_action(along_points, stitcher.scrollable_height(), display.scale);
            let expected = match action {
                AutoScrollAction::ScrollDown { points } => {
                    if is_horiz {
                        post_scroll_horizontal_pixels(region.mid_x(), region.mid_y(), -points);
                    } else {
                        post_scroll_pixels(region.mid_x(), region.mid_y(), -points);
                    }
                    Some((points as f64 * display.scale).round() as usize)
                }
                AutoScrollAction::Backtrack { points } => {
                    logger.log(&format!(
                        "backtrack {} pt (gain={:.2})",
                        points,
                        planner.scroll_gain()
                    ));
                    if is_horiz {
                        post_scroll_horizontal_pixels(region.mid_x(), region.mid_y(), points);
                    } else {
                        post_scroll_pixels(region.mid_x(), region.mid_y(), points);
                    }
                    None
                }
            };

            match capturer.wait_for_scroll_settle(last_fp, 480, 95, 300) {
                Ok(Some(frame)) => {
                    last_fp = frame.fingerprint();
                    let mut step = stitcher.add(orient(frame), expected);

                    if step == StitchStep::LostTrack {
                        logger.log(&format!(
                            "transient LostTrack at len={}, retrying settled capture ({:?})",
                            stitcher.total_height(),
                            stitcher.last_failure()
                        ));
                        std::thread::sleep(Duration::from_millis(200));
                        if let Ok(retry_frame) = capturer.capture_frame() {
                            last_fp = retry_frame.fingerprint();
                            step = stitcher.add(orient(retry_frame), expected);
                        }
                    }

                    if stitcher.stable_row_count() > 0 {
                        let rows = stitcher.drain_stable_rows(usize::MAX);
                        let _ = writer_tx.send(WriterTask::Push(rows));
                    }

                    step_counter += 1;
                    if step_counter.is_multiple_of(25) || !matches!(step, StitchStep::Grew(_)) {
                        logger.log(&format!(
                            "step#{step_counter} action={action:?} result={step:?} len={} scrollable={} gain={:.2} fail={:?}",
                            stitcher.total_height(),
                            stitcher.scrollable_height(),
                            planner.scroll_gain(),
                            stitcher.last_failure()
                        ));
                    }

                    let outcome = planner.record(step, expected);
                    let (status_msg, status_tone) = match outcome {
                        AutoScrollOutcome::Continue => (
                            if is_horiz {
                                "正在向右自动滚动…"
                            } else {
                                "正在向下自动滚动…"
                            }
                            .to_string(),
                            StatusTone::Auto,
                        ),
                        AutoScrollOutcome::Realign => {
                            ("正在自动微调对齐…".to_string(), StatusTone::Realign)
                        }
                        AutoScrollOutcome::ReachedEnd => {
                            automatic = false;
                            logger.log("reached end of content");
                            (
                                if is_horiz {
                                    "已滚动到最右 · 可点击完成保存"
                                } else {
                                    "已滚动到底 · 可点击完成保存"
                                }
                                .to_string(),
                                StatusTone::Done,
                            )
                        }
                        AutoScrollOutcome::LostTrack => {
                            automatic = false;
                            logger.log(&format!(
                                "auto paused on LostTrack: {:?}",
                                stitcher.last_failure()
                            ));
                            (
                                "跟丢位置已暂停 · 可略微回滚续接或完成保存".to_string(),
                                StatusTone::Warning,
                            )
                        }
                    };
                    sync_live(
                        &live,
                        &stitcher,
                        direction,
                        segments_saved.load(Ordering::Relaxed),
                        saved_png_bytes.load(Ordering::Relaxed),
                        automatic,
                        status_msg,
                        status_tone,
                        &mut last_preview_time,
                        &mut preview_rev,
                        &ctx,
                    );
                }
                Ok(None) => {
                    if expected.is_some()
                        && planner.record_no_frame() == AutoScrollOutcome::ReachedEnd
                    {
                        automatic = false;
                        logger.log("reached end (3 no-frame ticks)");
                        sync_live(
                            &live,
                            &stitcher,
                            direction,
                            segments_saved.load(Ordering::Relaxed),
                            saved_png_bytes.load(Ordering::Relaxed),
                            automatic,
                            if is_horiz {
                                "已滚动到最右 · 可点击完成保存"
                            } else {
                                "已滚动到底 · 可点击完成保存"
                            }
                            .to_string(),
                            StatusTone::Done,
                            &mut last_preview_time,
                            &mut preview_rev,
                            &ctx,
                        );
                    }
                }
                Err(e) => {
                    fail(e.to_string(), &mut logger);
                    return;
                }
            }
        } else {
            match capturer.capture_frame() {
                Ok(frame) => {
                    let fp = frame.fingerprint();
                    if fp == last_fp {
                        std::thread::sleep(Duration::from_millis(12));
                        continue;
                    }
                    last_fp = fp;
                    let step = stitcher.add(orient(frame), None);
                    if stitcher.stable_row_count() > 0 {
                        let rows = stitcher.drain_stable_rows(usize::MAX);
                        let _ = writer_tx.send(WriterTask::Push(rows));
                    }
                    let (status_msg, status_tone) = match step {
                        StitchStep::LostTrack => {
                            manual_lost_streak += 1;
                            if last_manual_log.elapsed() >= Duration::from_millis(500) {
                                last_manual_log = Instant::now();
                                logger.log(&format!(
                                    "manual LostTrack streak={manual_lost_streak} len={} fail={:?}",
                                    stitcher.total_height(),
                                    stitcher.last_failure()
                                ));
                            }
                            if manual_lost_streak >= 2 {
                                (
                                    if is_horiz {
                                        "跟丢了位置 · 请往左回滚一点再慢些往右滚"
                                    } else {
                                        "跟丢了位置 · 请往回滚一点再慢些往下滚"
                                    }
                                    .to_string(),
                                    StatusTone::Warning,
                                )
                            } else {
                                ("手动滚动中…".to_string(), StatusTone::Manual)
                            }
                        }
                        StitchStep::ScrolledUp(_) => {
                            manual_lost_streak = 0;
                            (
                                if is_horiz {
                                    "已向左回滚 · 继续向右滚动可续接"
                                } else {
                                    "已向上回滚 · 继续向下滚动可续接"
                                }
                                .to_string(),
                                StatusTone::Realign,
                            )
                        }
                        _ => {
                            manual_lost_streak = 0;
                            ("手动滚动中…".to_string(), StatusTone::Manual)
                        }
                    };
                    sync_live(
                        &live,
                        &stitcher,
                        direction,
                        segments_saved.load(Ordering::Relaxed),
                        saved_png_bytes.load(Ordering::Relaxed),
                        false,
                        status_msg,
                        status_tone,
                        &mut last_preview_time,
                        &mut preview_rev,
                        &ctx,
                    );
                }
                Err(e) => {
                    fail(e.to_string(), &mut logger);
                    return;
                }
            }
        }
    }

    if cancelled {
        logger.log("cancelled by user");
        drop(writer_tx);
        if let Ok(mut s) = live.lock() {
            s.running = false;
            s.automatic = false;
            s.tone = StatusTone::Ready;
            s.status = "已取消".to_string();
        }
        ctx.request_repaint();
        return;
    }

    let (_, remaining_rgba) = stitcher.finish();
    if !remaining_rgba.is_empty() {
        let _ = writer_tx.send(WriterTask::Push(remaining_rgba));
    }
    let (reply_tx, reply_rx) = mpsc::channel();
    let _ = writer_tx.send(WriterTask::Finish(reply_tx));
    match reply_rx.recv() {
        Ok(Ok(summary)) => {
            logger.log(&format!(
                "finished: {}x{} px, {} segments, pdf_bytes={}",
                summary.width_px,
                summary.total_height_px,
                summary.segments.len(),
                summary.pdf_bytes
            ));
            if let Ok(mut s) = live.lock() {
                s.running = false;
                s.automatic = false;
                s.total_height_px = match direction {
                    ScrollDirection::Vertical => summary.total_height_px,
                    ScrollDirection::Horizontal => summary.width_px,
                };
                s.segments_saved = summary.segments.len();
                s.saved_png_bytes = summary.segments.iter().map(|seg| seg.png_bytes).sum();
                s.tone = StatusTone::Done;
                s.status = "已完成保存".to_string();
                s.summary = Some(summary);
            }
            ctx.request_repaint();
        }
        Ok(Err(e)) => fail(e, &mut logger),
        Err(_) => fail("后台写盘线程提前退出".to_string(), &mut logger),
    }
}

fn build_preview(
    stitcher: &ScrollStitcher,
    max_along: usize,
    direction: ScrollDirection,
    revision: u64,
) -> PreviewSnapshot {
    let (pw, ph, prgba) = stitcher.preview_bottom_rgba(max_along);
    let (vw, vh, vrgba) = match direction {
        ScrollDirection::Vertical => (pw, ph, prgba),
        ScrollDirection::Horizontal => transpose_rgba(pw, ph, &prgba),
    };
    let (dw, dh, drgba) = downscale_preview(vw, vh, &vrgba, 420);
    PreviewSnapshot {
        width: dw,
        height: dh,
        rgba: drgba,
        revision,
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_live(
    live: &Arc<Mutex<LiveCaptureState>>,
    stitcher: &ScrollStitcher,
    direction: ScrollDirection,
    segments_saved: usize,
    saved_png_bytes: u64,
    automatic: bool,
    status: String,
    tone: StatusTone,
    last_preview_time: &mut Instant,
    preview_rev: &mut u64,
    ctx: &egui::Context,
) {
    let preview = if last_preview_time.elapsed() >= Duration::from_millis(250) {
        *last_preview_time = Instant::now();
        *preview_rev += 1;
        Some(build_preview(
            stitcher,
            stitcher.viewport_height() * 2,
            direction,
            *preview_rev,
        ))
    } else {
        None
    };

    if let Ok(mut s) = live.lock() {
        s.automatic = automatic;
        s.status = status;
        s.tone = tone;
        s.total_height_px = stitcher.total_height();
        s.segments_saved = segments_saved;
        s.saved_png_bytes = saved_png_bytes;
        if let Some(p) = preview {
            s.preview = Some(p);
        }
    }
    ctx.request_repaint();
}
