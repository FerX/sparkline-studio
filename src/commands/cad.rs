//! CAD edits are detached proposals, including creation of the reference layer.
pub(crate) mod joint;
use super::{Document, Proposal};
use crate::cad::{Error, Mode, Primitive, Result, Round, EPS};
use crate::document::{ContentSource, Geometry, Object};
use crate::drawing::{ArcDirection, DrawingKind, DrawingSource};
use crate::palette::PaletteKey;
use kurbo::{ParamCurveNearest, PathSeg, Point, Vec2};

pub(crate) fn construction_line_ids(doc: &Document) -> impl Iterator<Item = u64> + '_ {
    doc.objects_at(doc.active_page.into())
        .filter(|o| doc.construction_guide(o).is_some())
        .map(|o| o.id)
}

pub(crate) fn circular(o: &Object) -> Option<Round> {
    let map = |p| o.placement.map_point(p);
    let frame = |p: Point, rx: f64, ry: f64| {
        let center = map(p);
        let x = map(p + Vec2::new(rx, 0.)) - center;
        let y = map(p + Vec2::new(0., ry)) - center;
        let radius = x.hypot();
        ((radius - y.hypot()).abs() <= EPS && x.dot(y).abs() <= EPS * radius)
            .then_some((center, radius))
    };
    if matches!(o.geometry, Geometry::Ellipse) {
        let [w, h] = o.size;
        let (c, r) = frame(
            Point::new(o.origin[0] + w * 0.5, o.origin[1] + h * 0.5),
            w * 0.5,
            h * 0.5,
        )?;
        return Some(Round::circle(c, r));
    }
    let Some(ContentSource::Drawing(source)) = &o.content_source else {
        return None;
    };
    let center = crate::drawing::source_arc_center(source)?;
    let p = |i: usize| Point::new(source.points[i][0], source.points[i][1]);
    let radius = center.distance(p(1));
    let (center, radius) = frame(center, radius, radius)?;
    match source.kind {
        DrawingKind::ArcThreePoint => Round::through(map(p(0)), map(p(1)), map(p(2))).ok(),
        DrawingKind::ArcCenterStartEnd { direction } => {
            let start = (map(p(1)) - center).angle();
            let sign = if direction == ArcDirection::Clockwise {
                1.
            } else {
                -1.
            } * o.placement.determinant().signum();
            let sweep = sign
                * (((map(p(2)) - center).angle() - start) * sign).rem_euclid(std::f64::consts::TAU);
            Some(Round {
                center,
                radius,
                start,
                sweep,
            })
        }
        _ => None,
    }
}

/// Read analytic circles before consulting their cubic display paths.
pub(crate) fn geometry(
    doc: &Document,
    cursor: Option<Point>,
    mut budget: usize,
) -> Result<Vec<Primitive>> {
    let guides = cursor.is_none();
    let mut result = Vec::new();
    for o in doc
        .objects_at(doc.active_page.into())
        .rev()
        .filter(|o| doc.artwork_visible(o) && !o.is_no_go())
    {
        if guides && doc.layer(o.layer_id).and_then(|l| l.palette_key) != Some(PaletteKey::Tool1) {
            continue;
        }
        if let Some(guide) = doc.construction_guide(o) {
            if let Some(point) = cursor {
                if !guide.admits(point) {
                    continue;
                }
            } else {
                if let Some(line) = guide.visible {
                    budget = budget.checked_sub(2).ok_or(Error::TooComplex)?;
                    result.push(Primitive::Line(line));
                }
                continue;
            }
        }
        let cost = match &o.geometry {
            Geometry::Path { ops } => ops.len(),
            _ => 4,
        };
        budget = budget.checked_sub(cost.max(1)).ok_or(Error::TooComplex)?;
        if let Some(r) = circular(o).filter(|r| r.valid()) {
            result.push(Primitive::Round(r));
        } else if matches!(o.geometry, Geometry::Path { .. } | Geometry::Rectangle) {
            for seg in o.path().segments() {
                match seg {
                    PathSeg::Line(l) if l.p0.distance(l.p1) > EPS => {
                        result.push(Primitive::Line(l))
                    }
                    PathSeg::Line(_) => {}
                    _ if guides => return Err(Error::NeedEdge),
                    _ => {}
                }
            }
        } else if guides {
            return Err(Error::NeedEdge);
        }
    }
    Ok(result)
}

pub(crate) fn pick(doc: &Document, point: Point, tolerance: f64, mode: Mode) -> Result<Primitive> {
    let mut best = None;
    let mut limit = tolerance;
    let error = match mode {
        Mode::Parallel | Mode::Perpendicular => Error::NeedLine,
        Mode::Common | Mode::Concentric => Error::NeedCircle,
        _ => Error::NeedEdge,
    };
    for edge in geometry(doc, Some(point), 16384)? {
        let distance = match edge {
            Primitive::Line(l) if error != Error::NeedCircle => {
                l.nearest(point, EPS).distance_sq.sqrt()
            }
            Primitive::Round(r) if error != Error::NeedLine => {
                if r.parameter(point).is_some() {
                    (point.distance(r.center) - r.radius).abs()
                } else {
                    point.distance(r.at(0.)).min(point.distance(r.at(1.)))
                }
            }
            _ => continue,
        };
        if distance < limit {
            limit = distance;
            best = Some(edge)
        }
    }
    best.ok_or(error)
}

pub(crate) fn dimension_target(doc: &Document, id: u64) -> Option<&Object> {
    doc.objects_at(doc.active_page.into()).find(|o| {
        o.id == id
            && doc.artwork_visible(o)
            && !o.is_no_go()
            && !o.drafting.construction
            && doc.construction_guide(o).is_none()
            && !matches!(o.geometry, Geometry::Image { .. })
            && crate::reference_points::reference_point(o).is_none()
    })
}

/// Filter obsolete annotations after a change of geometry, without rewriting the file.
pub(crate) fn compatible_dimensions(
    o: &Object,
    mut dim: crate::cad::Dimensions,
) -> crate::cad::Dimensions {
    let circle = circular(o).filter(|r| r.valid());
    let line = o.single_line();
    if let Some(l) = line {
        dim.width &= (l.p1.x - l.p0.x).abs() > EPS;
        dim.height &= (l.p1.y - l.p0.y).abs() > EPS;
    }
    dim.radius &= circle.is_some();
    dim.diameter &= circle.is_some();
    dim.length &= line.is_some();
    dim.angle &= line.is_some() || circle.is_some_and(|r| !r.full());
    dim
}

pub(crate) fn set_dimensions(
    doc: &mut Document,
    id: u64,
    dim: Option<crate::cad::Dimensions>,
) -> std::result::Result<(), String> {
    let o = dimension_target(doc, id).ok_or("Select a visible object on the active page")?;
    if doc.version < crate::document::DRAFTING_VERSION
        || dim.is_some_and(|d| !d.valid() || compatible_dimensions(o, d) != d)
    {
        return Err("Invalid dimensions for the selected object".into());
    }
    doc.objects
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or("Object not found")?
        .drafting
        .dimensions = dim;
    Ok(())
}

fn destination(doc: &mut Document, guide: bool) -> Result<u64> {
    let id = if guide {
        doc.resolve_palette_layer(PaletteKey::Tool1)
            .map_err(|_| Error::Invalid)?
    } else {
        doc.active_layer_id()
    };
    let layer = doc.layer(id).ok_or(Error::Invalid)?;
    if !guide && layer.palette_key.is_some_and(PaletteKey::is_tool) {
        return Err(Error::WorkLayer);
    }
    if !layer.view_enabled {
        return Err(Error::Hidden);
    }
    Ok(id)
}

pub(crate) fn create(
    source: &Document,
    items: &[Primitive],
    guide: bool,
    mode: Mode,
) -> Result<Proposal> {
    if items.is_empty()
        || items.iter().any(|s| !s.valid())
        || source.next_id.checked_add(items.len() as u64).is_none()
    {
        return Err(Error::Invalid);
    }
    let mut doc = source.clone();
    let id = destination(&mut doc, guide)?;
    let color = doc.layer(id).ok_or(Error::Invalid)?.color;
    let mut selection = Vec::new();
    for item in items {
        let name = if guide {
            "CAD guide"
        } else {
            match item {
                Primitive::Line(_) => "CAD segment",
                Primitive::Round(r) if r.full() => "CAD circle",
                Primitive::Round(_) => "CAD arc",
            }
        };
        let added = doc.add(name, Geometry::Path { ops: vec![] }, [0., 0.], [1., 1.]);
        let obj = doc.objects.last_mut().ok_or(Error::Invalid)?;
        obj.layer_id = id;
        obj.color = color;
        match item {
            Primitive::Round(r) if r.full() => {
                obj.geometry = Geometry::Ellipse;
                obj.origin = [r.center.x - r.radius, r.center.y - r.radius];
                obj.size = [2. * r.radius; 2];
            }
            Primitive::Round(r) => {
                super::replace_path(obj, item.path()).map_err(|_| Error::Invalid)?;
                let source = DrawingSource {
                    kind: DrawingKind::ArcCenterStartEnd {
                        direction: if r.sweep > 0. {
                            ArcDirection::Clockwise
                        } else {
                            ArcDirection::CounterClockwise
                        },
                    },
                    points: [r.center, r.at(0.), r.at(1.)].map(|p| [p.x, p.y]).to_vec(),
                    handles: vec![],
                    closed: false,
                };
                source.validate().map_err(|_| Error::Invalid)?;
                obj.content_source = Some(ContentSource::Drawing(Box::new(source)));
            }
            Primitive::Line(line) => {
                if mode.construction_line() {
                    if crate::cad::visible_line(*line, source.page_size()).is_none() {
                        return Err(Error::OutsidePage);
                    }
                    obj.drafting.construction = source.version >= crate::document::DRAFTING_VERSION;
                }
                super::replace_path(obj, item.path()).map_err(|_| Error::Invalid)?
            }
        }
        if !guide {
            selection.push(added)
        }
    }
    if doc.active_layer_id() != source.active_layer_id() {
        return Err(Error::Invalid);
    }
    doc.validate().map_err(|_| Error::Invalid)?;
    Ok(Proposal {
        document: doc,
        selection,
    })
}

pub(crate) fn profile(source: &Document, path: kurbo::BezPath, name: &str) -> Result<Proposal> {
    if path.elements().len() < 2 || !path.is_finite() || source.next_id == u64::MAX {
        return Err(Error::Invalid);
    }
    let mut doc = source.clone();
    let layer = destination(&mut doc, false)?;
    let color = doc.layer(layer).ok_or(Error::Invalid)?.color;
    let id = doc.add(name, Geometry::Path { ops: vec![] }, [0., 0.], [1., 1.]);
    let obj = doc.objects.last_mut().ok_or(Error::Invalid)?;
    obj.layer_id = layer;
    obj.color = color;
    super::replace_path(obj, path).map_err(|_| Error::Invalid)?;
    doc.validate().map_err(|_| Error::Invalid)?;
    Ok(Proposal {
        document: doc,
        selection: vec![id],
    })
}
