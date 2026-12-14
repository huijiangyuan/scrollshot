use crate::frame::{RowSignature, ScrollFrame};

/// Outcome of adding one captured frame to `ScrollStitcher`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StitchStep {
    /// New rows were added (or 0 if fixed bars adjusted without net growth).
    Grew(usize),
    /// Moving region was blank; placed using programmatic `expected_offset`.
    Estimated(usize),
    /// Frame did not move relative to the previous matched frame.
    Unchanged,
    /// Frame is positioned `usize` pixels ABOVE the previous matched frame (e.g. after a backtrack).
    ScrolledUp(usize),
    /// Frame could not be aligned (jumped too far or dimensions changed).
    LostTrack,
}

enum Measurement {
    Found(usize, f32),
    Still,
    Featureless,
    NoMatch(String),
}

/// Joins frames of a vertically scrolling region into a continuous stream of RGBA rows
/// with NO height limit.
///
/// To keep memory bounded during arbitrarily long captures, rows that sit more than one
/// viewport height above the current bottom are immutable and can be drained incrementally
/// via [`ScrollStitcher::drain_stable_rows`].
pub struct ScrollStitcher {
    width: usize,
    pending_body: Vec<u8>,
    total_drained_rows: usize,
    last: ScrollFrame,
    last_levels: Vec<u8>,
    bands: usize,
    measurable: Vec<usize>,
    moved: Vec<bool>,
    last_end: usize,
    proven_header: usize,
    proven_footer: usize,
    last_failure: Option<String>,
}

impl ScrollStitcher {
    pub fn new(first: ScrollFrame) -> Self {
        let width = first.width;
        let height = first.height;
        let bands = 256.min(width).max(1);
        let last_levels = first.levels(bands);
        let scroll_bar = if width >= 300 { 32 } else { 0 };
        let measurable: Vec<usize> = (0..bands)
            .filter(|&band| (band + 1) * width / bands <= width - scroll_bar)
            .collect();
        let measurable = if measurable.is_empty() {
            (0..bands).collect()
        } else {
            measurable
        };

        let mut pending_body = Vec::with_capacity(width * height * 4);
        first.append_rows_as_rgba(&mut pending_body, 0, height);

        Self {
            width,
            pending_body,
            total_drained_rows: 0,
            last: first,
            last_levels,
            bands,
            measurable,
            moved: vec![false; bands],
            last_end: height,
            proven_header: 0,
            proven_footer: 0,
            last_failure: None,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn viewport_height(&self) -> usize {
        self.last.height
    }

    pub fn proven_header(&self) -> usize {
        self.proven_header
    }

    pub fn proven_footer(&self) -> usize {
        self.proven_footer
    }

    /// Height in pixels of the active scrolling band (excluding fixed header/footer bars).
    pub fn scrollable_height(&self) -> usize {
        self.last
            .height
            .saturating_sub(self.proven_header + self.proven_footer)
            .max(1)
    }

    pub fn last_failure(&self) -> Option<&str> {
        self.last_failure.as_deref()
    }

    fn pending_body_rows(&self) -> usize {
        self.pending_body.len() / (self.width * 4)
    }

    /// Total stitched height in pixels (including rows already drained to disk).
    pub fn total_height(&self) -> usize {
        self.total_drained_rows + self.pending_body_rows() + (self.last.height - self.last_end)
    }

    /// Number of leading rows in `pending_body` that are finalized and safe to drain
    /// without ever being affected by future fixed-footer retractions.
    pub fn stable_row_count(&self) -> usize {
        self.pending_body_rows().saturating_sub(self.last.height)
    }

    /// Drains up to `max_rows` finalized RGBA rows from the front of the internal buffer.
    pub fn drain_stable_rows(&mut self, max_rows: usize) -> Vec<u8> {
        let count = max_rows.min(self.stable_row_count());
        if count == 0 {
            return Vec::new();
        }
        let byte_len = count * self.width * 4;
        let drained: Vec<u8> = self.pending_body.drain(..byte_len).collect();
        self.total_drained_rows += count;
        drained
    }

    /// Returns `(width, rows, rgba_bytes)` for the bottom `max_rows` of the stitched image
    /// (fast O(viewport) live preview regardless of total capture height).
    pub fn preview_bottom_rgba(&self, max_rows: usize) -> (usize, usize, Vec<u8>) {
        let row_bytes = self.width * 4;
        let tail_rows = self.last.height - self.last_end;
        let body_rows_wanted = max_rows
            .saturating_sub(tail_rows)
            .min(self.pending_body_rows());
        let total_rows = body_rows_wanted + tail_rows;
        let mut out = Vec::with_capacity(total_rows * row_bytes);
        if body_rows_wanted > 0 {
            let start = self.pending_body.len() - body_rows_wanted * row_bytes;
            out.extend_from_slice(&self.pending_body[start..]);
        }
        if tail_rows > 0 {
            self.last
                .append_rows_as_rgba(&mut out, self.last_end, self.last.height);
        }
        (self.width, total_rows, out)
    }

    /// Consumes the stitcher, appending the final fixed footer tail and returning all
    /// remaining un-drained RGBA rows `(rows, rgba_bytes)`.
    pub fn finish(mut self) -> (usize, Vec<u8>) {
        if self.last_end < self.last.height {
            self.last
                .append_rows_as_rgba(&mut self.pending_body, self.last_end, self.last.height);
        }
        let rows = self.pending_body.len() / (self.width * 4);
        (rows, self.pending_body)
    }

    /// Aligns and stitches `frame` onto the previous matched frame.
    /// `expected_offset` is used only when the scrolling area is featureless (blank) during auto-scroll.
    pub fn add(&mut self, frame: ScrollFrame, expected_offset: Option<usize>) -> StitchStep {
        if frame.width != self.width || frame.height != self.last.height {
            self.last_failure = Some("frame dimensions changed".to_string());
            return StitchStep::LostTrack;
        }
        let rows = frame.height;
        let levels = frame.levels(self.bands);

        // Identify columns that actually changed between frames (ignores fixed sidebars).
        let mut changed = vec![0usize; self.bands];
        for i in 0..(rows * self.bands) {
            if levels[i] != self.last_levels[i] {
                changed[i % self.bands] += 1;
            }
        }
        let moving: Vec<bool> = changed.iter().map(|&c| c * 100 > rows * 3).collect();
        let moving_columns: Vec<usize> = self
            .measurable
            .iter()
            .copied()
            .filter(|&b| moving[b])
            .collect();
        let columns: &[usize] = if moving_columns.is_empty() {
            &self.measurable
        } else {
            &moving_columns
        };

        let current = RowSignature::rows(&levels, self.bands, columns);
        let last_sigs = RowSignature::rows(&self.last_levels, self.bands, columns);

        let mut header = 0;
        while header < rows && current[header] == last_sigs[header] {
            header += 1;
        }
        if header == rows
            && (expected_offset.is_none()
                || (current.iter().any(|s| !s.plain) && !Self::band_is_blank(&current)))
        {
            return StitchStep::Unchanged;
        }

        let mut footer = 0;
        while footer < rows - header && current[rows - 1 - footer] == last_sigs[rows - 1 - footer] {
            footer += 1;
        }
        // Pull back plain rows adjacent to fixed bars until the true scroll offset is known.
        while header > 0 && current[header - 1].plain {
            header -= 1;
        }
        while footer > 0 && current[rows - footer].plain {
            footer -= 1;
        }

        let band = header..(rows - footer);
        let mut horizontal_shift_used = false;
        let (offset, estimated) = match Self::measure_offset(
            &self.last,
            &frame,
            &self.last_levels,
            &levels,
            self.bands,
            columns,
            &last_sigs,
            &current,
            band.clone(),
            0,
        ) {
            Measurement::Found(found, _) => (found, false),
            Measurement::Featureless => {
                if band.len() < 8 {
                    return StitchStep::Unchanged;
                }
                match expected_offset {
                    Some(exp) if exp > 0 && exp < band.len() => (exp, true),
                    _ => {
                        self.last_failure = Some("featureless moving region".to_string());
                        return StitchStep::LostTrack;
                    }
                }
            }
            Measurement::Still => return StitchStep::Unchanged,
            Measurement::NoMatch(reason) => {
                // 1) Check whether a spreadsheet/editor widened its left row-number gutter
                // (e.g. row 999 -> 1000 shifts the entire grid horizontally by several pixels).
                let gutter_band = self.proven_header..(rows.saturating_sub(self.proven_footer));
                if gutter_band.len() >= 24 {
                    if let Some(found) = self.measure_with_horizontal_shift(&frame, gutter_band) {
                        horizontal_shift_used = true;
                        (found, false)
                    } else if let Measurement::Found(up_rows, _) = Self::measure_offset(
                        &frame,
                        &self.last,
                        &levels,
                        &self.last_levels,
                        self.bands,
                        columns,
                        &current,
                        &last_sigs,
                        band.clone(),
                        0,
                    ) {
                        self.last_failure = None;
                        return StitchStep::ScrolledUp(up_rows);
                    } else {
                        self.last_failure = Some(reason);
                        return StitchStep::LostTrack;
                    }
                } else if let Measurement::Found(up_rows, _) = Self::measure_offset(
                    &frame,
                    &self.last,
                    &levels,
                    &self.last_levels,
                    self.bands,
                    columns,
                    &current,
                    &last_sigs,
                    band.clone(),
                    0,
                ) {
                    self.last_failure = None;
                    return StitchStep::ScrolledUp(up_rows);
                } else {
                    self.last_failure = Some(reason);
                    return StitchStep::LostTrack;
                }
            }
        };

        if horizontal_shift_used {
            // Preserve previously proven fixed bars across the one-frame horizontal gutter shift
            // so the frozen top header is not duplicated into the body.
            header = header.max(self.proven_header);
            footer = footer.max(self.proven_footer);
        }

        let is_fixed_plain = |row: usize, proven: bool| -> bool {
            if !current[row].plain || current[row] != last_sigs[row] {
                return false;
            }
            if row + offset < rows {
                last_sigs[row + offset] != current[row]
            } else {
                proven
            }
        };
        while header < rows - footer && is_fixed_plain(header, header < self.proven_header) {
            header += 1;
        }
        while footer < rows - header
            && is_fixed_plain(rows - 1 - footer, footer < self.proven_footer)
        {
            footer += 1;
        }
        self.proven_header = self.proven_header.max(header);
        self.proven_footer = self.proven_footer.max(footer);

        let row_bytes = self.width * 4;
        let content_end = rows - footer;
        let before = self.total_height();

        // If a fixed footer just appeared or grew, retract its rows from pending_body.
        if self.last_end > content_end {
            let trim_bytes =
                ((self.last_end - content_end) * row_bytes).min(self.pending_body.len());
            self.pending_body
                .truncate(self.pending_body.len() - trim_bytes);
            self.last_end = content_end;
        }

        // Current row `r` displays what previous frame had at `r + offset`.
        let body_end = self.last_end as isize - offset as isize;
        let content_end_i = content_end as isize;
        if body_end > content_end_i {
            let trim_bytes =
                (((body_end - content_end_i) as usize) * row_bytes).min(self.pending_body.len());
            self.pending_body
                .truncate(self.pending_body.len() - trim_bytes);
        } else if body_end < content_end_i {
            let start = body_end.max(header as isize) as usize;
            if start < content_end {
                frame.append_rows_as_rgba(&mut self.pending_body, start, content_end);
            }
        }

        self.last = frame;
        self.last_levels = levels;
        self.last_end = content_end;
        for (moved, &did_move) in self.moved.iter_mut().zip(moving.iter()) {
            if did_move {
                *moved = true;
            }
        }
        self.last_failure = None;

        let growth = self.total_height().saturating_sub(before);
        if estimated {
            StitchStep::Estimated(growth)
        } else {
            StitchStep::Grew(growth)
        }
    }

    fn band_is_blank(signatures: &[RowSignature]) -> bool {
        let Some(first) = signatures.iter().position(|s| !s.plain) else {
            return true;
        };
        let Some(last) = signatures.iter().rposition(|s| !s.plain) else {
            return true;
        };
        if first + 1 >= last {
            return false;
        }
        let middle = &signatures[(first + 1)..last];
        let Some(rel_start) = middle.iter().position(|s| s.plain) else {
            return false;
        };
        let Some(rel_end) = middle.iter().rposition(|s| s.plain) else {
            return false;
        };
        let gap_start = first + 1 + rel_start;
        let gap_end = first + 1 + rel_end;
        signatures[gap_start..=gap_end].iter().all(|s| s.plain)
            && (gap_end - gap_start + 1) >= signatures.len() / 2
    }

    /// Rare fallback when vertical-only matching fails: searches small horizontal shifts
    /// `dx ∈ [-28..=28]` px to absorb sudden row-number gutter widening (e.g. row 999 -> 1000).
    fn measure_with_horizontal_shift(
        &self,
        frame: &ScrollFrame,
        band: std::ops::Range<usize>,
    ) -> Option<usize> {
        // Keep interior measurable bands away from left/right edges so shifted reads stay in-bounds.
        let margin_bands = (32 * self.bands / self.width.max(1)).max(1);
        let inner_cols: Vec<usize> = self
            .measurable
            .iter()
            .copied()
            .filter(|&b| b >= margin_bands && b + margin_bands < self.bands)
            .collect();
        let cols: &[usize] = if inner_cols.len() >= 8 {
            &inner_cols
        } else {
            &self.measurable
        };
        let last_sigs = RowSignature::rows(&self.last_levels, self.bands, cols);

        let mut best: Option<(isize, usize, f32)> = None;
        // Rare fallback (only runs on gutter-widening frames like row 999 -> 1000):
        // scan every integer pixel shift in [-24..=24] so odd-pixel gutter jumps never miss.
        for dx in -24isize..=24 {
            if dx == 0 {
                continue;
            }
            let shifted_levels = frame.levels_shifted(self.bands, dx);
            let shifted_sigs = RowSignature::rows(&shifted_levels, self.bands, cols);
            if let Measurement::Found(off, cost) = Self::measure_offset(
                &self.last,
                frame,
                &self.last_levels,
                &shifted_levels,
                self.bands,
                cols,
                &last_sigs,
                &shifted_sigs,
                band.clone(),
                dx,
            ) {
                if cost < 10.0 && best.is_none_or(|(_, _, bc)| cost < bc) {
                    best = Some((dx, off, cost));
                    if cost < 1.5 {
                        break;
                    }
                }
            }
        }

        best.map(|(_, off, _)| off)
    }

    /// Three-stage coarse → medium → raw-pixel fine matcher with trimmed row error.
    /// Raw-pixel verification on the top candidates gives sharp separation even on repetitive
    /// spreadsheets (Excel/WPS) with thin text, zebra stripes, and wide empty grid areas.
    #[allow(clippy::too_many_arguments)]
    fn measure_offset(
        prev_frame: &ScrollFrame,
        curr_frame: &ScrollFrame,
        previous: &[u8],
        current: &[u8],
        bands: usize,
        columns: &[usize],
        previous_rows: &[RowSignature],
        current_rows: &[RowSignature],
        band: std::ops::Range<usize>,
        curr_dx: isize,
    ) -> Measurement {
        let distinctive: Vec<usize> = band.clone().filter(|&r| !current_rows[r].plain).collect();
        let prev_distinctive = band.clone().filter(|&r| !previous_rows[r].plain).count();
        if distinctive.len() < 3 || prev_distinctive < 3 {
            return Measurement::Featureless;
        }

        let groups = 8.min(columns.len()).max(1);
        let group_starts: Vec<usize> = (0..=groups).map(|g| g * columns.len() / groups).collect();

        let build_profiles = |levels: &[u8]| -> (Vec<f32>, Vec<f32>) {
            let mut grouped = vec![0.0f32; band.end * groups];
            let mut mean = vec![0.0f32; band.end];
            for row in band.clone() {
                let line = &levels[row * bands..(row + 1) * bands];
                let mut all: usize = 0;
                for g in 0..groups {
                    let mut sum: usize = 0;
                    for &col in &columns[group_starts[g]..group_starts[g + 1]] {
                        sum += line[col] as usize;
                    }
                    all += sum;
                    let g_len = (group_starts[g + 1] - group_starts[g]).max(1);
                    grouped[row * groups + g] = sum as f32 / g_len as f32;
                }
                mean[row] = all as f32 / columns.len() as f32;
            }
            (grouped, mean)
        };

        let (before_groups, before_mean) = build_profiles(previous);
        let (now_groups, now_mean) = build_profiles(current);

        let minimum_overlap = 12.max(distinctive.len() / 6);
        let upper = band.end;

        let stride = if distinctive.len() > 300 { 3 } else { 1 };
        let sampled: Vec<usize> = distinctive.iter().copied().step_by(stride).collect();
        let coarse_minimum = 4.max(minimum_overlap * sampled.len() / distinctive.len());

        // Stage 1: Coarse ranking on 1D row mean -> top 60
        let mut coarse: Vec<(usize, f32)> = Vec::new();
        for offset in 1..band.len() {
            let mut cost = 0.0f32;
            let mut count = 0usize;
            for &row in &sampled {
                if row + offset < upper {
                    cost += (now_mean[row] - before_mean[row + offset]).abs();
                    count += 1;
                }
            }
            if count >= coarse_minimum {
                coarse.push((offset, cost / count as f32));
            }
        }
        coarse.sort_by(|a, b| a.1.total_cmp(&b.1));
        coarse.truncate(60);

        // Stage 2: Medium ranking on 8 column groups -> top 12
        let mut medium: Vec<(usize, f32)> = Vec::with_capacity(coarse.len());
        for &(offset, _) in &coarse {
            let mut cost = 0.0f32;
            let mut count = 0usize;
            for &row in &distinctive {
                if row + offset < upper {
                    let a_off = row * groups;
                    let b_off = (row + offset) * groups;
                    for g in 0..groups {
                        cost += (now_groups[a_off + g] - before_groups[b_off + g]).abs();
                    }
                    count += 1;
                }
            }
            if count > 0 {
                medium.push((offset, cost / count as f32));
            }
        }
        medium.sort_by(|a, b| a.1.total_cmp(&b.1));
        medium.truncate(12);

        // Stage 3: Raw-pixel L1 verification across moving columns (resolves fine text inside spreadsheets).
        let width = curr_frame.width;
        let row_bytes = width * 4;
        let sample_xs: Vec<usize> = {
            let mut xs = Vec::new();
            for &col in columns {
                let x0 = col * width / bands;
                let x1 = ((col + 1) * width / bands).min(width);
                let step = ((x1 - x0) / 3).max(1);
                let mut x = x0;
                while x < x1 {
                    xs.push(x);
                    x += step;
                }
            }
            if xs.is_empty() {
                (0..width).step_by((width / 64).max(1)).collect()
            } else {
                xs
            }
        };
        let row_stride = if distinctive.len() > 260 { 2 } else { 1 };
        let fine_rows: Vec<usize> = distinctive.iter().copied().step_by(row_stride).collect();
        let curr_bgra = curr_frame.format == crate::frame::PixelFormat::Bgra;
        let prev_bgra = prev_frame.format == crate::frame::PixelFormat::Bgra;
        let max_x = (width - 1) as isize;

        let pixel_cost = |offset: usize| -> f32 {
            let mut per_row: Vec<u32> = Vec::with_capacity(fine_rows.len());
            for &row in &fine_rows {
                if row + offset < upper {
                    let a_line = &curr_frame.pixels[row * row_bytes..(row + 1) * row_bytes];
                    let b_line = &prev_frame.pixels
                        [(row + offset) * row_bytes..(row + offset + 1) * row_bytes];
                    let mut total: u32 = 0;
                    for &x in &sample_xs {
                        let ax = (x as isize + curr_dx).clamp(0, max_x) as usize;
                        let ap = ax * 4;
                        let bp = x * 4;
                        let (ar, ag, ab) = if curr_bgra {
                            (a_line[ap + 2], a_line[ap + 1], a_line[ap])
                        } else {
                            (a_line[ap], a_line[ap + 1], a_line[ap + 2])
                        };
                        let (br, bg, bb) = if prev_bgra {
                            (b_line[bp + 2], b_line[bp + 1], b_line[bp])
                        } else {
                            (b_line[bp], b_line[bp + 1], b_line[bp + 2])
                        };
                        total += ar.abs_diff(br) as u32
                            + ag.abs_diff(bg) as u32
                            + ab.abs_diff(bb) as u32;
                    }
                    per_row.push(total);
                }
            }
            if per_row.is_empty() {
                return f32::INFINITY;
            }
            per_row.sort_unstable();
            // Keep 88% best-matching rows: ignores local animated banners while retaining unique table rows.
            let kept_len = (per_row.len() * 88 / 100).max(1);
            let sum: u64 = per_row[..kept_len].iter().map(|&v| v as u64).sum();
            sum as f32 / (kept_len * sample_xs.len() * 3) as f32
        };

        let mut scored: Vec<(usize, f32)> = medium
            .iter()
            .map(|&(offset, _)| (offset, pixel_cost(offset)))
            .collect();
        scored.sort_by(|a, b| a.1.total_cmp(&b.1));

        let Some(&(best, best_cost)) = scored.first() else {
            return Measurement::NoMatch("no shift leaves enough overlap".to_string());
        };
        let still = pixel_cost(0);
        if curr_dx == 0 && still < 2.5 && still <= best_cost {
            return Measurement::Still;
        }
        let runner_up = scored
            .iter()
            .skip(1)
            .find(|&&(off, _)| off.abs_diff(best) > 4)
            .map(|&(_, c)| c)
            .unwrap_or(f32::INFINITY);

        let clearly_better_than_runner_up =
            best_cost < runner_up * 0.85 || (best_cost < 2.0 && runner_up > best_cost + 0.8);

        if best_cost < 14.0 && best_cost < still * 0.65 && clearly_better_than_runner_up {
            Measurement::Found(best, best_cost)
        } else {
            Measurement::NoMatch(format!(
                "best {best} ({best_cost:.2}), still {still:.2}, other {runner_up:.2}, rows {}/{}",
                distinctive.len(),
                band.len()
            ))
        }
    }
}
