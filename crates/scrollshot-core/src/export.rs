use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::write::ZlibEncoder;
use flate2::Compression;

#[derive(Debug)]
pub enum ExportError {
    Io(io::Error),
    Png(String),
    InvalidDimensions(u32, u32),
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Png(e) => write!(f, "PNG encode error: {e}"),
            Self::InvalidDimensions(w, h) => write!(f, "Invalid image dimensions: {w}x{h}"),
        }
    }
}

impl std::error::Error for ExportError {}

impl From<io::Error> for ExportError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

/// Encodes tightly packed 8-bit RGBA pixels into PNG bytes.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, ExportError> {
    if width == 0 || height == 0 {
        return Err(ExportError::InvalidDimensions(width, height));
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or(ExportError::InvalidDimensions(width, height))?;
    if rgba.len() < expected {
        return Err(ExportError::InvalidDimensions(width, height));
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| ExportError::Png(e.to_string()))?;
        writer
            .write_image_data(&rgba[..expected])
            .map_err(|e| ExportError::Png(e.to_string()))?;
    }
    Ok(out)
}

/// Encodes RGBA pixels and writes them directly to a PNG file, returning the file size in bytes.
pub fn write_png_file(
    path: &Path,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<u64, ExportError> {
    let bytes = encode_png_rgba(width, height, rgba)?;
    std::fs::write(path, &bytes)?;
    Ok(bytes.len() as u64)
}

/// Streaming pure-Rust PDF 1.4 writer that flushes each page's zlib-compressed RGB image
/// directly to disk so multi-hundred-page captures keep constant memory.
pub struct StreamingPdfWriter {
    writer: BufWriter<File>,
    scale: f64,
    pos: u64,
    /// Byte offset of each PDF object (1-indexed; slot 0 unused).
    /// Object 1 = Catalog, Object 2 = Pages, written at `finish()`.
    offsets: Vec<u64>,
    page_object_ids: Vec<u32>,
    next_id: u32,
}

impl StreamingPdfWriter {
    const MAX_PDF_POINTS: f64 = 14_400.0;

    pub fn create(path: &Path, scale: f64) -> io::Result<Self> {
        let file = File::create(path)?;
        let mut writer = BufWriter::new(file);
        let header = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n";
        writer.write_all(header)?;
        Ok(Self {
            writer,
            scale: scale.max(1.0),
            pos: header.len() as u64,
            // Reserve index 0 (unused), 1 (Catalog), 2 (Pages)
            offsets: vec![0, 0, 0],
            page_object_ids: Vec::new(),
            next_id: 3,
        })
    }

    pub fn page_count(&self) -> usize {
        self.page_object_ids.len()
    }

    fn alloc_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        if self.offsets.len() <= id as usize {
            self.offsets.resize(id as usize + 1, 0);
        }
        id
    }

    fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
        self.writer.write_all(data)?;
        self.pos += data.len() as u64;
        Ok(())
    }

    /// Streams one RGBA segment as a lossless FlateDecode RGB PDF page.
    pub fn add_page_rgba(&mut self, width: u32, height: u32, rgba: &[u8]) -> io::Result<()> {
        if width == 0 || height == 0 {
            return Ok(());
        }
        let pixel_count = (width as usize) * (height as usize);
        let mut rgb = Vec::with_capacity(pixel_count * 3);
        for px in rgba[..pixel_count * 4].as_chunks::<4>().0 {
            let a = px[3] as u16;
            if a == 255 {
                rgb.push(px[0]);
                rgb.push(px[1]);
                rgb.push(px[2]);
            } else {
                // Composite premultiplied/straight alpha over white background for clean PDF viewing.
                let inv = 255 - a;
                rgb.push(((px[0] as u16 * a + 255 * inv) / 255) as u8);
                rgb.push(((px[1] as u16 * a + 255 * inv) / 255) as u8);
                rgb.push(((px[2] as u16 * a + 255 * inv) / 255) as u8);
            }
        }
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&rgb)?;
        let compressed = encoder.finish()?;
        drop(rgb);

        let mut pt_w = width as f64 / self.scale;
        let mut pt_h = height as f64 / self.scale;
        let longest = pt_w.max(pt_h);
        if longest > Self::MAX_PDF_POINTS {
            let fit = Self::MAX_PDF_POINTS / longest;
            pt_w *= fit;
            pt_h *= fit;
        }

        let img_id = self.alloc_id();
        let content_id = self.alloc_id();
        let page_id = self.alloc_id();

        // Image XObject
        self.offsets[img_id as usize] = self.pos;
        let img_header = format!(
            "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode /Length {} >>\nstream\n",
            compressed.len()
        );
        self.write_bytes(img_header.as_bytes())?;
        self.write_bytes(&compressed)?;
        self.write_bytes(b"\nendstream\nendobj\n")?;

        // Page content stream
        let content_stream = format!("q\n{pt_w:.2} 0 0 {pt_h:.2} 0 0 cm\n/Im0 Do\nQ\n");
        self.offsets[content_id as usize] = self.pos;
        let content_obj = format!(
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n{content_stream}endstream\nendobj\n",
            content_stream.len()
        );
        self.write_bytes(content_obj.as_bytes())?;

        // Page object
        self.offsets[page_id as usize] = self.pos;
        let page_obj = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pt_w:.2} {pt_h:.2}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n"
        );
        self.write_bytes(page_obj.as_bytes())?;
        self.page_object_ids.push(page_id);
        Ok(())
    }

    /// Finalizes the Pages tree, Catalog, and xref table, returning the final PDF file size in bytes.
    pub fn finish(mut self) -> io::Result<u64> {
        let kids: String = self
            .page_object_ids
            .iter()
            .map(|id| format!("{id} 0 R"))
            .collect::<Vec<_>>()
            .join(" ");

        // Object 2: Pages
        self.offsets[2] = self.pos;
        let pages_obj = format!(
            "2 0 obj\n<< /Type /Pages /Kids [{kids}] /Count {} >>\nendobj\n",
            self.page_object_ids.len()
        );
        self.write_bytes(pages_obj.as_bytes())?;

        // Object 1: Catalog
        self.offsets[1] = self.pos;
        self.write_bytes(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n")?;

        let xref_offset = self.pos;
        let total_objects = self.next_id as usize;
        let xref_header = format!("xref\n0 {total_objects}\n0000000000 65535 f \n");
        self.write_bytes(xref_header.as_bytes())?;
        for obj_id in 1..total_objects {
            let line = format!("{:010} 00000 n \n", self.offsets[obj_id]);
            self.write_bytes(line.as_bytes())?;
        }
        let trailer = format!(
            "trailer\n<< /Size {total_objects} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n"
        );
        self.write_bytes(trailer.as_bytes())?;
        self.writer.flush()?;
        Ok(self.pos)
    }
}
