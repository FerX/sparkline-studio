//! Source contour extraction/replacement without refitting untouched node records.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
impl NodeModel {
    pub fn contour_path(&self, index: usize) -> Result<BezPath, NodeError> {
        Self {
            subpaths: vec![self
                .subpaths
                .get(index)
                .ok_or(NodeError::InvalidNode)?
                .clone()],
        }
        .to_path()
    }
    pub fn replacing_contour(
        &self,
        index: usize,
        path: &BezPath,
        cancel: &AtomicBool,
    ) -> Result<Self, NodeError> {
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        let original = self.subpaths.get(index).ok_or(NodeError::InvalidNode)?;
        let replacement = Self::from_path_cancel(path, cancel)?;
        let remaining =
            self.subpaths.iter().map(|p| p.nodes.len()).sum::<usize>() - original.nodes.len();
        if remaining.saturating_add(replacement.subpaths.iter().map(|p| p.nodes.len()).sum())
            > MAX_NODES
        {
            return Err(NodeError::TooComplex);
        }
        let mut result = self.clone();
        result.subpaths.splice(index..=index, replacement.subpaths);
        result.validate()?;
        if cancel.load(Ordering::Acquire) {
            return Err(NodeError::Cancelled);
        }
        Ok(result)
    }
}
