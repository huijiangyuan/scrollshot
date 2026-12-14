/// Direction of scrolling capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDirection {
    /// Top-to-bottom scrolling (produces a tall image).
    Vertical,
    /// Left-to-right scrolling (produces a wide image).
    Horizontal,
}

/// Pixel layout of a captured frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba,
    Bgra,
}

/// Transposes tightly packed 8-bit RGBA pixels `(width, height)` into `(height, width)`.
pub fn transpose_rgba(width: usize, height: usize, rgba: &[u8]) -> (usize, usize, Vec<u8>) {
    assert_eq!(rgba.len(), width * height * 4);
    let mut out = vec![0u8; rgba.len()];
    for y in 0..height {
        let src_row = y * width;
        for x in 0..width {
            let src = (src_row + x) * 4;
            let dst = (x * height + y) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (height, width, out)
}

/// One captured frame of the scrolling region (tightly packed 32-bit pixels).
#[derive(Debug, Clone)]
pub struct ScrollFrame {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
    pub format: PixelFormat,
}

impl ScrollFrame {
    pub fn new(width: usize, height: usize, pixels: Vec<u8>, format: PixelFormat) -> Self {
        assert_eq!(
            pixels.len(),
            width * height * 4,
            "pixel buffer length must equal width * height * 4"
        );
        Self {
            width,
            height,
            pixels,
            format,
        }
    }

    pub fn from_rgba(width: usize, height: usize, pixels: Vec<u8>) -> Self {
        Self::new(width, height, pixels, PixelFormat::Rgba)
    }

    /// Transposes `(width, height)` into `(height, width)` so horizontal scrolling can reuse
    /// the vertical stitcher, fixed-bar detector, gutter-shift matcher, and seam finder identically.
    pub fn transpose(&self) -> Self {
        let (new_w, new_h, pixels) = transpose_rgba(self.width, self.height, &self.pixels);
        Self {
            width: new_w,
            height: new_h,
            pixels,
            format: self.format,
        }
    }

    /// Computes a fast sampled content fingerprint (used to detect whether the screen changed).
    pub fn fingerprint(&self) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        let stride = (self.pixels.len() / 2048).max(4) & !3;
        let mut i = 0;
        while i + 3 < self.pixels.len() {
            let v = u32::from_ne_bytes([
                self.pixels[i],
                self.pixels[i + 1],
                self.pixels[i + 2],
                self.pixels[i + 3],
            ]);
            hash = (hash ^ v as u64).wrapping_mul(0x100000001b3);
            i += stride.max(4);
        }
        hash
    }

    /// Quantized gray level for each `(row, band)` in row-major order, optionally reading
    /// pixels shifted horizontally by `dx` (clamped to `[0, width)`). Used as a rare fallback
    /// when a spreadsheet/editor widens its left row-number gutter (e.g. row 999 -> 1000).
    pub(crate) fn levels_shifted(&self, bands: usize, dx: isize) -> Vec<u8> {
        let mut out = vec![0u8; self.height * bands];
        let starts: Vec<usize> = (0..=bands).map(|b| b * self.width / bands).collect();
        let step = (self.width / bands / 3).max(1);
        let row_bytes = self.width * 4;
        let max_x = (self.width - 1) as isize;

        for row in 0..self.height {
            let line = &self.pixels[row * row_bytes..(row + 1) * row_bytes];
            let out_row = &mut out[row * bands..(row + 1) * bands];
            for band in 0..bands {
                let mut sum: usize = 0;
                let mut count: usize = 0;
                let mut x = starts[band];
                let end = starts[band + 1];
                while x < end {
                    let sx = (x as isize + dx).clamp(0, max_x) as usize;
                    let p = sx * 4;
                    let (r, g, b) = match self.format {
                        PixelFormat::Rgba => (line[p], line[p + 1], line[p + 2]),
                        PixelFormat::Bgra => (line[p + 2], line[p + 1], line[p]),
                    };
                    sum += (r as usize) * 3 + (g as usize) * 6 + (b as usize);
                    count += 1;
                    x += step;
                }
                out_row[band] = ((sum / count.max(1)) / 24).min(255) as u8;
            }
        }
        out
    }

    /// Quantized gray level for each `(row, band)` in row-major order.
    /// Tolerates minor rendering / sub-pixel noise while preserving text line distinctiveness.
    pub(crate) fn levels(&self, bands: usize) -> Vec<u8> {
        self.levels_shifted(bands, 0)
    }

    /// Appends rows `[start_row..end_row)` into `dst` normalized as tightly packed RGBA.
    pub(crate) fn append_rows_as_rgba(&self, dst: &mut Vec<u8>, start_row: usize, end_row: usize) {
        if start_row >= end_row {
            return;
        }
        let row_bytes = self.width * 4;
        let slice = &self.pixels[start_row * row_bytes..end_row * row_bytes];
        match self.format {
            PixelFormat::Rgba => dst.extend_from_slice(slice),
            PixelFormat::Bgra => {
                dst.reserve(slice.len());
                for px in slice.as_chunks::<4>().0 {
                    dst.push(px[2]);
                    dst.push(px[1]);
                    dst.push(px[0]);
                    dst.push(px[3]);
                }
            }
        }
    }
}

/// Row fingerprint across selected column bands. Flat single-color rows are `plain`
/// and never determine an offset by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RowSignature {
    pub hash: u64,
    pub plain: bool,
}

impl RowSignature {
    pub fn rows(levels: &[u8], bands: usize, columns: &[usize]) -> Vec<Self> {
        let row_count = levels.len() / bands;
        let mut sigs = Vec::with_capacity(row_count);
        let first_col = columns.first().copied().unwrap_or(0);
        for row in 0..row_count {
            let line = &levels[row * bands..(row + 1) * bands];
            let first = line[first_col];
            let mut hash: u64 = 0xcbf29ce484222325;
            let mut plain = true;
            for &band in columns {
                let level = line[band];
                if level != first {
                    plain = false;
                }
                hash = (hash ^ level as u64).wrapping_mul(0x100000001b3);
            }
            sigs.push(Self { hash, plain });
        }
        sigs
    }
}
