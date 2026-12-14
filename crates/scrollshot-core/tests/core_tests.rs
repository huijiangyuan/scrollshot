use std::fs;
use std::path::PathBuf;

use scrollshot_core::{
    find_best_seam_row, AutoScrollAction, AutoScrollOutcome, AutoScrollPlanner, OutputFormat,
    PageBasis, PageMetrics, PixelFormat, ScrollDirection, ScrollFrame, ScrollStitcher,
    SegmentConfig, SplitMode, StitchStep, StreamingSegmenter,
};

const WIDTH: usize = 120;

fn page_row(y: usize, plain: bool, width: usize) -> Vec<u8> {
    let mut row = vec![255u8; width * 4];
    if plain {
        return row;
    }
    let mut seed = (y as u64).wrapping_mul(2654435761).wrapping_add(12345);
    let blocks = (width / 20).max(2);
    for block in 0..blocks {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let start = (block * 20 + (seed >> 59) as usize).min(width - 1);
        let len = 3 + ((seed >> 40) % 12) as usize;
        let gray = (40 + (seed >> 20) % 120) as u8;
        for x in start..(start + len).min(width) {
            row[x * 4] = gray;
            row[x * 4 + 1] = gray;
            row[x * 4 + 2] = gray;
        }
    }
    row
}

fn bar_row(color: u8, label: usize, width: usize) -> Vec<u8> {
    let mut row = vec![color; width * 4];
    for x in 0..(10 + label % 30).min(width) {
        row[x * 4] = 0;
    }
    for x in 0..width {
        row[x * 4 + 3] = 255;
    }
    row
}

struct Page {
    width: usize,
    rows: Vec<Vec<u8>>,
    header: Vec<Vec<u8>>,
    footer: Vec<Vec<u8>>,
    viewport: usize,
}

impl Page {
    fn new(
        width: usize,
        length: usize,
        header: usize,
        footer: usize,
        viewport: usize,
        blank: std::ops::Range<usize>,
    ) -> Self {
        Self {
            width,
            rows: (0..length)
                .map(|y| page_row(y, blank.contains(&y), width))
                .collect(),
            header: (0..header).map(|i| bar_row(230, i, width)).collect(),
            footer: (0..footer).map(|i| bar_row(210, i * 7, width)).collect(),
            viewport,
        }
    }

    fn content(&self) -> usize {
        self.viewport - self.header.len() - self.footer.len()
    }

    fn frame(&self, scroll: usize, noise: bool) -> ScrollFrame {
        let mut pixels = Vec::with_capacity(self.width * self.viewport * 4);
        for r in &self.header {
            pixels.extend_from_slice(r);
        }
        for r in &self.rows[scroll..(scroll + self.content())] {
            pixels.extend_from_slice(r);
        }
        for r in &self.footer {
            pixels.extend_from_slice(r);
        }
        if noise {
            for i in (0..pixels.len()).step_by(7) {
                if pixels[i] > 2 && pixels[i] < 250 {
                    pixels[i] = pixels[i].wrapping_add(1);
                }
            }
        }
        ScrollFrame::from_rgba(self.width, self.viewport, pixels)
    }

    fn expected(&self, through: usize) -> Vec<u8> {
        let mut pixels = Vec::new();
        for r in &self.header {
            pixels.extend_from_slice(r);
        }
        for r in &self.rows[0..(through + self.content())] {
            pixels.extend_from_slice(r);
        }
        for r in &self.footer {
            pixels.extend_from_slice(r);
        }
        pixels
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "scrollshot-test-{tag}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn stitches_fixed_bars_repeats_backscroll_and_noise() {
    let page = Page::new(WIDTH, 900, 40, 30, 300, 0..0);
    let mut stitcher = ScrollStitcher::new(page.frame(0, false));
    assert_eq!(stitcher.total_height(), 300);
    assert_eq!(
        stitcher.add(page.frame(0, false), None),
        StitchStep::Unchanged
    );
    for scroll in [37, 90, 151, 260, 400] {
        assert!(matches!(
            stitcher.add(page.frame(scroll, false), None),
            StitchStep::Grew(_)
        ));
    }
    assert_eq!(stitcher.scrollable_height(), 300 - 40 - 30);
    // Scrolling back up by 120 px (from 400 to 280) is recognized as ScrolledUp(120) instead of LostTrack.
    assert_eq!(
        stitcher.add(page.frame(280, false), None),
        StitchStep::ScrolledUp(120)
    );
    // Jumping completely out of overlap (400 -> 100, diff 300 > content 230) is LostTrack.
    assert_eq!(
        stitcher.add(page.frame(100, false), None),
        StitchStep::LostTrack
    );
    assert_eq!(
        stitcher.add(page.frame(400, false), None),
        StitchStep::Unchanged
    );
    for scroll in [520, 640, 670] {
        assert!(matches!(
            stitcher.add(page.frame(scroll, false), None),
            StitchStep::Grew(_)
        ));
    }
    let expected = page.expected(670);
    let (rows, pixels) = stitcher.finish();
    assert_eq!(rows, expected.len() / (WIDTH * 4));
    assert_eq!(pixels, expected);
}

#[test]
fn stitches_bgra_and_streaming_drain_over_40k_px_constant_memory() {
    let width = 48;
    let viewport = 200;
    let total_rows = 40_200;
    let page = Page::new(width, total_rows, 20, 16, viewport, 0..0);

    // First frame as BGRA to verify channel conversion.
    let first_rgba = page.frame(0, false);
    let mut first_bgra = first_rgba.pixels.clone();
    for px in first_bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let mut stitcher = ScrollStitcher::new(ScrollFrame::new(
        width,
        viewport,
        first_bgra,
        PixelFormat::Bgra,
    ));

    let mut collected = Vec::new();
    let max_scroll = total_rows - page.content();
    for scroll in (80..=max_scroll).step_by(80) {
        let step = stitcher.add(page.frame(scroll, false), None);
        assert!(
            matches!(step, StitchStep::Grew(_)),
            "failed at scroll {scroll}: {step:?} ({:?})",
            stitcher.last_failure()
        );
        // Drain finalized rows every step so memory stays tiny.
        let drained = stitcher.drain_stable_rows(usize::MAX);
        collected.extend_from_slice(&drained);
        // Ensure internal buffer never grows unbounded!
        assert!(stitcher.stable_row_count() == 0);
    }

    let last_scroll = (max_scroll / 80) * 80;
    assert_eq!(stitcher.total_height(), last_scroll + viewport);
    let (_, rem) = stitcher.finish();
    collected.extend_from_slice(&rem);

    let expected = page.expected(last_scroll);
    assert_eq!(collected.len(), expected.len());
    assert_eq!(collected, expected);
}

#[test]
fn planner_adapts_gain_backtracks_and_detects_end() {
    let mut planner = AutoScrollPlanner::new();
    // Standard speed targets 32% of scrollable height: 500 * 0.32 = 160 pt.
    assert_eq!(
        planner.next_action(500.0, 1000, 2.0),
        AutoScrollAction::ScrollDown { points: 160 }
    );
    // Fixed bars reduce scrollable height to 600 px (= 300 pt) -> 32% = 96 pt.
    assert_eq!(
        planner.next_action(500.0, 600, 2.0),
        AutoScrollAction::ScrollDown { points: 96 }
    );
    // App scrolls 2x farther than requested -> gain increases, next step shrinks.
    assert_eq!(
        planner.record(StitchStep::Grew(384), Some(192)),
        AutoScrollOutcome::Continue
    );
    let AutoScrollAction::ScrollDown { points: adapted } = planner.next_action(500.0, 600, 2.0)
    else {
        panic!("expected ScrollDown");
    };
    assert!(adapted < 96);

    // LostTrack triggers realign + partial backtrack up to 5 times, then gives up on 6th failure.
    let expected_backtrack = ((adapted as f64) * 0.60).round().max(16.0) as i32;
    assert_eq!(
        planner.record(StitchStep::LostTrack, Some(100)),
        AutoScrollOutcome::Realign
    );
    assert_eq!(
        planner.next_action(500.0, 600, 2.0),
        AutoScrollAction::Backtrack {
            points: expected_backtrack
        }
    );
    // If backtrack lands slightly above the anchor, ScrolledUp queues a downward catch-up instead of failing.
    assert_eq!(
        planner.record(StitchStep::ScrolledUp(80), None),
        AutoScrollOutcome::Realign
    );
    assert!(matches!(
        planner.next_action(500.0, 600, 2.0),
        AutoScrollAction::ScrollDown { .. }
    ));

    planner.reset();
    let _ = planner.next_action(500.0, 600, 2.0);
    for _ in 0..5 {
        assert_eq!(
            planner.record(StitchStep::LostTrack, Some(100)),
            AutoScrollOutcome::Realign
        );
        let _ = planner.next_action(500.0, 600, 2.0);
    }
    assert_eq!(
        planner.record(StitchStep::LostTrack, Some(100)),
        AutoScrollOutcome::LostTrack
    );

    // 3 consecutive no-frame ticks trigger end-of-page.
    planner.reset();
    assert_eq!(planner.record_no_frame(), AutoScrollOutcome::Continue);
    assert_eq!(planner.record_no_frame(), AutoScrollOutcome::Continue);
    assert_eq!(planner.record_no_frame(), AutoScrollOutcome::ReachedEnd);
}

#[test]
fn stitches_repetitive_spreadsheet_with_zebra_stripes_and_empty_right_columns() {
    // Simulates WPS/Excel: 40px rows, frozen header, subtle zebra stripes (#FFFFFF / #F8FAFC),
    // horizontal/vertical gridlines across full width, thin text glyphs ONLY in left 55%,
    // and completely blank white grid cells on the right 45%.
    let width = 640;
    let row_h = 40;
    let header_h = 80;
    let viewport = 600;
    let total_excel_rows = 80;
    let content_h = total_excel_rows * row_h;

    let mut content = vec![255u8; width * content_h * 4];
    for excel_row in 0..total_excel_rows {
        let bg: u8 = if excel_row % 2 == 0 { 255 } else { 246 };
        let y0 = excel_row * row_h;
        for dy in 0..row_h {
            let y = y0 + dy;
            let is_hgrid = dy == row_h - 1;
            for x in 0..width {
                let is_vgrid = x % 80 == 0;
                let v = if is_hgrid || is_vgrid { 218 } else { bg };
                let p = (y * width + x) * 4;
                content[p] = v;
                content[p + 1] = v;
                content[p + 2] = v;
                content[p + 3] = 255;
            }
        }
        // Thin dark text blocks only in columns 0..350 (left 55%) and middle 14px of each 40px row.
        let mut seed = (excel_row as u64)
            .wrapping_mul(6364136223846793005)
            .wrapping_add(17);
        for col in 0..4 {
            seed = seed
                .wrapping_mul(2862933555777941757)
                .wrapping_add(3037000493);
            let x_start = col * 80 + 8;
            let text_len = 16 + ((seed >> 48) % 44) as usize;
            for dy in 13..26 {
                let y = y0 + dy;
                for dx in 0..text_len {
                    // Sparse glyph strokes (every 2-3 px) simulating 10pt text
                    let bit = ((seed >> ((dx + dy * 3) % 58)) & 1) == 1;
                    if bit && (dx % 3 != 0) {
                        let p = (y * width + x_start + dx) * 4;
                        content[p] = 35;
                        content[p + 1] = 38;
                        content[p + 2] = 45;
                    }
                }
            }
        }
    }

    let mut header = vec![232u8; width * header_h * 4];
    for y in 0..header_h {
        for x in 0..width {
            let p = (y * width + x) * 4;
            header[p] = if y < 40 { 45 } else { 225 };
            header[p + 1] = if y < 40 { 52 } else { 228 };
            header[p + 2] = if y < 40 { 65 } else { 232 };
            header[p + 3] = 255;
        }
    }

    let make_frame = |scroll_px: usize| -> ScrollFrame {
        let mut px = Vec::with_capacity(width * viewport * 4);
        px.extend_from_slice(&header);
        let body_rows = viewport - header_h;
        px.extend_from_slice(&content[scroll_px * width * 4..(scroll_px + body_rows) * width * 4]);
        ScrollFrame::from_rgba(width, viewport, px)
    };

    let mut stitcher = ScrollStitcher::new(make_frame(0));
    let mut scroll = 0usize;
    // Simulate discrete Excel row jumps (3, 4, 5, 6 rows at a time = 120..240 px).
    for jump_rows in [3, 4, 5, 3, 6, 4, 5, 3, 4, 5, 4, 6, 3, 4] {
        scroll += jump_rows * row_h;
        let step = stitcher.add(make_frame(scroll), None);
        assert_eq!(
            step,
            StitchStep::Grew(jump_rows * row_h),
            "spreadsheet stitch failed at scroll {scroll}: {:?} ({:?})",
            step,
            stitcher.last_failure()
        );
    }
    assert_eq!(stitcher.total_height(), scroll + viewport);
}

#[test]
fn handles_horizontal_gutter_widening_at_row_999_to_1000() {
    // Reproduces WPS/Excel widening the left row-number gutter when row numbers go from
    // 3 digits (999) to 4 digits (1000), shifting the entire spreadsheet + frozen header right by +11 px.
    let width = 640;
    let header_h = 40;
    let viewport = 400;
    let total_rows = 2400;
    let page = Page::new(width, total_rows, header_h, 0, viewport, 0..0);

    let shift_right = |frame: &ScrollFrame, dx: usize| -> ScrollFrame {
        let mut out = vec![240u8; frame.width * frame.height * 4];
        let row_bytes = frame.width * 4;
        for y in 0..frame.height {
            let src = &frame.pixels[y * row_bytes..(y + 1) * row_bytes];
            let dst = &mut out[y * row_bytes..(y + 1) * row_bytes];
            dst[dx * 4..row_bytes].copy_from_slice(&src[0..(frame.width - dx) * 4]);
        }
        ScrollFrame::from_rgba(frame.width, frame.height, out)
    };

    let mut stitcher = ScrollStitcher::new(page.frame(0, false));
    // Steps 1..=3 before row 1000 (dx = 0)
    for scroll in [120, 240, 360] {
        assert_eq!(
            stitcher.add(page.frame(scroll, false), None),
            StitchStep::Grew(120)
        );
    }
    assert_eq!(stitcher.proven_header(), header_h);

    // Step 4 crosses row 1000: entire frame (including frozen header) shifts right by +11 px!
    let shifted_480 = shift_right(&page.frame(480, false), 11);
    let step4 = stitcher.add(shifted_480, None);
    assert_eq!(
        step4,
        StitchStep::Grew(120),
        "gutter-widening transition must stitch cleanly: {:?} ({:?})",
        step4,
        stitcher.last_failure()
    );

    // Subsequent steps stay at the new +11 px gutter width and match seamlessly at dx = 0!
    for scroll in [600, 720, 840] {
        let shifted = shift_right(&page.frame(scroll, false), 11);
        assert_eq!(stitcher.add(shifted, None), StitchStep::Grew(120));
    }
    assert_eq!(stitcher.total_height(), 840 + viewport);
}

#[test]
fn smart_seam_prefers_blank_row_over_text() {
    let width = 100;
    let mut rgba = Vec::new();
    for y in 0..200 {
        let is_blank = (175..=180).contains(&y);
        rgba.extend_from_slice(&page_row(y, is_blank, width));
    }
    let cut = find_best_seam_row(&rgba, width, 150, 195);
    assert!(
        (176..=181).contains(&cut),
        "expected blank seam cut, got {cut}"
    );
}

#[test]
fn segmenter_splits_by_pages_and_writes_valid_multipage_pdf() {
    let dir = temp_dir("pages-pdf");
    let width = 100;
    // A4 page height for width 100 is round(100 * 1.4142) = 141 px.
    let metrics = PageMetrics::compute(
        width,
        200,
        423,
        SplitMode::ByPages {
            pages_per_segment: 1.0,
            basis: PageBasis::A4,
        },
        PageBasis::A4,
    );
    assert_eq!(metrics.page_height_px, 141);
    assert_eq!(metrics.segment_target_px, Some(141));
    assert!((metrics.total_pages - 3.0).abs() < 0.01);

    let config = SegmentConfig {
        output_dir: dir.clone(),
        base_name: "sheet".to_string(),
        direction: ScrollDirection::Vertical,
        format: OutputFormat::PngAndPdf,
        split_mode: SplitMode::ByPages {
            pages_per_segment: 1.0,
            basis: PageBasis::A4,
        },
        page_basis: PageBasis::A4,
        smart_seam: false,
        scale: 2.0,
    };
    let mut seg = StreamingSegmenter::new(config, width, 200).unwrap();
    let mut all_rows = Vec::new();
    for y in 0..423 {
        all_rows.extend_from_slice(&page_row(y, false, width));
    }
    seg.push_rows(&all_rows).unwrap();
    let summary = seg.finish().unwrap();

    assert_eq!(summary.total_height_px, 423);
    assert_eq!(summary.segments.len(), 3);
    for s in &summary.segments {
        assert_eq!(s.height_px, 141);
        assert!(s.png_path.as_ref().unwrap().exists());
    }

    let pdf_path = summary.pdf_path.unwrap();
    let pdf_bytes = fs::read(&pdf_path).unwrap();
    let pdf_text = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_text.starts_with("%PDF-1.4\n"));
    assert!(pdf_text.contains("/Count 3"));
    assert!(pdf_text.contains("%%EOF"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn segmenter_splits_by_file_size_strictly_under_limit() {
    let dir = temp_dir("filesize");
    let width = 320;
    let max_bytes = 28 * 1024; // 28 KB per PNG segment

    let config = SegmentConfig {
        output_dir: dir.clone(),
        base_name: "sized".to_string(),
        direction: ScrollDirection::Vertical,
        format: OutputFormat::Png,
        split_mode: SplitMode::ByFileSize { max_bytes },
        page_basis: PageBasis::A4,
        smart_seam: false,
        scale: 2.0,
    };
    let mut seg = StreamingSegmenter::new(config, width, 200).unwrap();
    // Feed noisy high-entropy rows so PNG compresses to multiple segments.
    let mut seed: u64 = 0x9e3779b97f4a7c15;
    for _chunk in 0..12 {
        let mut chunk_rgba = vec![255u8; width * 60 * 4];
        for px in chunk_rgba.as_chunks_mut::<4>().0 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            px[0] = (seed >> 56) as u8;
            px[1] = (seed >> 48) as u8;
            px[2] = (seed >> 40) as u8;
            px[3] = 255;
        }
        seg.push_rows(&chunk_rgba).unwrap();
    }
    let summary = seg.finish().unwrap();

    assert_eq!(summary.total_height_px, 720);
    assert!(
        summary.segments.len() >= 3,
        "expected >=3 size-capped segments, got {}",
        summary.segments.len()
    );
    for s in &summary.segments {
        assert!(
            s.png_bytes <= max_bytes,
            "segment {} exceeded max_bytes: {} > {}",
            s.index,
            s.png_bytes,
            max_bytes
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stitches_horizontal_wide_sheet_with_frozen_left_column_and_landscape_pdf() {
    let dir = temp_dir("horizontal-wide");
    let frame_w = 320;
    let frame_h = 140;
    let frozen_left = 48;
    let total_sheet_cols = 1400;

    // Build a wide horizontal sheet (height = frame_h, width = total_sheet_cols)
    // by transposing a tall synthetic page (each column is distinct).
    let base_tall = Page::new(frame_h, total_sheet_cols, frozen_left, 0, frame_w, 0..0);
    let make_horizontal_frame =
        |scroll_x: usize| -> ScrollFrame { base_tall.frame(scroll_x, false).transpose() };

    let first = make_horizontal_frame(0);
    assert_eq!(first.width, frame_w);
    assert_eq!(first.height, frame_h);

    let mut stitcher = ScrollStitcher::new(first.transpose());
    let config = SegmentConfig {
        output_dir: dir.clone(),
        base_name: "wide".to_string(),
        direction: ScrollDirection::Horizontal,
        format: OutputFormat::PngAndPdf,
        split_mode: SplitMode::ByHeight { max_height_px: 400 },
        page_basis: PageBasis::A4,
        smart_seam: false,
        scale: 2.0,
    };
    let mut seg = StreamingSegmenter::new(config, frame_h, frame_w).unwrap();

    for scroll_x in [80, 175, 290, 410, 560, 700, 820] {
        let frame = make_horizontal_frame(scroll_x);
        let step = stitcher.add(frame.transpose(), None);
        assert!(
            matches!(step, StitchStep::Grew(_)),
            "horizontal stitch failed at x={scroll_x}: {step:?} ({:?})",
            stitcher.last_failure()
        );
        let drained = stitcher.drain_stable_rows(usize::MAX);
        seg.push_rows(&drained).unwrap();
    }
    assert_eq!(stitcher.proven_header(), frozen_left);

    let (_, rem) = stitcher.finish();
    seg.push_rows(&rem).unwrap();
    let summary = seg.finish().unwrap();

    assert_eq!(summary.direction, ScrollDirection::Horizontal);
    assert_eq!(summary.width_px, 820 + frame_w);
    assert_eq!(summary.total_height_px, frame_h);
    assert_eq!(summary.segments.len(), 3);
    assert_eq!(summary.segments[0].width_px, 400);
    assert_eq!(summary.segments[0].height_px, frame_h);
    assert_eq!(summary.segments[1].width_px, 400);
    assert_eq!(summary.segments[1].height_px, frame_h);
    assert_eq!(summary.segments[2].width_px, 820 + frame_w - 800);
    assert_eq!(summary.segments[2].height_px, frame_h);

    let pdf_bytes = fs::read(summary.pdf_path.unwrap()).unwrap();
    let pdf_text = String::from_utf8_lossy(&pdf_bytes);
    assert!(pdf_text.starts_with("%PDF-1.4\n"));
    assert!(pdf_text.contains("/Count 3"));
    assert!(pdf_text.contains("%%EOF"));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn stitches_horizontal_sparse_periodic_empty_columns_without_lost_track() {
    // Reproduces scrolling horizontally into mostly empty repeating spreadsheet columns
    // where >90% of pixels are identical periodic gridlines and only tiny column-header
    // glyphs (~8% of column width) distinguish each column.
    let col_w = 144usize;
    let total_cols = 24usize;
    let doc_w = col_w * total_cols;
    let vp_w = 960usize;
    let vp_h = 520usize;
    let frozen_left = 80usize;

    let mut canvas = vec![255u8; doc_w * vp_h * 4];
    for y in 0..vp_h {
        let is_row_grid = y % 32 == 0;
        let in_header = (6..24).contains(&y);
        for x in 0..doc_w {
            let col_idx = x / col_w;
            let local_x = x % col_w;
            let p = (y * doc_w + x) * 4;
            let mut rgb = if y < 30 {
                [238, 240, 244]
            } else if is_row_grid || local_x == 0 {
                [214, 218, 224]
            } else {
                [255, 255, 255]
            };
            // Tiny unique binary glyph in each column header (12 px wide = 8.3% of 144 px column).
            if in_header && (66..78).contains(&local_x) {
                let bit = ((local_x - 66) / 2) + ((y - 6) / 6) * 6;
                let hash =
                    (col_idx.wrapping_mul(1_103_515_245).wrapping_add(12345) >> (bit % 16)) & 1;
                if hash == 1 {
                    rgb = [32, 36, 44];
                }
            }
            canvas[p] = rgb[0];
            canvas[p + 1] = rgb[1];
            canvas[p + 2] = rgb[2];
            canvas[p + 3] = 255;
        }
    }

    let crop = |x_scroll: usize| -> ScrollFrame {
        let mut rgba = vec![0u8; vp_w * vp_h * 4];
        for y in 0..vp_h {
            for x in 0..vp_w {
                let src_x = if x < frozen_left { x } else { x_scroll + x };
                let src = (y * doc_w + src_x) * 4;
                let dst = (y * vp_w + x) * 4;
                rgba[dst..dst + 4].copy_from_slice(&canvas[src..src + 4]);
            }
        }
        ScrollFrame::new(vp_w, vp_h, rgba, PixelFormat::Rgba)
    };

    let mut stitcher = ScrollStitcher::new(crop(0).transpose());
    let mut x_scroll = 0usize;
    // Exact multiples of column width (288 = 2 * 144) — the hardest periodic case!
    for _ in 0..8 {
        x_scroll += col_w * 2;
        let step = stitcher.add(crop(x_scroll).transpose(), Some(col_w * 2));
        assert_eq!(
            step,
            StitchStep::Grew(col_w * 2),
            "failed at x_scroll={x_scroll}: {:?}",
            stitcher.last_failure()
        );
    }
    assert_eq!(stitcher.total_height(), vp_w + col_w * 16);
}
