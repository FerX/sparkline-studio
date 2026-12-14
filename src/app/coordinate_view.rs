//! Position fields use the owning Page frame; unplaced artwork uses its Job frame.
use super::*;
impl Studio {
    /// Display conversion only: document geometry remains Page-local and Y-down.
    pub(super) fn page_device_point(
        &self,
        location: impl Into<crate::document::ArtworkLocation>,
        point: [f64; 2],
        inverse: bool,
    ) -> [f64; 2] {
        let crate::document::ArtworkLocation::Page(page_id) = location.into() else {
            return point;
        };
        let Some(profile) = self.active_machine_profile() else {
            return point;
        };
        let Some(page) = self.doc.pages.iter().find(|p| p.id == page_id) else {
            return point;
        };
        if inverse {
            let canonical = profile.origin.map_point(point, profile.workspace_mm);
            [canonical[0], page.size[1] - canonical[1]]
        } else {
            profile
                .origin
                .map_point([point[0], page.size[1] - point[1]], profile.workspace_mm)
        }
    }

    /// Geometry and machine coordinates are already local to their artwork owner.
    pub(super) fn position_display_offset(
        &self,
        _location: impl Into<crate::document::ArtworkLocation>,
    ) -> [f64; 2] {
        [0., 0.]
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arbitrary_workspace_origins_never_change_page_position_fields() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        for origin in [[-37.25, 215.125], [100_000.25, -100_000.5]] {
            app.doc.pages[0].origin = origin;
            let before = app.doc.clone();
            assert_eq!(app.position_display_offset(app.doc.active_page), [0., 0.]);
            assert_eq!(app.doc, before);
            assert_eq!(app.revision, 0);
        }
    }
}
