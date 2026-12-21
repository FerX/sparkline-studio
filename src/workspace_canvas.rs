//! Pure Page-local to workspace presentation services.
//!
//! Document geometry remains Page-local. This module is the only canvas-side authority
//! that adds or removes a persisted `Page::origin`.

use crate::document::{Document, JobId, Object, Page, PageId};
use kurbo::{Affine, BezPath, Point, Rect};

pub const PAGE_GAP_MM: f64 = 20.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageFrame {
    pub id: PageId,
    pub job_id: JobId,
    pub origin: [f64; 2],
    pub size: [f64; 2],
    pub visible: bool,
    pub active: bool,
}

impl PageFrame {
    pub fn rect(self) -> Rect {
        Rect::new(
            self.origin[0],
            self.origin[1],
            self.origin[0] + self.size[0],
            self.origin[1] + self.size[1],
        )
    }

    pub fn page_to_workspace(self, point: Point) -> Point {
        Point::new(point.x + self.origin[0], point.y + self.origin[1])
    }

    pub fn workspace_to_page(self, point: Point) -> Point {
        Point::new(point.x - self.origin[0], point.y - self.origin[1])
    }

    pub fn map_path(self, path: &BezPath) -> BezPath {
        Affine::translate((self.origin[0], self.origin[1])) * path
    }

    pub fn map_bounds(self, bounds: Rect) -> Rect {
        Rect::new(
            bounds.x0 + self.origin[0],
            bounds.y0 + self.origin[1],
            bounds.x1 + self.origin[0],
            bounds.y1 + self.origin[1],
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceLayout {
    frames: Vec<PageFrame>,
}

impl WorkspaceLayout {
    pub fn for_view(document: &Document, single: bool) -> Self {
        let mut layout = Self::from_document(document);
        if single {
            layout.frames.retain(|frame| frame.active);
        }
        layout
    }

    pub fn from_document(document: &Document) -> Self {
        Self {
            frames: document
                .pages
                .iter()
                .map(|page| PageFrame {
                    id: page.id,
                    job_id: page.job_id,
                    origin: page.origin,
                    size: page.size,
                    visible: page.visible,
                    active: page.id == document.active_page,
                })
                .collect(),
        }
    }

    pub fn frames(&self) -> &[PageFrame] {
        &self.frames
    }

    pub fn active(&self) -> Option<PageFrame> {
        self.frames.iter().copied().find(|frame| frame.active)
    }

    pub fn frame(
        &self,
        location: impl Into<crate::document::ArtworkLocation>,
    ) -> Option<PageFrame> {
        let page_id = location.into().page_id()?;
        self.frames
            .iter()
            .copied()
            .find(|frame| frame.id == page_id)
    }

    /// Resolve overlaps deterministically: the active Page wins, then persisted order.
    /// Hidden Pages retain a navigable frame even though their artwork has no hit targets.
    pub fn page_at(&self, point: Point) -> Option<PageFrame> {
        self.active()
            .filter(|frame| frame.rect().contains(point))
            .or_else(|| {
                self.frames
                    .iter()
                    .copied()
                    .find(|frame| frame.rect().contains(point))
            })
    }

    pub fn workspace_bounds(&self) -> Option<Rect> {
        self.frames
            .iter()
            .map(|frame| frame.rect())
            .reduce(|left, right| left.union(right))
    }

    pub fn object_workspace_bounds(&self, object: &Object) -> Option<Rect> {
        match object.location {
            crate::document::ArtworkLocation::Page(_) => self
                .frame(object.location)
                .map(|f| f.map_bounds(object.bounds())),
            crate::document::ArtworkLocation::Unplaced { .. } => Some(object.bounds()),
        }
    }

    pub fn object_workspace_path(&self, object: &Object) -> Option<BezPath> {
        match object.location {
            crate::document::ArtworkLocation::Page(_) => self
                .frame(object.location)
                .map(|f| f.map_path(&object.path())),
            crate::document::ArtworkLocation::Unplaced { .. } => Some(object.path()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraFit {
    pub zoom: f64,
    /// Screen-space offset from the viewport minimum to workspace origin.
    pub offset: [f64; 2],
}

pub fn fit_rect(bounds: Rect, viewport: [f64; 2], padding: f64) -> Option<CameraFit> {
    let available = [viewport[0] - padding * 2.0, viewport[1] - padding * 2.0];
    if !bounds.is_finite()
        || bounds.width() <= 0.0
        || bounds.height() <= 0.0
        || available[0] <= 0.0
        || available[1] <= 0.0
    {
        return None;
    }
    let zoom = (available[0] / bounds.width()).min(available[1] / bounds.height());
    if !zoom.is_finite() || zoom <= 0.0 {
        return None;
    }
    let drawn = [bounds.width() * zoom, bounds.height() * zoom];
    let top_left = [
        (viewport[0] - drawn[0]) * 0.5,
        (viewport[1] - drawn[1]) * 0.5,
    ];
    Some(CameraFit {
        zoom,
        offset: [
            top_left[0] - bounds.x0 * zoom,
            top_left[1] - bounds.y0 * zoom,
        ],
    })
}

pub fn suggest_page_origin(document: &Document, job_id: JobId) -> [f64; 2] {
    let mut pages = document.pages.iter().filter(|page| page.job_id == job_id);
    let Some(first) = pages.next() else {
        return [0.0, 0.0];
    };
    let mut right = first.origin[0] + first.size[0];
    let mut row_y = first.origin[1];
    for page in pages {
        right = right.max(page.origin[0] + page.size[0]);
        row_y = row_y.min(page.origin[1]);
    }
    // Artwork that reaches past its Page keeps the next Page clear of it.
    let layout = WorkspaceLayout::from_document(document);
    for object in &document.objects {
        if document.location_job(object.location) == Some(job_id)
            && object.location.page_id().is_some()
            && document.construction_guide(object).is_none()
        {
            if let Some(bounds) = layout.object_workspace_bounds(object) {
                right = right.max(bounds.x1);
            }
        }
    }
    [right + PAGE_GAP_MM, row_y]
}

/// A new Job row starts in the first Job's column, below every existing Page.
pub fn suggest_job_origin(document: &Document, _new_page_size: [f64; 2]) -> [f64; 2] {
    let column = document.jobs.first().and_then(|first| {
        document
            .pages
            .iter()
            .filter(|page| page.job_id == first.id)
            .map(|page| page.origin[0])
            .reduce(f64::min)
    });
    // Below every Page and every piece of artwork, wherever it reaches.
    let layout = WorkspaceLayout::from_document(document);
    let bottom = document
        .pages
        .iter()
        .map(|page| page.origin[1] + page.size[1])
        .chain(
            document
                .objects
                .iter()
                .filter(|object| document.construction_guide(object).is_none())
                .filter_map(|object| layout.object_workspace_bounds(object))
                .map(|bounds| bounds.y1),
        )
        .filter(|value| value.is_finite())
        .reduce(f64::max);
    match (column, bottom) {
        (Some(column), Some(bottom)) => [column, bottom + PAGE_GAP_MM],
        _ => [0.0, 0.0],
    }
}

/// Close the column a removed Page occupied in its Job row: the Pages to its right
/// slide left until the nearest one starts at that column. A column another Page of
/// the Job still occupies stays as it is. The caller owns the document transaction.
pub fn close_page_column(pages: &mut [Page], job_id: JobId, column: f64) {
    let mut nearest: Option<f64> = None;
    for page in pages.iter().filter(|page| page.job_id == job_id) {
        if page.origin[0] == column {
            return;
        }
        if page.origin[0] > column {
            nearest = Some(nearest.map_or(page.origin[0], |x| x.min(page.origin[0])));
        }
    }
    let Some(nearest) = nearest else {
        return;
    };
    for page in pages
        .iter_mut()
        .filter(|page| page.job_id == job_id && page.origin[0] > column)
    {
        // Offsetting from the column places the nearest Page on it exactly.
        page.origin[0] = column + (page.origin[0] - nearest);
    }
}

/// Propose the explicit normalized Job-row/Page-column layout. The caller owns the
/// document transaction; this function never mutates Pages or artwork.
pub fn arranged_origins(document: &Document) -> Result<Vec<(PageId, [f64; 2])>, String> {
    let first_job = document.jobs.first().ok_or("Workspace has no Jobs")?;
    let first = document
        .pages
        .iter()
        .find(|page| page.job_id == first_job.id)
        .ok_or("Workspace has no Pages")?;
    arranged_origins_at(document, first.origin)
}

/// Explicit reorder operations retain the previous first-row anchor.
pub fn arranged_origins_at(
    document: &Document,
    anchor: [f64; 2],
) -> Result<Vec<(PageId, [f64; 2])>, String> {
    if anchor.iter().any(|value| !value.is_finite()) {
        return Err("Workspace anchor must be finite".into());
    }
    let anchor_x = anchor[0];
    let mut row_y = anchor[1];
    let mut previous_height = 0.0;
    let mut result = Vec::with_capacity(document.pages.len());
    for (row_index, job) in document.jobs.iter().enumerate() {
        let pages = document
            .pages
            .iter()
            .filter(|page| page.job_id == job.id)
            .collect::<Vec<_>>();
        if pages.is_empty() {
            return Err(format!("Job {} has no Pages", job.name));
        }
        let height = pages
            .iter()
            .map(|page| page.size[1])
            .fold(0.0_f64, f64::max);
        if row_index > 0 {
            // Page origins are upper-left in the canvas's Y-down workspace.
            row_y += previous_height + PAGE_GAP_MM;
        }
        previous_height = height;
        let mut x = anchor_x;
        for page in pages {
            result.push((page.id, [x, row_y]));
            x += page.size[0] + PAGE_GAP_MM;
        }
    }
    Ok(result)
}

/// Position a complete Job row without changing Page-local artwork coordinates.
pub fn move_job_row_origin(
    document: &mut Document,
    job_id: JobId,
    target: [f64; 2],
) -> Result<(), String> {
    let mut pages = document.pages.iter().filter(|page| page.job_id == job_id);
    let first = pages.next().ok_or("Copied Job has no Pages")?;
    let mut left = first.origin[0];
    let mut bottom = first.origin[1];
    for page in pages {
        left = left.min(page.origin[0]);
        bottom = bottom.min(page.origin[1]);
    }
    let delta = [target[0] - left, target[1] - bottom];
    for page in document
        .pages
        .iter_mut()
        .filter(|page| page.job_id == job_id)
    {
        page.origin[0] += delta[0];
        page.origin[1] += delta[1];
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;

    #[test]
    fn signed_page_translation_is_exact_and_does_not_touch_local_geometry() {
        let mut document = Document::default();
        document.pages[0].origin = [-35.5, 210.25];
        let id = document.add("Local", Geometry::Rectangle, [10.0, 20.0], [30.0, 40.0]);
        let object = document
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        let local_path = object.path();
        let layout = WorkspaceLayout::from_document(&document);
        let frame = layout.active().unwrap();
        let workspace = frame.page_to_workspace(Point::new(10.125, -2.75));
        assert_eq!(workspace, Point::new(-25.375, 207.5));
        assert_eq!(
            frame.workspace_to_page(workspace),
            Point::new(10.125, -2.75)
        );
        assert_eq!(object.path(), local_path);
        assert_eq!(
            layout.object_workspace_bounds(object).unwrap(),
            Rect::new(-25.5, 230.25, 4.5, 270.25)
        );
    }

    #[test]
    fn active_frame_wins_overlap_and_hidden_frame_remains_navigable() {
        let mut document = Document::default();
        let second = document
            .add_page(document.active_job, "Second", [100.0, 80.0], [0.0, 0.0])
            .unwrap();
        document.set_active_page(second).unwrap();
        document
            .pages
            .iter_mut()
            .find(|page| page.id == second)
            .unwrap()
            .visible = false;
        let layout = WorkspaceLayout::from_document(&document);
        let hit = layout.page_at(Point::new(20.0, 20.0)).unwrap();
        assert_eq!(hit.id, second);
        assert!(!hit.visible);
    }

    #[test]
    fn mixed_rows_bounds_and_fit_include_negative_origins() {
        let mut document = Document::default();
        document.pages[0].size = [100.0, 80.0];
        document
            .add_page(document.active_job, "Second", [50.0, 120.0], [120.0, 0.0])
            .unwrap();
        let other = document.add_job("Other").unwrap();
        let other_page = document
            .pages
            .iter_mut()
            .find(|p| p.job_id == other)
            .unwrap();
        other_page.origin = [-10.0, -240.0];
        other_page.size = [200.0, 100.0];
        let layout = WorkspaceLayout::from_document(&document);
        assert_eq!(
            layout.workspace_bounds().unwrap(),
            Rect::new(-10.0, -240.0, 190.0, 120.0)
        );
        let fit = fit_rect(layout.workspace_bounds().unwrap(), [1000.0, 700.0], 50.0).unwrap();
        assert!((fit.zoom - 5.0 / 3.0).abs() < 1e-12);
        let left = fit.offset[0] + -10.0 * fit.zoom;
        let right = fit.offset[0] + 190.0 * fit.zoom;
        assert!((left - (1000.0 - (right - left)) * 0.5).abs() < 1e-10);
    }

    #[test]
    fn new_page_and_job_suggestions_create_rows_without_mutation() {
        let mut document = Document::default();
        document.pages[0].size = [100.0, 80.0];
        document.pages[0].origin = [10.0, 25.0];
        let before = document.clone();
        assert_eq!(
            suggest_page_origin(&document, document.active_job),
            [130.0, 25.0]
        );
        assert_eq!(suggest_job_origin(&document, [90.0, 60.0]), [10.0, 125.0]);
        assert_eq!(document, before);
    }

    #[test]
    fn new_job_stays_below_every_page_in_an_existing_reverse_ordered_workspace() {
        let mut document = Document::default();
        document.pages[0].origin = [10.0, 300.0];
        document.pages[0].size = [100.0, 200.0];
        let last = document.add_job("Previously created above").unwrap();
        let page = document
            .pages
            .iter_mut()
            .find(|p| p.job_id == last)
            .unwrap();
        page.origin = [25.0, -200.0];
        page.size = [50.0, 60.0];
        let before = document.clone();
        assert_eq!(suggest_job_origin(&document, [80.0, 90.0]), [10.0, 520.0]);
        assert_eq!(document, before);
    }

    #[test]
    fn new_job_row_ignores_a_misaligned_last_row() {
        let mut document = Document::default();
        document.pages[0].origin = [10.0, 0.0];
        document.pages[0].size = [100.0, 80.0];
        let first_job = document.active_job;
        document
            .add_page(
                first_job,
                "Left of list start",
                [100.0, 80.0],
                [-110.0, 0.0],
            )
            .unwrap();
        let shifted = document.add_job("Shifted").unwrap();
        let page = document
            .pages
            .iter_mut()
            .find(|p| p.job_id == shifted)
            .unwrap();
        page.origin = [130.0, 100.0];
        page.size = [100.0, 80.0];
        assert_eq!(suggest_job_origin(&document, [90.0, 60.0]), [-110.0, 200.0]);
    }

    #[test]
    fn arrangement_separates_mixed_height_job_bounds() {
        let mut document = Document::default();
        document.pages[0].size = [100.0, 40.0];
        document.pages[0].origin = [15.0, 25.0];
        let second_job = document.add_job("Tall row").unwrap();
        document
            .pages
            .iter_mut()
            .find(|p| p.job_id == second_job)
            .unwrap()
            .size = [100.0, 200.0];
        document
            .add_page(second_job, "Taller page", [50.0, 250.0], [0.0, 0.0])
            .unwrap();
        let third_job = document.add_job("Short row").unwrap();
        document
            .pages
            .iter_mut()
            .find(|p| p.job_id == third_job)
            .unwrap()
            .size = [100.0, 30.0];
        let before = document.clone();
        let origins = arranged_origins(&document).unwrap();
        let rows = document
            .jobs
            .iter()
            .map(|job| {
                document
                    .pages
                    .iter()
                    .filter(|page| page.job_id == job.id)
                    .map(|page| {
                        let origin = origins.iter().find(|(id, _)| *id == page.id).unwrap().1;
                        Rect::from_origin_size((origin[0], origin[1]), (page.size[0], page.size[1]))
                    })
                    .reduce(|left, right| left.union(right))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        for pair in rows.windows(2) {
            assert_eq!(pair[1].y0 - pair[0].y1, PAGE_GAP_MM);
        }
        assert_eq!(origins[0].1, [15.0, 25.0]);
        assert_eq!(document, before);
    }

    #[test]
    fn explicit_arrangement_uses_job_rows_without_touching_local_artwork() {
        let mut document = Document::default();
        document.pages[0].origin = [10.0, 30.0];
        document.pages[0].size = [100.0, 80.0];
        document
            .add_page(document.active_job, "Second", [50.0, 120.0], [10.0, 30.0])
            .unwrap();
        let other = document.add_job("Other").unwrap();
        let other_page = document
            .pages
            .iter_mut()
            .find(|p| p.job_id == other)
            .unwrap();
        other_page.size = [200.0, 60.0];
        let id = document.add("Local", Geometry::Rectangle, [3.0, 4.0], [5.0, 6.0]);
        let local = document
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap()
            .clone();

        assert_eq!(
            arranged_origins(&document).unwrap(),
            vec![(0, [10.0, 30.0]), (1, [130.0, 30.0]), (2, [10.0, 170.0])]
        );
        assert_eq!(
            document.objects.iter().find(|object| object.id == id),
            Some(&local)
        );
    }
}
