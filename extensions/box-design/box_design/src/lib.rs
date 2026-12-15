pub mod adapter;
pub mod assembly;
pub mod cancel;
pub mod carton;
pub mod coupon;
pub mod error;
pub mod generator;
mod geometry;
mod layout;
pub mod migration;
pub mod partition;
pub mod polyhedron;
pub mod split;
pub mod svg;
pub mod types;

pub use adapter::{
    BoxDesignService, BoxHostAdapter, PreparedPublication, ProcessingRole, PublicationGeometry,
    PublicationGuard, PublicationItem, RustBoxDesignService,
};
pub use cancel::CancellationToken;
pub use coupon::{CouponRequest, JointCouponDefinition};
pub use error::BoxError;
pub use generator::{generate, review_splits, validate_definition};
pub use migration::migrate_legacy_json;
pub use split::{
    center_seam, distribute_seam_group, move_seam, panel_source_signature, suggest_panel_override,
    PlannedSeam, ProtectedZone, ProtectedZoneKind, SplitPanelPlan, SplitPanelReview, SplitReview,
};
pub use types::*;
