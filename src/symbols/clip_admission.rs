//! Local SVG reference validation and conservative, curve-preserving clip admission.
use super::*;
use std::collections::{HashMap, HashSet};

const CLIP_ERROR: &str =
    "This symbol requires unsupported SVG clipping; editable contours cannot be preserved";

pub(super) fn local_clip_id(value: &str) -> Result<Option<&str>, String> {
    if value == "none" {
        return Ok(None);
    }
    let id = value
        .strip_prefix("url(#")
        .and_then(|v| v.strip_suffix(')'))
        .ok_or("Symbol clipping requires a local fragment reference")?;
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("Symbol clipping has an unsupported fragment identifier".into());
    }
    Ok(Some(id))
}

pub(super) fn validate_references(document: &roxmltree::Document<'_>) -> Result<(), String> {
    let elements: Vec<_> = document.descendants().filter(|n| n.is_element()).collect();
    if !elements
        .iter()
        .any(|n| n.tag_name().name() == "clipPath" || n.has_attribute("clip-path"))
    {
        return Ok(());
    }
    let mut ids = HashMap::new();
    for node in &elements {
        if let Some(id) = node.attribute("id") {
            if ids.insert(id, *node).is_some() {
                return Err("Symbol clipping has ambiguous duplicate identifiers".into());
            }
        }
    }
    for node in &elements {
        if let Some(value) = node.attribute("clip-path") {
            if let Some(id) = local_clip_id(value)? {
                let target = ids
                    .get(id)
                    .ok_or("Symbol clipping reference is unresolved")?;
                if target.tag_name().name() != "clipPath" {
                    return Err("Symbol clipping reference does not identify a clipPath".into());
                }
            }
        }
        if node.tag_name().name() == "clipPath" {
            if let Some(units) = node.attribute("clipPathUnits") {
                if !matches!(units, "userSpaceOnUse" | "objectBoundingBox") {
                    return Err("Symbol clipping has unsupported coordinate units".into());
                }
            }
        }
    }
    let mut visiting = HashSet::new();
    let mut complete = HashSet::new();
    let mut budget = MAX_PATHS * 8;
    for node in elements
        .iter()
        .filter(|n| n.tag_name().name() == "clipPath")
    {
        visit(*node, &ids, &mut visiting, &mut complete, &mut budget, 0)?;
    }
    Ok(())
}

fn visit<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    ids: &HashMap<&str, roxmltree::Node<'a, 'input>>,
    visiting: &mut HashSet<roxmltree::NodeId>,
    complete: &mut HashSet<roxmltree::NodeId>,
    budget: &mut usize,
    depth: usize,
) -> Result<(), String> {
    if visiting.contains(&node.id()) || depth > 32 || *budget == 0 {
        return Err("Symbol clipping reference graph is cyclic or exceeds supported limits".into());
    }
    if complete.contains(&node.id()) {
        return Ok(());
    }
    *budget -= 1;
    visiting.insert(node.id());
    for child in node.children().filter(|n| n.is_element()) {
        visit(child, ids, visiting, complete, budget, depth + 1)?;
    }
    for attribute in node.attributes() {
        let id = match attribute.name() {
            "clip-path" => local_clip_id(attribute.value())?,
            "href" => Some(
                attribute
                    .value()
                    .strip_prefix('#')
                    .ok_or("Symbol clipping requires a local reference")?,
            ),
            _ => None,
        };
        if let Some(id) = id {
            let target = ids
                .get(id)
                .ok_or("Symbol clipping reference is unresolved")?;
            visit(*target, ids, visiting, complete, budget, depth + 1)?;
        }
    }
    visiting.remove(&node.id());
    complete.insert(node.id());
    Ok(())
}

fn affine(transform: resvg::tiny_skia::Transform) -> Affine {
    Affine::new([
        transform.sx as f64,
        transform.ky as f64,
        transform.kx as f64,
        transform.sy as f64,
        transform.tx as f64,
        transform.ty as f64,
    ])
}

#[derive(Clone)]
pub(super) struct RectangleClip {
    inverse: Affine,
    world: Affine,
    rect: kurbo::Rect,
}
impl RectangleClip {
    pub(super) fn apply(&self, original: BezPath, cancel: &AtomicBool) -> Result<BezPath, String> {
        let mut local = original.clone();
        local.apply_affine(self.inverse);
        if self.rect.contains_rect(local.bounding_box()) {
            return Ok(original);
        }
        let mut clipped = super::rectangle_clip::clip(&local, self.rect, cancel)?;
        if clipped == local {
            return Ok(original);
        }
        clipped.apply_affine(self.world);
        Ok(clipped)
    }
}
pub(super) fn for_group(group: &resvg::usvg::Group) -> Result<Option<RectangleClip>, String> {
    let Some(clip) = group.clip_path() else {
        return Ok(None);
    };
    if clip.clip_path().is_some() {
        return Err(CLIP_ERROR.into());
    }
    let path = rectangle_path(clip.root(), 0)?;
    let rect = rectangle(path)?;
    let world =
        affine(group.abs_transform()) * affine(clip.transform()) * affine(path.abs_transform());
    let determinant = world.determinant();
    if !world.is_finite() || !determinant.is_finite() || determinant == 0.0 {
        return Err(CLIP_ERROR.into());
    }
    let inverse = world.inverse();
    if !inverse.is_finite() {
        return Err(CLIP_ERROR.into());
    }
    Ok(Some(RectangleClip {
        inverse,
        world,
        rect,
    }))
}

fn rectangle_path(group: &resvg::usvg::Group, depth: usize) -> Result<&resvg::usvg::Path, String> {
    if depth > 32
        || group.clip_path().is_some()
        || group.mask().is_some()
        || !group.filters().is_empty()
        || group.opacity().get() != 1.0
    {
        return Err(CLIP_ERROR.into());
    }
    match group.children() {
        [resvg::usvg::Node::Group(child)] => rectangle_path(child, depth + 1),
        [resvg::usvg::Node::Path(path)]
            if path.is_visible()
                && path.stroke().is_none()
                && path.fill().is_some_and(|fill| fill.opacity().get() == 1.0) =>
        {
            Ok(path)
        }
        _ => Err(CLIP_ERROR.into()),
    }
}

fn rectangle(path: &resvg::usvg::Path) -> Result<kurbo::Rect, String> {
    use resvg::tiny_skia::PathSegment;
    let mut points = Vec::new();
    let mut closed = false;
    for segment in path.data().segments() {
        match segment {
            PathSegment::MoveTo(p) if points.is_empty() => {
                points.push(Point::new(p.x as f64, p.y as f64))
            }
            PathSegment::LineTo(p) if !closed && !points.is_empty() && points.len() < 5 => {
                points.push(Point::new(p.x as f64, p.y as f64))
            }
            PathSegment::Close if !closed => closed = true,
            _ => return Err(CLIP_ERROR.into()),
        }
    }
    if points.len() == 5 && points.first() == points.last() {
        points.pop();
    }
    if !closed || points.len() != 4 {
        return Err(CLIP_ERROR.into());
    }
    let bounds = path.data().bounds();
    let rect = kurbo::Rect::new(
        bounds.left() as f64,
        bounds.top() as f64,
        bounds.right() as f64,
        bounds.bottom() as f64,
    );
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Err(CLIP_ERROR.into());
    }
    for (i, p) in points.iter().enumerate() {
        let next = points[(i + 1) % 4];
        if !((p.x == rect.x0 || p.x == rect.x1) && (p.y == rect.y0 || p.y == rect.y1))
            || *p == next
            || (p.x != next.x && p.y != next.y)
            || points[..i].contains(p)
        {
            return Err(CLIP_ERROR.into());
        }
    }
    Ok(rect)
}
