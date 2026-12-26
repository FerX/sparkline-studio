//! Pure proposals. A still is never retained as a hidden source.
pub mod layout;
pub mod stock;
use super::{
    image::{propose_from_source, ImageDestination, ImageSpec},
    Document, Proposal,
};
use crate::{
    camera::{
        region::{Bounds, Grid, Window},
        Fault, Frame, Result, Stop,
    },
    image_tools::ImageSource,
};

pub fn inside([a, b]: Bounds, size: [f64; 2]) -> bool {
    (0..2).all(|i| a[i] >= 0. && a[i] < b[i] && b[i] <= size[i])
}
pub fn crop(
    doc: &Document,
    layer: u64,
    grid: Grid,
    frame: &Frame,
    area: Window,
    stop: &Stop,
) -> Result<Proposal> {
    let bounds = grid.bounds(area)?;
    if !inside(bounds, doc.page_size())
        || !doc
            .active_job_layers()
            .any(|l| l.id == layer && l.view_enabled)
    {
        return Err(Fault::Stale);
    }
    let size_mm = [0, 1].map(|i| bounds[1][i] - bounds[0][i]);
    let rgba = grid.crop(frame, area, stop)?;
    let source = ImageSource::new(
        area[1][0] - area[0][0],
        area[1][1] - area[0][1],
        rgba.into(),
        size_mm,
    )
    .map_err(|_| Fault::Format)?;
    let target = ImageDestination {
        name: "Camera crop".into(),
        location: doc.active_page.into(),
        layer_id: layer,
        origin_mm: bounds[0],
        size_mm,
    };
    let spec = ImageSpec {
        crop: None,
        flip_horizontal: false,
        flip_vertical: false,
        quarter_turn: Default::default(),
        tone: Default::default(),
    };
    propose_from_source(doc, source, &spec, &target, stop.flag()).map_err(|_| Fault::Format)
}

pub fn vectors(
    doc: &Document,
    layer: u64,
    map: &crate::camera::contour::Map,
    chosen: &[bool],
    stop: &Stop,
) -> Result<Proposal> {
    let color = doc
        .active_job_layers()
        .find(|l| l.id == layer && l.view_enabled)
        .ok_or(Fault::Stale)?
        .color;
    if chosen.len() != map.pieces.len() || !chosen.contains(&true) {
        return Err(Fault::Stale);
    }
    let mut draft = doc.clone();
    let mut selection = Vec::new();
    for (i, p) in map.pieces.iter().enumerate().filter(|(i, _)| chosen[*i]) {
        stop.check()?;
        if draft.next_id == u64::MAX
            || draft.objects.len() >= crate::document::MAX_DOCUMENT_OBJECTS
            || !inside(map.grid.bounds(p.bbox)?, doc.page_size())
        {
            return Err(Fault::Dimensions);
        }
        let mut path = kurbo::BezPath::new();
        for ring in &p.rings {
            for (j, &v) in ring.iter().enumerate() {
                let [x, y] = map.grid.point(v);
                if j == 0 {
                    path.move_to((x, y))
                } else {
                    path.line_to((x, y))
                }
            }
            path.close_path();
        }
        let (geometry, origin, size) =
            super::image_trace::normalized_geometry(&path, [0., 0.]).ok_or(Fault::Format)?;
        selection.push(draft.add(&format!("Contour {}", i + 1), geometry, origin, size));
        let o = draft.objects.last_mut().ok_or(Fault::Format)?;
        o.color = color;
        o.layer_id = layer;
    }
    draft.validate().map_err(|_| Fault::Format)?;
    Ok(Proposal {
        document: draft,
        selection,
    })
}
