//! Versioned values shared with the host; no document identities cross this boundary.
use serde::{Deserialize, Serialize};
pub const VERSION: u32 = 2;
pub const IDENTITY: &str = "SparkLine PDF worker protocol2 Hayro0.9.0 source-preserve3";
pub const MAX_INPUT: usize = 64 * 1024 * 1024;
pub const MAX_FRAME: usize = 512 * 1024 * 1024;
pub const MAX_PIXELS: u64 = 64_000_000;
pub const MAX_OBJECTS: usize = 100_000;
pub const MAX_ELEMENTS: usize = 1_000_000;
pub const MAX_INSTRUCTIONS: usize = 2_000_000;
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub pdf_base64: String,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Frame {
    Progress {
        version: u32,
        completed: usize,
        total: usize,
    },
    Report {
        version: u32,
        source_sha256: String,
        decoded_pixels: u64,
        pages: Vec<Page>,
    },
    Error {
        version: u32,
        message: String,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceGroup {
    pub id: usize,
    pub parent: Option<usize>,
    pub name: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub index: usize,
    pub size_mm: Option<[f64; 2]>,
    pub objects: Vec<Artwork>,
    pub groups: Vec<SourceGroup>,
    pub text_glyphs: usize,
    pub invisible_text_glyphs: usize,
    pub issues: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize)]
pub enum Op {
    M([f64; 2]),
    L([f64; 2]),
    Q([f64; 2], [f64; 2]),
    C([f64; 2], [f64; 2], [f64; 2]),
    Z,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Artwork {
    Path {
        ops: Vec<Op>,
        fill: Option<[u8; 3]>,
        even_odd: bool,
        stroke: Option<[u8; 3]>,
        stroke_width_mm: f64,
        text_outline: bool,
    },
    Image {
        width: u32,
        height: u32,
        rgba_base64: String,
        pixel_to_mm: [f64; 6],
    },
}
