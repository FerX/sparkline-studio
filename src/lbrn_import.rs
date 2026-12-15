//! Read-only, bounded LBRN artwork decoding. The proposal imports validated layer settings.
//!
//! Source coordinates remain f64 millimetres/Y-up. The proposal applies the
//! source_to_document transform once, reports omissions and drops the source XML.
mod geometry;
mod images;
mod layers;
mod model;
mod page;
pub(crate) use page::PageFormat;
mod parse;
mod path;
pub(crate) mod proposal;

pub use model::*;
pub use parse::read;

#[cfg(test)]
mod tests;
