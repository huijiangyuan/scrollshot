use std::path::PathBuf;

use crate::export::{encode_png_rgba, ExportError, StreamingPdfWriter};

/// Output artifact format(s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Png,
    Pdf,
    PngAndPdf,
}

impl OutputFormat {
    pub fn writes_png(self) -> bool {
        matches!(self, Self::Png | Self::PngAndPdf)
    }

    pub fn writes_pdf(self) -> bool {
        matches!(self, Self::Pdf | Self::PngAndPdf)
    }
}

/// Reference height used to convert pixel height ↔ page count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageBasis {
    /// A4 portrait aspect ratio: `page_height = round(width * sqrt(2))`.
    A4,
    /// One capture viewport (scrollable area height).
    Viewport,
    /// User-defined fixed pixel height per page.
    CustomPixels(usize),
}

impl PageBasis {
    pub fn page_height_px(self, width_px: usize, viewport_px: usize) -> usize {
        match self {
            Self::A4 => ((width_px.max(1) as f64) * std::f64::consts::SQRT_2).round() as usize,
            Self::Viewport => viewport_px.max(1),
            Self::CustomPixels(px) => px.max(1),
        }
    }
}

/// Automatic segmentation rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SplitMode {
    /// Do not split; output one continuous PNG / single-page PDF.
    Unlimited,
    /// Split automatically when buffered height reaches `max_height_px`.
    ByHeight { max_height_px: usize },
    /// Split automatically every `pages_per_segment` pages under `basis`.
    ByPages {
        pages_per_segment: f64,
        basis: PageBasis,
    },
    /// Split automatically so each PNG segment stays at or below `max_bytes`.
    ByFileSize { max_bytes: u64 },
}

/// Full configuration for `StreamingSegmenter`.
#[derive(Debug, Clone)]
pub struct SegmentConfig {
    pub output_dir: PathBuf,
    pub base_name: String,
    pub format: OutputFormat,
    pub split_mode: SplitMode,
    pub page_basis: PageBasis,
    /// When true, searches slightly above the target cut row for a blank / low-gradient seam
    /// so text or spreadsheet rows are not sliced in half.
    pub smart_seam: bool,
    /// Display backing scale factor (e.g. 2.0 on Retina) used for PDF page sizing in points.
    pub scale: f64,
}

/// Live conversion metrics between pixels, pages, and segments.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageMetrics {
    pub page_height_px: usize,
    pub total_pages: f64,
    pub segment_target_px: Option<usize>,
    pub segment_pages: Option<f64>,
}

impl PageMetrics {
    pub fn compute(
        width_px: usize,
        viewport_px: usize,
        total_height_px: usize,
        split_mode: SplitMode,
        display_basis: PageBasis,
    ) -> Self {
        let basis = match split_mode {
            SplitMode::ByPages { basis, .. } => basis,
            _ => display_basis,
        };
        let page_height_px = basis.page_height_px(width_px, viewport_px).max(1);
        let total_pages = total_height_px as f64 / page_height_px as f64;
        let segment_target_px = match split_mode {
            SplitMode::Unlimited | SplitMode::ByFileSize { .. } => None,
            SplitMode::ByHeight { max_height_px } => Some(max_height_px.max(64)),
            SplitMode::ByPages {
                pages_per_segment,
                basis,
            } => {
                let h = basis.page_height_px(width_px, viewport_px);
                Some(((h as f64) * pages_per_segment.max(0.1)).round().max(64.0) as usize)
            }
        };
        let segment_pages = segment_target_px.map(|px| px as f64 / page_height_px as f64);
        Self {
            page_height_px,
            total_pages,
            segment_target_px,
            segment_pages,
        }
    }
}

/// Metadata for one flushed segment.
#[derive(Debug, Clone)]
pub struct SavedSegment {
    pub index: usize,
    pub height_px: usize,
    pub png_bytes: u64,
    pub png_path: Option<PathBuf>,
}

/// Final manifest returned when a capture finishes.
#[derive(Debug, Clone)]
pub struct CaptureSummary {
    pub output_dir: PathBuf,
    pub width_px: usize,
    pub total_height_px: usize,
    pub segments: Vec<SavedSegment>,
    pub pdf_path: Option<PathBuf>,
    pub pdf_bytes: u64,
}

/// Scans `[min_row..=max_row]` (1-based row count to keep) and returns the row boundary
/// with the lowest horizontal variance + vertical edge energy, favoring clean blank/separator seams.
pub fn find_best_seam_row(rgba: &[u8], width: usize, min_row: usize, max_row: usize) -> usize {
    let total_rows = rgba.len() / (width * 4);
    let upper = max_row.min(total_rows);
    let lower = min_row.min(upper).max(1);
    if lower >= upper {
        return upper;
    }

    let row_bytes = width * 4;
    let sample_step = (width / 96).max(1);
    let mut best_row = upper;
    let mut best_score = u64::MAX;

    // Prefer rows closer to `upper` slightly on ties so segments stay near target size.
    for cut in (lower..=upper).rev() {
        let r = cut - 1;
        let line = &rgba[r * row_bytes..(r + 1) * row_bytes];
        let next_line = if cut < total_rows {
            Some(&rgba[cut * row_bytes..(cut + 1) * row_bytes])
        } else {
            None
        };

        let mut horizontal_var: u64 = 0;
        let mut vertical_diff: u64 = 0;
        let mut prev_luma: Option<i32> = None;

        let mut x = 0;
        while x < width {
            let p = x * 4;
            let luma = (line[p] as i32) * 3 + (line[p + 1] as i32) * 6 + (line[p + 2] as i32);
            if let Some(prev) = prev_luma {
                horizontal_var += (luma - prev).unsigned_abs() as u64;
            }
            prev_luma = Some(luma);
            if let Some(next) = next_line {
                let nluma = (next[p] as i32) * 3 + (next[p + 1] as i32) * 6 + (next[p + 2] as i32);
                vertical_diff += (luma - nluma).unsigned_abs() as u64;
            }
            x += sample_step;
        }

        // Strongly prefer flat single-color horizontal rows (blank margin / table padding).
        let score = horizontal_var * 3 + vertical_diff;
        if score < best_score {
            best_score = score;
            best_row = cut;
            if score == 0 {
                break;
            }
        }
    }
    best_row
}

/// Streaming segmenter that receives finalized RGBA rows, splits them according to
/// [`SegmentConfig`], writes PNG segments and/or streams PDF pages immediately,
/// and frees flushed pixel memory right away.
pub struct StreamingSegmenter {
    config: SegmentConfig,
    width: usize,
    viewport_height: usize,
    buffer: Vec<u8>,
    segments: Vec<SavedSegment>,
    total_flushed_rows: usize,
    pdf_writer: Option<StreamingPdfWriter>,
    pdf_path: Option<PathBuf>,
    /// Adaptive estimate of compressed PNG bytes per row (for `SplitMode::ByFileSize`).
    est_bytes_per_row: f64,
    /// Avoid re-probing on every single tiny push while growing toward `max_bytes`.
    next_size_probe_rows: usize,
}

impl StreamingSegmenter {
    pub fn new(
        config: SegmentConfig,
        width: usize,
        viewport_height: usize,
    ) -> Result<Self, ExportError> {
        std::fs::create_dir_all(&config.output_dir)?;
        let (pdf_writer, pdf_path) = if config.format.writes_pdf() {
            let path = config.output_dir.join(format!("{}.pdf", config.base_name));
            let writer = StreamingPdfWriter::create(&path, config.scale)?;
            (Some(writer), Some(path))
        } else {
            (None, None)
        };

        let init_bpr = (width as f64 * 0.45).max(32.0);
        let init_probe = match config.split_mode {
            SplitMode::ByFileSize { max_bytes } => {
                ((max_bytes as f64 * 0.85) / init_bpr).round().max(64.0) as usize
            }
            _ => 0,
        };

        Ok(Self {
            config,
            width,
            viewport_height: viewport_height.max(1),
            buffer: Vec::new(),
            segments: Vec::new(),
            total_flushed_rows: 0,
            pdf_writer,
            pdf_path,
            est_bytes_per_row: init_bpr,
            next_size_probe_rows: init_probe,
        })
    }

    pub fn buffered_rows(&self) -> usize {
        self.buffer.len() / (self.width * 4)
    }

    pub fn segments_saved(&self) -> usize {
        self.segments.len()
    }

    pub fn total_png_bytes(&self) -> u64 {
        self.segments.iter().map(|s| s.png_bytes).sum()
    }

    fn target_height_px(&self) -> Option<usize> {
        match self.config.split_mode {
            SplitMode::Unlimited | SplitMode::ByFileSize { .. } => None,
            SplitMode::ByHeight { max_height_px } => Some(max_height_px.max(64)),
            SplitMode::ByPages {
                pages_per_segment,
                basis,
            } => {
                let page_h = basis.page_height_px(self.width, self.viewport_height);
                Some(
                    ((page_h as f64) * pages_per_segment.max(0.1))
                        .round()
                        .max(64.0) as usize,
                )
            }
        }
    }

    /// Pushes newly finalized RGBA rows and flushes any completed segments to disk.
    pub fn push_rows(&mut self, rgba: &[u8]) -> Result<Vec<SavedSegment>, ExportError> {
        if rgba.is_empty() {
            return Ok(Vec::new());
        }
        debug_assert_eq!(rgba.len() % (self.width * 4), 0);
        self.buffer.extend_from_slice(rgba);

        let mut newly_saved = Vec::new();
        match self.config.split_mode {
            SplitMode::Unlimited => {}
            SplitMode::ByHeight { .. } | SplitMode::ByPages { .. } => {
                let target = self.target_height_px().unwrap_or(15_000);
                // Keep a tiny lookahead of 1 row if smart_seam is enabled so `next_line` can be inspected.
                while self.buffered_rows() >= target {
                    let cut = if self.config.smart_seam {
                        let search = 240.min(target / 6);
                        let min_row = target.saturating_sub(search).max(1);
                        find_best_seam_row(&self.buffer, self.width, min_row, target)
                    } else {
                        target
                    };
                    newly_saved.push(self.flush_rows(cut, None)?);
                }
            }
            SplitMode::ByFileSize { max_bytes } => {
                let max_bytes = max_bytes.max(16 * 1024);
                while self.buffered_rows() >= self.next_size_probe_rows.max(32) {
                    let rows = self.buffered_rows();
                    let row_bytes = self.width * 4;
                    let encoded = encode_png_rgba(
                        self.width as u32,
                        rows as u32,
                        &self.buffer[..rows * row_bytes],
                    )?;
                    let len = encoded.len() as u64;
                    let actual_bpr = (len as f64 / rows.max(1) as f64).max(4.0);
                    self.est_bytes_per_row = self.est_bytes_per_row * 0.35 + actual_bpr * 0.65;

                    if len <= max_bytes {
                        let ratio = len as f64 / max_bytes as f64;
                        if ratio >= 0.85 {
                            // Right in the sweet spot: flush directly reusing `encoded`!
                            if self.config.smart_seam && rows > 64 {
                                let search = 160.min(rows / 8);
                                let cut = find_best_seam_row(
                                    &self.buffer,
                                    self.width,
                                    rows.saturating_sub(search).max(1),
                                    rows,
                                );
                                if cut == rows {
                                    newly_saved.push(self.flush_rows(rows, Some(encoded))?);
                                } else {
                                    newly_saved.push(self.flush_rows(cut, None)?);
                                }
                            } else {
                                newly_saved.push(self.flush_rows(rows, Some(encoded))?);
                            }
                            self.next_size_probe_rows =
                                ((max_bytes as f64 * 0.88) / self.est_bytes_per_row)
                                    .round()
                                    .max(32.0) as usize;
                        } else {
                            // Still below 85% of target size: compute next probe row count and wait.
                            let remaining_bytes = (max_bytes as f64 * 0.92) - len as f64;
                            let add_rows = (remaining_bytes / self.est_bytes_per_row)
                                .round()
                                .max(32.0) as usize;
                            self.next_size_probe_rows = rows + add_rows;
                            break;
                        }
                    } else {
                        // Overshot `max_bytes`: binary-search the largest row count that fits `<= max_bytes`.
                        let (best_rows, best_png) = self.binary_search_fit(rows, max_bytes)?;
                        let final_cut = if self.config.smart_seam && best_rows > 48 {
                            let search = 120.min(best_rows / 10);
                            let candidate = find_best_seam_row(
                                &self.buffer,
                                self.width,
                                best_rows.saturating_sub(search).max(1),
                                best_rows,
                            );
                            if candidate == best_rows {
                                newly_saved.push(self.flush_rows(best_rows, Some(best_png))?);
                                best_rows
                            } else {
                                // Smaller slice is almost always <= max_bytes; verify cleanly.
                                let sub_png = encode_png_rgba(
                                    self.width as u32,
                                    candidate as u32,
                                    &self.buffer[..candidate * row_bytes],
                                )?;
                                if sub_png.len() as u64 <= max_bytes {
                                    newly_saved.push(self.flush_rows(candidate, Some(sub_png))?);
                                    candidate
                                } else {
                                    newly_saved.push(self.flush_rows(best_rows, Some(best_png))?);
                                    best_rows
                                }
                            }
                        } else {
                            newly_saved.push(self.flush_rows(best_rows, Some(best_png))?);
                            best_rows
                        };
                        let _ = final_cut;
                        self.next_size_probe_rows = ((max_bytes as f64 * 0.88)
                            / self.est_bytes_per_row)
                            .round()
                            .max(32.0) as usize;
                    }
                }
            }
        }
        Ok(newly_saved)
    }

    fn binary_search_fit(
        &mut self,
        upper_rows: usize,
        max_bytes: u64,
    ) -> Result<(usize, Vec<u8>), ExportError> {
        let row_bytes = self.width * 4;
        let mut lo = 1usize;
        let mut hi = upper_rows.saturating_sub(1).max(1);
        let mut best_rows = 1usize;
        let mut best_png: Option<Vec<u8>> = None;

        // First jump close to the estimated row count for fast convergence.
        let guess = ((max_bytes as f64 * 0.92) / self.est_bytes_per_row)
            .round()
            .clamp(1.0, hi as f64) as usize;
        let probe = encode_png_rgba(
            self.width as u32,
            guess as u32,
            &self.buffer[..guess * row_bytes],
        )?;
        let probe_len = probe.len() as u64;
        self.est_bytes_per_row = (probe_len as f64 / guess.max(1) as f64).max(4.0);
        if probe_len <= max_bytes {
            best_rows = guess;
            best_png = Some(probe);
            lo = guess + 1;
        } else {
            hi = guess.saturating_sub(1).max(1);
        }

        for _ in 0..6 {
            if lo > hi {
                break;
            }
            let mid = lo + (hi - lo) / 2;
            let png = encode_png_rgba(
                self.width as u32,
                mid as u32,
                &self.buffer[..mid * row_bytes],
            )?;
            let len = png.len() as u64;
            if len <= max_bytes {
                best_rows = mid;
                best_png = Some(png);
                lo = mid + 1;
            } else {
                if mid <= 1 {
                    break;
                }
                hi = mid - 1;
            }
        }

        let best_png = match best_png {
            Some(p) => p,
            None => encode_png_rgba(
                self.width as u32,
                best_rows as u32,
                &self.buffer[..best_rows * row_bytes],
            )?,
        };
        Ok((best_rows, best_png))
    }

    fn flush_rows(
        &mut self,
        rows: usize,
        pre_encoded_png: Option<Vec<u8>>,
    ) -> Result<SavedSegment, ExportError> {
        let row_bytes = self.width * 4;
        let byte_len = rows * row_bytes;
        let slice: Vec<u8> = self.buffer.drain(..byte_len).collect();
        let index = self.segments.len() + 1;

        let (png_path, png_bytes) = if self.config.format.writes_png() {
            let filename = if matches!(self.config.split_mode, SplitMode::Unlimited) && index == 1 {
                format!("{}.png", self.config.base_name)
            } else {
                format!("{}_{index:03}.png", self.config.base_name)
            };
            let path = self.config.output_dir.join(filename);
            let bytes = match pre_encoded_png {
                Some(b) => b,
                None => encode_png_rgba(self.width as u32, rows as u32, &slice)?,
            };
            std::fs::write(&path, &bytes)?;
            (Some(path), bytes.len() as u64)
        } else {
            (None, 0)
        };

        if let Some(pdf) = self.pdf_writer.as_mut() {
            pdf.add_page_rgba(self.width as u32, rows as u32, &slice)?;
        }

        self.total_flushed_rows += rows;
        let seg = SavedSegment {
            index,
            height_px: rows,
            png_bytes,
            png_path,
        };
        self.segments.push(seg.clone());
        Ok(seg)
    }

    /// Flushes all remaining buffered rows and finalizes PDF (if enabled).
    pub fn finish(mut self) -> Result<CaptureSummary, ExportError> {
        // If `ByFileSize` still has > max_bytes buffered in the tail, run one final split loop.
        if let SplitMode::ByFileSize { max_bytes } = self.config.split_mode {
            let max_bytes = max_bytes.max(16 * 1024);
            while self.buffered_rows() > 0 {
                let rows = self.buffered_rows();
                let row_bytes = self.width * 4;
                let encoded = encode_png_rgba(
                    self.width as u32,
                    rows as u32,
                    &self.buffer[..rows * row_bytes],
                )?;
                if encoded.len() as u64 <= max_bytes || rows == 1 {
                    self.flush_rows(rows, Some(encoded))?;
                    break;
                } else {
                    let (best_rows, best_png) = self.binary_search_fit(rows, max_bytes)?;
                    self.flush_rows(best_rows, Some(best_png))?;
                }
            }
        } else if let Some(target) = self.target_height_px() {
            while self.buffered_rows() > target {
                let cut = if self.config.smart_seam {
                    let search = 240.min(target / 6);
                    find_best_seam_row(
                        &self.buffer,
                        self.width,
                        target.saturating_sub(search).max(1),
                        target,
                    )
                } else {
                    target
                };
                self.flush_rows(cut, None)?;
            }
            if self.buffered_rows() > 0 {
                let rem = self.buffered_rows();
                self.flush_rows(rem, None)?;
            }
        } else if self.buffered_rows() > 0 {
            let rem = self.buffered_rows();
            self.flush_rows(rem, None)?;
        }

        let pdf_bytes = if let Some(pdf) = self.pdf_writer.take() {
            pdf.finish()?
        } else {
            0
        };

        Ok(CaptureSummary {
            output_dir: self.config.output_dir,
            width_px: self.width,
            total_height_px: self.total_flushed_rows,
            segments: self.segments,
            pdf_path: self.pdf_path,
            pdf_bytes,
        })
    }
}
