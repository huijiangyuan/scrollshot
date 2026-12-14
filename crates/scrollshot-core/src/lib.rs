pub mod export;
pub mod frame;
pub mod planner;
pub mod segmenter;
pub mod stitcher;

pub use export::{encode_png_rgba, write_png_file, ExportError, StreamingPdfWriter};
pub use frame::{transpose_rgba, PixelFormat, ScrollDirection, ScrollFrame};
pub use planner::{AutoScrollAction, AutoScrollOutcome, AutoScrollPlanner, ScrollSpeed};
pub use segmenter::{
    find_best_seam_row, CaptureSummary, OutputFormat, PageBasis, PageMetrics, SavedSegment,
    SegmentConfig, SplitMode, StreamingSegmenter,
};
pub use stitcher::{ScrollStitcher, StitchStep};
