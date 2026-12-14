//! Persistent stock restrictions; visibility and layer settings never disable them.
use super::{ArtworkLocation, ArtworkNestingRole, Document, Geometry};
use kurbo::{PathEl, Shape};

pub(super) fn validate(document: &Document) -> Result<(), String> {
    for object in document
        .objects
        .iter()
        .filter(|o| o.nesting_role == ArtworkNestingRole::CutoutPart)
    {
        if document.version < 32
            || !matches!(object.geometry, Geometry::Path { .. })
            || object.processing_policy != super::ArtworkProcessingPolicy::LineOnly
        {
            return Err("Usable cut-outs require schema 32 and a Line-only compound path".into());
        }
    }
    for object in document.objects.iter().filter(|o| o.is_no_go()) {
        if document.version < 32 {
            return Err("No-go zones require project schema 32; use explicit Save As".into());
        }
        let ArtworkLocation::Page(page_id) = object.location else {
            return Err("No-go zones must belong to a Page".into());
        };
        let page = document
            .pages
            .iter()
            .find(|p| p.id == page_id)
            .ok_or("No-go zone Page is missing")?;
        if matches!(
            object.geometry,
            Geometry::Image { .. } | Geometry::Curve { .. }
        ) {
            return Err("A no-go zone requires a closed vector contour".into());
        }
        let path = object.path();
        let area = path.area().abs();
        if !area.is_finite() || area <= 1e-12 {
            return Err("A no-go zone requires positive non-collapsed material area".into());
        }
        if path
            .elements()
            .iter()
            .filter(|el| matches!(el, PathEl::MoveTo(_)))
            .count()
            != 1
            || !matches!(path.elements().last(), Some(PathEl::ClosePath))
        {
            return Err("A no-go zone requires one closed contour".into());
        }
        let b = object.bounds();
        if ![b.x0, b.y0, b.x1, b.y1].iter().all(|n| n.is_finite())
            || b.width() <= 0.0
            || b.height() <= 0.0
            || b.x0 < 0.0
            || b.y0 < 0.0
            || b.x1 > page.size[0]
            || b.y1 > page.size[1]
        {
            return Err("Keep the complete no-go zone inside its Page".into());
        }
        if document
            .groups
            .iter()
            .any(|g| g.member_ids.contains(&object.id))
            || document
                .linked_artwork
                .iter()
                .any(|l| l.endpoint_ids().contains(&object.id))
        {
            return Err("No-go zones must be independent of groups and linked artwork".into());
        }
    }
    Ok(())
}

impl super::Object {
    pub fn is_no_go(&self) -> bool {
        self.nesting_role == ArtworkNestingRole::NoGo
    }
}
