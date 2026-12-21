//! Native preparation settings shared by controls and typed automation.
use crate::machine::FrameAnchor;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartFrom {
    #[default]
    WorkZero,
    CurrentPosition,
    FixedPoint,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    pub selected_only: bool,
    pub start: StartFrom,
    pub anchor: FrameAnchor,
    pub return_to_finish: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            selected_only: false,
            start: StartFrom::WorkZero,
            anchor: FrameAnchor::BottomLeft,
            return_to_finish: false,
        }
    }
}
