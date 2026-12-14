//! Standalone, deterministic nesting service.
//!
//! Search and verification intentionally use different geometry implementations:
//! the search uses the small predicates in `search`, while acceptance uses `geo`
//! boolean operations in `verify`.

pub mod adapter;
pub mod analytic;
mod contacts;
pub mod dto;
pub mod equal_sets;
mod geom;
mod raster;
pub mod rigid;
pub mod search;
pub mod service;
pub mod verify;

pub use adapter::*;
pub use dto::*;
pub use service::{CancellationToken, NestService, NestingControl, ProgressSink};
pub use verify::{verify_outcome, VerificationError};
