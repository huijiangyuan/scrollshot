mod app;
mod overlay;
mod theme;

use std::sync::Arc;

use eframe::egui;

fn install_cjk_fonts(ctx: &egui::Context) {
    let candidates = [
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "macos_cjk".to_owned(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                family.push("macos_cjk".to_owned());
            }
            if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                family.push("macos_cjk".to_owned());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn build_app_icon() -> Arc<egui::IconData> {
    let size: usize = 256;
    let mut rgba = vec![0u8; size * size * 4];
    let cx = size as f32 * 0.5;
    let cy = size as f32 * 0.5;
    let radius = size as f32 * 0.44;
    let corner = size as f32 * 0.22;

    for y in 0..size {
        for x in 0..size {
            let dx = ((x as f32 - cx).abs() - (radius - corner)).max(0.0);
            let dy = ((y as f32 - cy).abs() - (radius - corner)).max(0.0);
            let dist = dx.hypot(dy);
            if dist > corner + 1.0 {
                continue;
            }
            let alpha = if dist <= corner - 0.5 {
                255.0
            } else {
                ((corner + 1.0 - dist) / 1.5).clamp(0.0, 1.0) * 255.0
            } as u8;

            // Clean vibrant rose-pink background matching header badge.
            let mut r: u8 = 236;
            let mut g: u8 = 72;
            let mut b: u8 = 153;

            let nx = (x as f32 - cx) / radius;
            let ny = (y as f32 - cy) / radius;

            // White rounded square frame outline.
            let fx = (nx.abs() - 0.44).max(0.0);
            let fy = (ny.abs() - 0.44).max(0.0);
            let fdist = fx.hypot(fy);
            let on_frame = (0.04..=0.16).contains(&fdist);

            // Downward scroll arrow inside the frame.
            let on_shaft = nx.abs() <= 0.06 && (-0.28..=0.20).contains(&ny);
            let left_wing = {
                let t = (ny - 0.04) / 0.24;
                (0.0..=1.0).contains(&t) && (nx + 0.24 * (1.0 - t)).abs() <= 0.065
            };
            let right_wing = {
                let t = (ny - 0.04) / 0.24;
                (0.0..=1.0).contains(&t) && (nx - 0.24 * (1.0 - t)).abs() <= 0.065
            };

            if on_frame || on_shaft || left_wing || right_wing {
                r = 255;
                g = 255;
                b = 255;
            }

            let p = (y * size + x) * 4;
            rgba[p] = r;
            rgba[p + 1] = g;
            rgba[p + 2] = b;
            rgba[p + 3] = alpha;
        }
    }

    Arc::new(egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    })
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("ScrollShot · 无限制滚动截屏")
            .with_icon(build_app_icon())
            .with_inner_size([392.0, 620.0])
            .with_min_inner_size([356.0, 520.0])
            .with_transparent(true)
            .with_always_on_top(),
        ..Default::default()
    };

    eframe::run_native(
        "ScrollShot",
        options,
        Box::new(|cc| {
            install_cjk_fonts(&cc.egui_ctx);
            theme::apply_theme(&cc.egui_ctx);
            Ok(Box::new(app::ScrollShotApp::new(cc.egui_ctx.clone())))
        }),
    )
}
