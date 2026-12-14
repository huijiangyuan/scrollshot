use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Vec2};
use scrollshot_platform::{lock_overlay_window, mouse_location, DisplayInfo, ScreenRect};

use crate::theme::ACCENT;

const SELECTOR_WINDOW_TITLE: &str = "选择滚动截屏区域";
const CAPTURE_FRAME_TITLE: &str = "ScrollShot Frame";

#[derive(Default)]
pub struct RegionSelectorState {
    pub active: bool,
    pub display: Option<DisplayInfo>,
    session_id: u64,
    drag_start_local: Option<Pos2>,
    drag_current_local: Option<Pos2>,
    drag_start_global: Option<(f64, f64)>,
    drag_current_global: Option<(f64, f64)>,
}

impl RegionSelectorState {
    pub fn start(&mut self, display: DisplayInfo) {
        self.session_id = self.session_id.wrapping_add(1);
        self.active = true;
        self.display = Some(display);
        self.drag_start_local = None;
        self.drag_current_local = None;
        self.drag_start_global = None;
        self.drag_current_global = None;
    }

    pub fn cancel(&mut self) {
        self.active = false;
        self.drag_start_local = None;
        self.drag_current_local = None;
        self.drag_start_global = None;
        self.drag_current_global = None;
    }
}

/// Renders a fullscreen transparent drag-to-select overlay on the target display.
/// Uses OS ground-truth Quartz global cursor coordinates (`mouse_location()`) so
/// menu-bar / notch offsets and multi-monitor origins never cause selection jumps.
pub fn show_region_selector(
    ctx: &egui::Context,
    state: &mut RegionSelectorState,
) -> Option<ScreenRect> {
    if !state.active {
        return None;
    }
    let Some(display) = state.display else {
        state.active = false;
        return None;
    };

    let mut committed: Option<ScreenRect> = None;
    let mut cancelled = false;

    let id = egui::ViewportId::from_hash_of(("scrollshot_region_selector", state.session_id));
    let builder = egui::ViewportBuilder::default()
        .with_title(SELECTOR_WINDOW_TITLE)
        .with_position([display.bounds.x as f32, display.bounds.y as f32])
        .with_inner_size([display.bounds.width as f32, display.bounds.height as f32])
        .with_decorations(false)
        .with_resizable(false)
        .with_movable_by_background(false)
        .with_transparent(true)
        .with_has_shadow(false)
        .with_active(true)
        .with_always_on_top();

    ctx.show_viewport_immediate(id, builder, |ui, _class| {
        lock_overlay_window(SELECTOR_WINDOW_TITLE, display.bounds, false);

        if ui.input(|i| i.key_pressed(egui::Key::Escape) || i.viewport().close_requested()) {
            cancelled = true;
            return;
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let full_rect = ui.max_rect();
                // Explicitly consume clicks & drags across the entire overlay surface.
                let _ = ui.allocate_rect(full_rect, egui::Sense::click_and_drag());
                ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);

                let (pressed, down, released, press_origin, latest_pos, inner_rect) =
                    ui.input(|i| {
                        (
                            i.pointer.primary_pressed(),
                            i.pointer.primary_down(),
                            i.pointer.primary_released(),
                            i.pointer.press_origin(),
                            i.pointer.latest_pos(),
                            i.viewport().inner_rect,
                        )
                    });

                let cur_g = mouse_location();
                let cur_local = inner_rect
                    .map(|ir| Pos2::new((cur_g.0 as f32) - ir.min.x, (cur_g.1 as f32) - ir.min.y))
                    .or(latest_pos);

                // Start immediately on button down (no egui drag-threshold delay/jump).
                if pressed || (down && state.drag_start_local.is_none()) {
                    let local = cur_local.or(press_origin);
                    if let Some(l) = local {
                        state.drag_start_local = Some(l);
                        state.drag_current_local = Some(l);
                        state.drag_start_global = Some(cur_g);
                        state.drag_current_global = Some(cur_g);
                    }
                } else if down {
                    state.drag_current_global = Some(cur_g);
                    if let Some(l) = cur_local {
                        state.drag_current_local = Some(l);
                    }
                    ui.ctx().request_repaint();
                } else {
                    // Keep subtle hover crosshair responsive before drag begins.
                    ui.ctx().request_repaint();
                }

                if released {
                    if let Some(start_g) = state.drag_start_global {
                        let end_g = cur_g;
                        let b = display.bounds;
                        let x0 = start_g.0.min(end_g.0).clamp(b.x, b.x + b.width).round();
                        let y0 = start_g.1.min(end_g.1).clamp(b.y, b.y + b.height).round();
                        let x1 = start_g.0.max(end_g.0).clamp(b.x, b.x + b.width).round();
                        let y1 = start_g.1.max(end_g.1).clamp(b.y, b.y + b.height).round();
                        let w = x1 - x0;
                        let h = y1 - y0;
                        if w >= 40.0 && h >= 40.0 {
                            committed = Some(ScreenRect::new(x0, y0, w, h));
                        } else {
                            state.drag_start_local = None;
                            state.drag_current_local = None;
                            state.drag_start_global = None;
                            state.drag_current_global = None;
                        }
                    }
                }

                let painter = ui.painter();
                let scrim = Color32::from_rgba_unmultiplied(8, 10, 16, 86);

                if let (Some(a), Some(b)) = (state.drag_start_local, state.drag_current_local) {
                    let sel = Rect::from_two_pos(a, b).intersect(full_rect);
                    // 4 surrounding scrim bands leave selection interior 100% crisp and clear.
                    painter.rect_filled(
                        Rect::from_min_max(full_rect.min, Pos2::new(full_rect.max.x, sel.min.y)),
                        CornerRadius::ZERO,
                        scrim,
                    );
                    painter.rect_filled(
                        Rect::from_min_max(Pos2::new(full_rect.min.x, sel.max.y), full_rect.max),
                        CornerRadius::ZERO,
                        scrim,
                    );
                    painter.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(full_rect.min.x, sel.min.y),
                            Pos2::new(sel.min.x, sel.max.y),
                        ),
                        CornerRadius::ZERO,
                        scrim,
                    );
                    painter.rect_filled(
                        Rect::from_min_max(
                            Pos2::new(sel.max.x, sel.min.y),
                            Pos2::new(full_rect.max.x, sel.max.y),
                        ),
                        CornerRadius::ZERO,
                        scrim,
                    );

                    painter.rect_stroke(
                        sel,
                        CornerRadius::ZERO,
                        Stroke::new(2.0, ACCENT),
                        StrokeKind::Outside,
                    );
                    draw_corner_handles(painter, sel, 12.0, Stroke::new(3.0, Color32::WHITE));

                    let (gw, gh) = match (state.drag_start_global, state.drag_current_global) {
                        (Some(sg), Some(eg)) => {
                            ((eg.0 - sg.0).abs().round(), (eg.1 - sg.1).abs().round())
                        }
                        _ => (sel.width() as f64, sel.height() as f64),
                    };
                    let pw = (gw * display.scale).round() as i64;
                    let ph = (gh * display.scale).round() as i64;
                    let label = format!("{} × {} pt   ({} × {} px)", gw as i64, gh as i64, pw, ph);
                    let galley = painter.layout_no_wrap(
                        label,
                        egui::FontId::proportional(12.5),
                        Color32::WHITE,
                    );
                    let badge_size = galley.size() + Vec2::new(18.0, 10.0);
                    let badge_pos = Pos2::new(
                        sel.min
                            .x
                            .clamp(12.0, (full_rect.width() - badge_size.x - 12.0).max(12.0)),
                        if sel.min.y > badge_size.y + 10.0 {
                            sel.min.y - badge_size.y - 8.0
                        } else {
                            sel.min.y + 10.0
                        },
                    );
                    let bg = Rect::from_min_size(badge_pos, badge_size);
                    painter.rect_filled(
                        bg,
                        CornerRadius::same(7),
                        Color32::from_rgba_unmultiplied(18, 20, 26, 232),
                    );
                    painter.rect_stroke(
                        bg,
                        CornerRadius::same(7),
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 36)),
                        StrokeKind::Inside,
                    );
                    painter.galley(badge_pos + Vec2::new(9.0, 5.0), galley, Color32::WHITE);
                } else {
                    painter.rect_filled(full_rect, CornerRadius::ZERO, scrim);
                    // Subtle crosshair alignment guides following the cursor.
                    if let Some(p) = cur_local {
                        if full_rect.contains(p) {
                            let guide = Stroke::new(
                                1.0,
                                Color32::from_rgba_unmultiplied(255, 255, 255, 70),
                            );
                            painter.line_segment(
                                [
                                    Pos2::new(full_rect.min.x, p.y),
                                    Pos2::new(full_rect.max.x, p.y),
                                ],
                                guide,
                            );
                            painter.line_segment(
                                [
                                    Pos2::new(p.x, full_rect.min.y),
                                    Pos2::new(p.x, full_rect.max.y),
                                ],
                                guide,
                            );
                        }
                    }

                    // Sleek top-center glass instruction pill.
                    let hint = "拖拽鼠标框选滚动截屏区域 · 松手确认 · Esc 取消";
                    let galley = painter.layout_no_wrap(
                        hint.to_owned(),
                        egui::FontId::proportional(14.0),
                        Color32::WHITE,
                    );
                    let pill_size = galley.size() + Vec2::new(28.0, 16.0);
                    let bg = Rect::from_center_size(
                        Pos2::new(full_rect.center().x, full_rect.min.y + 52.0),
                        pill_size,
                    );
                    painter.rect_filled(
                        bg,
                        CornerRadius::same(18),
                        Color32::from_rgba_unmultiplied(18, 20, 26, 232),
                    );
                    painter.rect_stroke(
                        bg,
                        CornerRadius::same(18),
                        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 40)),
                        StrokeKind::Inside,
                    );
                    painter.galley(bg.min + Vec2::new(14.0, 8.0), galley, Color32::WHITE);
                }
            });
    });

    if cancelled {
        state.cancel();
        return None;
    }
    if committed.is_some() {
        state.cancel();
    }
    committed
}

/// Renders a non-interactive dashed border around the active capture region.
/// Aligns drawing to the actual OS `inner_rect` so menu-bar clamping never causes drift.
pub fn show_capture_frame(ctx: &egui::Context, rect: ScreenRect, session_id: u64) {
    let pad = 4.0_f32;
    let frame_rect = ScreenRect::new(
        rect.x - pad as f64,
        rect.y - pad as f64,
        rect.width + (pad as f64) * 2.0,
        rect.height + (pad as f64) * 2.0,
    );
    let id = egui::ViewportId::from_hash_of(("scrollshot_capture_frame", session_id));
    let builder = egui::ViewportBuilder::default()
        .with_title(CAPTURE_FRAME_TITLE)
        .with_position([frame_rect.x as f32, frame_rect.y as f32])
        .with_inner_size([frame_rect.width as f32, frame_rect.height as f32])
        .with_decorations(false)
        .with_resizable(false)
        .with_movable_by_background(false)
        .with_transparent(true)
        .with_has_shadow(false)
        .with_always_on_top()
        .with_mouse_passthrough(true);

    ctx.show_viewport_immediate(id, builder, |ui, _class| {
        lock_overlay_window(CAPTURE_FRAME_TITLE, frame_rect, true);
        let inner_rect = ui.input(|i| i.viewport().inner_rect);
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                let bounds = if let Some(ir) = inner_rect {
                    Rect::from_min_size(
                        Pos2::new(
                            (rect.x as f32) - ir.min.x - 1.5,
                            (rect.y as f32) - ir.min.y - 1.5,
                        ),
                        Vec2::new((rect.width as f32) + 3.0, (rect.height as f32) + 3.0),
                    )
                    .intersect(ui.max_rect().shrink(1.0))
                } else {
                    ui.max_rect().shrink(2.0)
                };
                draw_dashed_rect(ui.painter(), bounds, Stroke::new(2.5, ACCENT), 10.0, 6.0);
                draw_corner_handles(ui.painter(), bounds, 10.0, Stroke::new(3.0, ACCENT));
            });
    });
}

fn draw_corner_handles(painter: &egui::Painter, rect: Rect, len: f32, stroke: Stroke) {
    let l = len.min(rect.width() * 0.25).min(rect.height() * 0.25);
    let corners = [
        (rect.left_top(), Vec2::new(l, 0.0), Vec2::new(0.0, l)),
        (rect.right_top(), Vec2::new(-l, 0.0), Vec2::new(0.0, l)),
        (rect.left_bottom(), Vec2::new(l, 0.0), Vec2::new(0.0, -l)),
        (rect.right_bottom(), Vec2::new(-l, 0.0), Vec2::new(0.0, -l)),
    ];
    for (pt, dx, dy) in corners {
        painter.line_segment([pt, pt + dx], stroke);
        painter.line_segment([pt, pt + dy], stroke);
    }
}

fn draw_dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke, dash: f32, gap: f32) {
    let edges = [
        (rect.left_top(), rect.right_top()),
        (rect.right_top(), rect.right_bottom()),
        (rect.right_bottom(), rect.left_bottom()),
        (rect.left_bottom(), rect.left_top()),
    ];
    for (start, end) in edges {
        let delta = end - start;
        let len = delta.length();
        if len <= 0.0 {
            continue;
        }
        let dir = delta / len;
        let mut t = 0.0;
        while t < len {
            let seg_end = (t + dash).min(len);
            painter.line_segment([start + dir * t, start + dir * seg_end], stroke);
            t += dash + gap;
        }
    }
}
