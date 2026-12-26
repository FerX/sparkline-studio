//! Pure proposals. A still is never retained as a hidden source.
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
