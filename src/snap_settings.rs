//! Pure document snapping configuration shared with new-file defaults.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct SnapPreferences {
    /// Transient import marker: missing legacy document field, never a saved option.
    #[serde(skip)]
    pub(crate) inherited_defaults: bool,
    pub enabled: bool,
    pub endpoint: bool,
    pub midpoint: bool,
    pub center: bool,
    pub intersections: bool,
    pub perpendicular: bool,
    pub tangent: bool,
    pub nearest: bool,
    pub grid: bool,
    pub grid_step_mm: f64,
    pub bbox_corners: bool,
    pub bbox_edges: bool,
    pub bbox_midpoints: bool,
    pub bbox_center: bool,
    pub page_edges: bool,
    pub page_center: bool,
    pub alignment: bool,
    pub equal_spacing: bool,
    pub rotation_angles: bool,
    pub rotation_alignment: bool,
    pub rotation_step_degrees: u8,
}

impl Default for SnapPreferences {
    fn default() -> Self {
        Self {
            inherited_defaults: false,
            enabled: false,
            endpoint: true,
            midpoint: true,
            center: true,
            intersections: true,
            perpendicular: true,
            // Additive modes stay opt-in so existing preference files retain the
            // shipped endpoint/intersection winner behavior.
            tangent: false,
            nearest: false,
            grid: false,
            grid_step_mm: 1.0,
            bbox_corners: false,
            bbox_edges: false,
            bbox_midpoints: false,
            bbox_center: false,
            page_edges: false,
            page_center: false,
            alignment: false,
            equal_spacing: false,
            rotation_angles: false,
            rotation_alignment: false,
            rotation_step_degrees: 15,
        }
    }
}

impl SnapPreferences {
    /// Shared Page-grid lattice. Display decimation must remain an integer
    /// multiple of this value and must never change snapping precision.
    pub fn base_grid_step_mm(&self) -> f64 {
        self.grid_step_mm
    }
}

impl SnapPreferences {
    pub fn validate(&self) -> Result<(), String> {
        if ![5, 10, 15, 30].contains(&self.rotation_step_degrees) {
            return Err("Invalid rotation snap step".into());
        }
        if !self.grid_step_mm.is_finite() || !(0.001..=10_000.).contains(&self.grid_step_mm) {
            return Err("Invalid snap grid step".into());
        }
        Ok(())
    }
}
