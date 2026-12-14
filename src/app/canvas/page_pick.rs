//! Which Page a press on the canvas works on.
use crate::app::{Studio, Tool};
use crate::document::{ArtworkLocation, PageId};
use crate::workspace_canvas::WorkspaceLayout;
use kurbo::Point;

impl Studio {
    /// The Page a primary press at this workspace point belongs to, or `None`
    /// to stay where the editing is.
    ///
    /// With the selection tool, artwork under the pointer decides before any
    /// Page frame does: artwork of the active Page keeps that Page even where
    /// it lies over another Page, and outside every frame the artwork of
    /// another Page brings its Page with it. Otherwise the frame under the
    /// pointer decides.
    pub(in crate::app) fn press_page(
        &self,
        workspace: &WorkspaceLayout,
        point: Point,
    ) -> Option<PageId> {
        let selecting = self.tool == Tool::Select && self.editing_pool.is_none();
        let hit = |frame: &crate::workspace_canvas::PageFrame| {
            frame.visible
                && self
                    .hit_at_location(
                        ArtworkLocation::Page(frame.id),
                        [point.x - frame.origin[0], point.y - frame.origin[1]],
                    )
                    .is_some()
        };
        if selecting && workspace.active().is_some_and(|frame| hit(&frame)) {
            return None;
        }
        if let Some(frame) = workspace.page_at(point) {
            return Some(frame.id);
        }
        if !selecting {
            return None;
        }
        workspace
            .frames()
            .iter()
            .rev()
            .find(|frame| !frame.active && hit(frame))
            .map(|frame| frame.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;
    use eframe::egui;

    /// Two Pages side by side, 100 × 80 mm, 20 mm apart. The first holds a
    /// rectangle that reaches over the second and another beyond both.
    fn fixture() -> (Studio, PageId, PageId) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.objects.clear();
        app.doc.groups.clear();
        let first = app.doc.active_page;
        app.doc.pages[0].origin = [0., 0.];
        app.doc.pages[0].size = [100., 80.];
        let job = app.doc.active_job;
        let second = app
            .doc
            .add_page(job, "Second", [100., 80.], [120., 0.])
            .unwrap();
        app.doc.add(
            "Over the second",
            Geometry::Rectangle,
            [130., 10.],
            [40., 40.],
        );
        app.doc
            .add("Beyond both", Geometry::Rectangle, [300., 10.], [40., 40.]);
        app.doc.validate().unwrap();
        app.tool = Tool::Select;
        (app, first, second)
    }

    #[test]
    fn artwork_of_the_active_page_wins_over_another_page_frame_737() {
        let (app, first, second) = fixture();
        let layout = WorkspaceLayout::from_document(&app.doc);
        assert_eq!(app.doc.active_page, first);
        // On the outline of the rectangle that lies over the second Page.
        assert_eq!(app.press_page(&layout, Point::new(130., 30.)), None);
        // On the second Page, clear of that artwork: its frame decides.
        assert_eq!(app.press_page(&layout, Point::new(200., 70.)), Some(second));
        // A drawing tool goes by the frame even on that artwork.
        let mut drawing = app;
        drawing.tool = Tool::Rectangle;
        assert_eq!(
            drawing.press_page(&layout, Point::new(130., 30.)),
            Some(second)
        );
    }

    #[test]
    fn artwork_outside_every_frame_brings_its_own_page_737() {
        let (mut app, first, second) = fixture();
        app.doc.set_active_page(second).unwrap();
        let layout = WorkspaceLayout::from_document(&app.doc);
        // The rectangle beyond both Pages belongs to the first one.
        assert_eq!(app.press_page(&layout, Point::new(300., 30.)), Some(first));
        // Empty workspace changes nothing.
        assert_eq!(app.press_page(&layout, Point::new(500., 500.)), None);
        // Over the second Page's own frame the frame still decides, even on
        // artwork of the first Page.
        assert_eq!(app.press_page(&layout, Point::new(130., 30.)), Some(second));
        // A hidden Page's artwork cannot be picked.
        app.doc.pages[0].visible = false;
        let layout = WorkspaceLayout::from_document(&app.doc);
        assert_eq!(app.press_page(&layout, Point::new(300., 30.)), None);
    }
}
