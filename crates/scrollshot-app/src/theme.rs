use eframe::egui::{
    self, Color32, CornerRadius, Margin, RichText, Shadow, Stroke, StrokeKind, Vec2,
};

pub const BG_CANVAS: Color32 = Color32::from_rgb(18, 19, 24);
pub const BG_CARD: Color32 = Color32::from_rgb(26, 28, 36);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(34, 37, 48);
pub const BG_WELL: Color32 = Color32::from_rgb(14, 15, 20);

pub const BORDER_SUBTLE: Color32 = Color32::from_rgba_premultiplied(255, 255, 255, 20);
pub const BORDER_STRONG: Color32 = Color32::from_rgba_premultiplied(255, 255, 255, 36);

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(243, 244, 248);
pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 160, 178);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(108, 114, 132);

pub const ACCENT: Color32 = Color32::from_rgb(236, 72, 153);
pub const ACCENT_SOFT: Color32 = Color32::from_rgba_premultiplied(236, 72, 153, 34);
pub const SKY: Color32 = Color32::from_rgb(56, 189, 248);
pub const EMERALD: Color32 = Color32::from_rgb(16, 185, 129);
pub const EMERALD_SOFT: Color32 = Color32::from_rgba_premultiplied(16, 185, 129, 32);
pub const AMBER: Color32 = Color32::from_rgb(245, 158, 11);
pub const AMBER_SOFT: Color32 = Color32::from_rgba_premultiplied(245, 158, 11, 30);
pub const DANGER: Color32 = Color32::from_rgb(239, 68, 68);

pub fn apply_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    let mut style = (*ctx.style_of(egui::Theme::Dark)).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.interact_size.y = 26.0;

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_CANVAS;
    visuals.window_fill = BG_CARD;
    visuals.extreme_bg_color = BG_WELL;
    visuals.faint_bg_color = BG_ELEVATED;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.hyperlink_color = SKY;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0, Color32::WHITE);

    let r = CornerRadius::same(7);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = BG_CARD;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = r;

    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.weak_bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = r;

    visuals.widgets.hovered.bg_fill = Color32::from_rgb(46, 50, 64);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(46, 50, 64);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = r;

    visuals.widgets.active.bg_fill = Color32::from_rgb(56, 61, 78);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(56, 61, 78);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = r;

    visuals.window_shadow = Shadow {
        offset: [0, 8],
        blur: 20,
        spread: 0,
        color: Color32::from_rgba_unmultiplied(0, 0, 0, 110),
    };

    style.visuals = visuals;
    ctx.set_style_of(egui::Theme::Dark, style);
}

/// Elevated dark card container with consistent padding and hairline border.
pub fn card(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(Margin::symmetric(13, 11))
        .show(ui, add_contents);
}

/// Section title label inside a card.
pub fn section_title(ui: &mut egui::Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(12.5)
            .strong()
            .color(TEXT_SECONDARY),
    );
}

/// macOS-style segmented pill selector spanning the available width.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    egui::Frame::NONE
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            let count = options.len().max(1) as f32;
            let gap = 3.0;
            let item_w = ((ui.available_width() - gap * (count - 1.0) - 1.0) / count).max(40.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for &(value, label) in options {
                    let selected = *current == value;
                    let fill = if selected {
                        Color32::from_rgb(50, 54, 70)
                    } else {
                        Color32::TRANSPARENT
                    };
                    let text_color = if selected {
                        Color32::WHITE
                    } else {
                        TEXT_SECONDARY
                    };
                    let btn = egui::Button::new(RichText::new(label).size(12.0).color(text_color))
                        .fill(fill)
                        .stroke(if selected {
                            Stroke::new(1.0, BORDER_STRONG)
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(CornerRadius::same(6));
                    if ui.add_sized([item_w, 25.0], btn).clicked() && !selected {
                        *current = value;
                        changed = true;
                    }
                }
            });
        });
    changed
}

/// Full-width or fixed-width solid accent button.
pub fn solid_button(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    label: &str,
    font_size: f32,
    fill: Color32,
) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(label)
            .size(font_size)
            .strong()
            .color(Color32::WHITE),
    )
    .fill(fill)
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(9));
    ui.add_sized([width, height], btn)
}

/// Subtle ghost/secondary button.
pub fn secondary_button(ui: &mut egui::Ui, width: f32, height: f32, label: &str) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).size(12.5).color(TEXT_PRIMARY))
        .fill(BG_ELEVATED)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8));
    ui.add_sized([width, height], btn)
}

/// Small preset chip button.
pub fn chip_button(ui: &mut egui::Ui, label: &str, active: bool) -> egui::Response {
    let btn = egui::Button::new(RichText::new(label).size(11.5).color(if active {
        Color32::WHITE
    } else {
        TEXT_SECONDARY
    }))
    .fill(if active { ACCENT_SOFT } else { BG_ELEVATED })
    .stroke(Stroke::new(
        1.0,
        if active { ACCENT } else { BORDER_SUBTLE },
    ))
    .corner_radius(CornerRadius::same(6));
    ui.add(btn)
}

/// Compact telemetry stat card for live capture view.
pub fn metric_tile(ui: &mut egui::Ui, width: f32, title: &str, primary: &str, sub: &str) {
    egui::Frame::NONE
        .fill(BG_WELL)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(9, 7))
        .show(ui, |ui| {
            // Account for inner_margin(9)*2 + stroke(1)*2 = 20px so 3 tiles never exceed parent width.
            let inner_w = (width - 20.0).max(50.0);
            ui.set_min_width(inner_w);
            ui.set_max_width(inner_w);
            ui.label(RichText::new(title).size(10.5).color(TEXT_MUTED));
            ui.add(
                egui::Label::new(
                    RichText::new(primary)
                        .size(14.5)
                        .strong()
                        .color(TEXT_PRIMARY),
                )
                .truncate(),
            );
            ui.add(
                egui::Label::new(RichText::new(sub).size(10.5).color(TEXT_SECONDARY)).truncate(),
            );
        });
}

/// Draws a tiny stylized app emblem in the top header.
pub fn draw_app_badge(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7), ACCENT);
    let inner = rect.shrink(5.5);
    p.rect_stroke(
        inner,
        CornerRadius::same(2),
        Stroke::new(1.6, Color32::WHITE),
        StrokeKind::Inside,
    );
    let cx = rect.center().x;
    let cy = rect.center().y;
    p.line_segment(
        [egui::pos2(cx, cy - 3.5), egui::pos2(cx, cy + 3.0)],
        Stroke::new(1.7, Color32::WHITE),
    );
    p.line_segment(
        [egui::pos2(cx - 2.8, cy + 0.8), egui::pos2(cx, cy + 3.6)],
        Stroke::new(1.7, Color32::WHITE),
    );
    p.line_segment(
        [egui::pos2(cx + 2.8, cy + 0.8), egui::pos2(cx, cy + 3.6)],
        Stroke::new(1.7, Color32::WHITE),
    );
}
