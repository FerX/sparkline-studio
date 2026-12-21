//! Generated SVG admission in f64. Unsupported presentation is an error, never a drop.
use super::{ImportedPath, ParsedImport, MAX_IMPORTED_PATHS, MAX_SVG_BYTES};
use crate::document::Op;
use kurbo::{Affine, BezPath, Ellipse, PathEl, Point, Rect, Shape};
use roxmltree::Node;
use sha2::{Digest, Sha256};
use std::{
    str::FromStr,
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone)]
struct Style {
    fill: Option<[u8; 3]>,
    fill_current: bool,
    stroke_current: bool,
    stroke: Option<[u8; 3]>,
    width: f64,
    color: [u8; 3],
    display: bool,
    visible: bool,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            fill: Some([0; 3]),
            fill_current: false,
            stroke_current: false,
            stroke: None,
            width: 1.,
            color: [0; 3],
            display: true,
            visible: true,
        }
    }
}
fn stop(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("SVG preparation cancelled".into())
    } else {
        Ok(())
    }
}
fn number(text: &str) -> Result<f64, String> {
    let n = text
        .parse::<f64>()
        .map_err(|_| format!("SVG requires a finite unitless number: {text}"))?;
    if !n.is_finite() || n.abs() > 1e8 {
        Err("SVG number outside supported range".into())
    } else {
        Ok(n)
    }
}
fn attr(node: Node<'_, '_>, key: &str, default: f64) -> Result<f64, String> {
    node.attribute(key).map(number).unwrap_or(Ok(default))
}
fn millimetres(text: &str) -> Result<f64, String> {
    use svgtypes::LengthUnit::*;
    let length = svgtypes::Length::from_str(text).map_err(|e| e.to_string())?;
    let factor = match length.unit {
        Mm => 1.,
        Cm => 10.,
        In => 25.4,
        Pt => 25.4 / 72.,
        Pc => 25.4 / 6.,
        Px => 25.4 / 96.,
        _ => return Err("Generated SVG root requires explicit physical width/height units".into()),
    };
    let value = length.number * factor;
    if !value.is_finite() || value <= 0. || value > 100_000. {
        return Err("Invalid physical SVG dimensions".into());
    }
    Ok(value)
}
fn paint(text: &str, current: [u8; 3]) -> Result<Option<[u8; 3]>, String> {
    if text == "none" {
        return Ok(None);
    }
    if text == "currentColor" {
        return Ok(Some(current));
    }
    let c = svgtypes::Color::from_str(text).map_err(|_| "SVG paint must be a solid color")?;
    if c.alpha != 255 {
        return Err("SVG transparency is not supported".into());
    }
    Ok(Some([c.red, c.green, c.blue]))
}
fn property(style: &mut Style, key: &str, value: &str) -> Result<(), String> {
    match key {
        "fill" => {
            style.fill_current = value == "currentColor";
            style.fill = paint(value, style.color)?;
        }
        "stroke" => {
            style.stroke_current = value == "currentColor";
            style.stroke = paint(value, style.color)?;
        }
        "color" => style.color = paint(value, style.color)?.ok_or("SVG color cannot be none")?,
        "stroke-width" => {
            style.width = number(value)?;
            if style.width < 0. {
                return Err("Negative SVG stroke width".into());
            }
        }
        "display" => match value {
            "none" => style.display = false,
            "inline" | "block" => {}
            _ => return Err("Unsupported SVG display".into()),
        },
        "visibility" => {
            style.visible = match value {
                "visible" => true,
                "hidden" | "collapse" => false,
                _ => return Err("Unsupported SVG visibility".into()),
            }
        }
        "opacity" | "fill-opacity" | "stroke-opacity" if matches!(value, "1" | "1.0" | "100%") => {}
        "fill-rule" if value == "nonzero" => {}
        "stroke-linecap" if value == "butt" => {}
        "stroke-linejoin" if value == "miter" => {}
        "stroke-miterlimit" if number(value)? == 4. => {}
        "stroke-dasharray" if value == "none" => {}
        _ => {
            return Err(format!(
                "Unsupported generated SVG presentation: {key}={value}"
            ))
        }
    }
    Ok(())
}
const STYLE: &[&str] = &[
    "fill",
    "stroke",
    "color",
    "stroke-width",
    "display",
    "visibility",
    "opacity",
    "fill-opacity",
    "stroke-opacity",
    "fill-rule",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-dasharray",
];
fn style(node: Node<'_, '_>, parent: &Style) -> Result<Style, String> {
    let mut style = parent.clone();
    // Color is resolved before currentColor, regardless of XML attribute order.
    if let Some(c) = node.attribute("color") {
        property(&mut style, "color", c)?;
    }
    for a in node.attributes() {
        if STYLE.contains(&a.name()) && a.name() != "color" {
            property(&mut style, a.name(), a.value())?;
        }
    }
    if let Some(raw) = node.attribute("style") {
        let entries = raw
            .split(';')
            .filter(|s| !s.trim().is_empty())
            .map(|entry| {
                entry
                    .split_once(':')
                    .map(|(k, v)| (k.trim(), v.trim()))
                    .ok_or("Malformed SVG style")
            })
            .collect::<Result<Vec<_>, _>>()?;
        for (key, value) in &entries {
            if *key == "color" {
                property(&mut style, key, value)?;
            }
        }
        for (key, value) in entries {
            if key != "color" {
                property(&mut style, key, value)?;
            }
        }
    }
    Ok(style)
}
fn admit(node: Node<'_, '_>) -> Result<(), String> {
    let tag = node.tag_name().name();
    let specific: &[&str] = match tag {
        "svg" => &[
            "width",
            "height",
            "viewBox",
            "preserveAspectRatio",
            "version",
            "overflow",
        ],
        "g" | "title" | "desc" => &[],
        "path" => &["d"],
        "rect" => &["x", "y", "width", "height", "rx", "ry"],
        "circle" => &["cx", "cy", "r"],
        "ellipse" => &["cx", "cy", "rx", "ry"],
        "line" => &["x1", "y1", "x2", "y2"],
        "polygon" | "polyline" => &["points"],
        _ => return Err(format!("Unsupported generated SVG element: {tag}")),
    };
    if node
        .tag_name()
        .namespace()
        .is_some_and(|n| n != "http://www.w3.org/2000/svg")
    {
        return Err("Foreign SVG namespace is unsupported".into());
    }
    if node.attribute("id").is_some_and(|id| id.len() > 128) {
        return Err("SVG identifier exceeds native resources".into());
    }
    for a in node.attributes() {
        if !matches!(a.name(), "id" | "transform" | "style")
            && !STYLE.contains(&a.name())
            && !specific.contains(&a.name())
        {
            return Err(format!(
                "Unsupported generated SVG attribute: {tag}.{}",
                a.name()
            ));
        }
    }
    Ok(())
}
pub(super) fn parse(
    bytes: &[u8],
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<ParsedImport, String> {
    parse_inner(bytes, tolerance, cancel, false)
}

/// Dedicated tiles ignore the physical viewport: the phase controls its size.
/// The existing strict walker never resolves links, CSS files or external images.
pub(crate) fn tile_ops(bytes: &[u8], cancel: &AtomicBool) -> Result<Vec<Op>, String> {
    let parsed = parse_inner(bytes, 1e-7, cancel, true)?;
    let mut ops = Vec::new();
    for p in parsed.paths {
        stop(cancel)?;
        if !p.visible {
            return Err("Hidden or unpainted SVG strokes are not supported".into());
        }
        if ops.len() + p.ops.len() > 4096 {
            return Err("SVG tile exceeds 4096 path operations".into());
        }
        ops.extend(p.ops);
    }
    Ok(ops)
}

fn parse_inner(
    bytes: &[u8],
    tolerance: f64,
    cancel: &AtomicBool,
    tile: bool,
) -> Result<ParsedImport, String> {
    stop(cancel)?;
    if bytes.len() > MAX_SVG_BYTES {
        return Err("SVG exceeds native source resources".into());
    }
    if !tolerance.is_finite() || !(1e-8..=0.1).contains(&tolerance) {
        return Err("SVG curve tolerance must be 0.00000001..=0.1 mm".into());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "SVG source must be UTF-8")?;
    if tile && text.contains("<!DOCTYPE") {
        return Err("SVG tile document types are not supported".into());
    }
    let xml = roxmltree::Document::parse(text).map_err(|e| e.to_string())?;
    let root = xml.root_element();
    if root.tag_name().name() != "svg" {
        return Err("SVG root element required".into());
    }
    admit(root)?;
    let mut ids = std::collections::HashSet::new();
    for node in xml.descendants().filter(|n| n.is_element()) {
        stop(cancel)?;
        admit(node)?;
        if let Some(parent) = node.parent_element() {
            if !matches!(parent.tag_name().name(), "svg" | "g")
                && !matches!(node.tag_name().name(), "title" | "desc")
            {
                return Err("Unsupported nested SVG geometry".into());
            }
        }
        if let Some(id) = node.attribute("id") {
            if !ids.insert(id) {
                return Err("Duplicate SVG identifier".into());
            }
        }
    }
    if tile
        && xml.descendants().any(|n| {
            n.is_pi()
                || n.attributes().any(|a| a.namespace().is_some())
                || n.is_text()
                    && n.text().is_some_and(|s| !s.trim().is_empty())
                    && !n
                        .parent_element()
                        .is_some_and(|p| matches!(p.tag_name().name(), "title" | "desc"))
        })
    {
        return Err("SVG tile contains unsupported content".into());
    }
    let size = if tile {
        [1., 1.]
    } else {
        [
            millimetres(
                root.attribute("width")
                    .ok_or("SVG physical width required")?,
            )?,
            millimetres(
                root.attribute("height")
                    .ok_or("SVG physical height required")?,
            )?,
        ]
    };
    let view =
        svgtypes::ViewBox::from_str(root.attribute("viewBox").ok_or("SVG viewBox required")?)
            .map_err(|e| e.to_string())?;
    if [view.x, view.y, view.w, view.h]
        .iter()
        .any(|n| !n.is_finite())
        || view.w <= 0.
        || view.h <= 0.
    {
        return Err("Invalid SVG viewBox".into());
    }
    if tile && root.attribute("preserveAspectRatio") == Some("none") && view.w != view.h {
        return Err("Non-uniform SVG tile scaling is unsupported".into());
    }
    let sx = size[0] / view.w;
    let sy = size[1] / view.h;
    let viewport = match root
        .attribute("preserveAspectRatio")
        .unwrap_or("xMidYMid meet")
    {
        "none" => Affine::new([sx, 0., 0., sy, -view.x * sx, -view.y * sy]),
        "xMidYMid" | "xMidYMid meet" => {
            let s = sx.min(sy);
            Affine::new([
                s,
                0.,
                0.,
                s,
                (size[0] - view.w * s) / 2. - view.x * s,
                (size[1] - view.h * s) / 2. - view.y * s,
            ])
        }
        _ => return Err("Unsupported SVG preserveAspectRatio; use none or xMidYMid meet".into()),
    };
    let mut state = ParseState {
        tolerance,
        cancel,
        nodes: 0,
        paths: vec![],
        groups: super::groups::GroupTree::default(),
    };
    walk(root, viewport, &Style::default(), 0, &mut state)?;
    let paths = state.paths;
    if tile || root.attribute("overflow") != Some("visible") {
        for path in &paths {
            let b = crate::document::Geometry::Path {
                ops: path.ops.clone(),
            }
            .path([0., 0.], [1., 1.])
            .bounding_box();
            let margin = if tile {
                (1. - view.w / view.w.max(view.h)) / 2.
            } else if path.stroke.is_some() {
                path.stroke_width_mm / 2.
            } else {
                0.
            };
            let margin_y = if tile {
                (1. - view.h / view.w.max(view.h)) / 2.
            } else {
                margin
            };
            if b.x0 - margin < -1e-9
                || b.y0 - margin_y < -1e-9
                || b.x1 + margin > size[0] + 1e-9
                || b.y1 + margin_y > size[1] + 1e-9
            {
                return Err("SVG content exceeds its viewport; enlarge the viewport or explicitly use overflow=visible".into());
            }
        }
    }
    if paths.is_empty() {
        return Err("SVG contains no vector geometry".into());
    }
    Ok(ParsedImport {
        source_sha256: format!("{:x}", Sha256::digest(bytes)),
        document_size_mm: size,
        raster_image_count: 0,
        changes: Default::default(),
        paths,
        groups: state.groups.records,
        file_group: false,
    })
}
struct ParseState<'a> {
    tolerance: f64,
    cancel: &'a AtomicBool,
    nodes: usize,
    paths: Vec<ImportedPath>,
    groups: super::groups::GroupTree,
}
fn walk(
    node: Node<'_, '_>,
    parent: Affine,
    inherited: &Style,
    depth: usize,
    state: &mut ParseState<'_>,
) -> Result<(), String> {
    let tolerance = state.tolerance;
    let cancel = state.cancel;
    stop(cancel)?;
    state.nodes += 1;
    if depth > 64 || state.nodes > 4096 {
        return Err("SVG tree exceeds native resources".into());
    }
    admit(node)?;
    let tag = node.tag_name().name();
    if matches!(tag, "title" | "desc") {
        if node.children().any(|n| n.is_element()) {
            return Err("SVG descriptive markup is unsupported".into());
        }
        return Ok(());
    }
    if tag == "svg" && depth != 0 {
        return Err("Nested SVG viewports are unsupported".into());
    }
    let transform = if let Some(value) = node.attribute("transform") {
        let t = svgtypes::Transform::from_str(value).map_err(|e| e.to_string())?;
        parent * Affine::new([t.a, t.b, t.c, t.d, t.e, t.f])
    } else {
        parent
    };
    let style = style(node, inherited)?;
    if matches!(tag, "svg" | "g") {
        for child in node.children() {
            if child.is_element() {
                walk(child, transform, &style, depth + 1, state)?;
            } else if child.is_text() && !child.text().unwrap_or("").trim().is_empty() {
                return Err("Visible SVG text is unsupported; use native text commands".into());
            }
        }
        return Ok(());
    }
    if state.paths.len() >= MAX_IMPORTED_PATHS {
        return Err("SVG exceeds vector path resources".into());
    }
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let norm = (a * a + b * b + c * c + d * d).sqrt();
    if !norm.is_finite() || norm <= 0. {
        return Err("SVG transform is degenerate".into());
    }
    let local = shape(node, tolerance / norm, cancel)?;
    let world = transform * local;
    if !world.is_finite() || world.elements().is_empty() {
        return Err("SVG geometry is empty or non-finite".into());
    }
    let bounds = world.bounding_box();
    if [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
        .iter()
        .any(|n| n.abs() > 100_000.)
    {
        return Err("SVG geometry exceeds physical coordinate resources".into());
    }
    let fill = if tag == "line" {
        None
    } else if style.fill_current {
        Some(style.color)
    } else {
        style.fill
    };
    let stroke = if style.stroke_current {
        Some(style.color)
    } else {
        style.stroke
    };
    let stroke_width_mm = if stroke.is_some() {
        let sx = a.hypot(b);
        let sy = c.hypot(d);
        let scale = sx.max(sy).max(1.);
        if (sx - sy).abs() > scale * 1e-10 || (a * c + b * d).abs() > scale * scale * 1e-10 {
            return Err("Stroked SVG non-uniform/skew transforms require outlined strokes".into());
        }
        style.width * (sx + sy) / 2.
    } else {
        0.
    };
    if state.paths.iter().map(|p| p.ops.len()).sum::<usize>() + world.elements().len() > 100_000 {
        return Err("SVG exceeds total geometry resources".into());
    }
    let ops = world
        .elements()
        .iter()
        .map(|e| match *e {
            PathEl::MoveTo(p) => Op::M([p.x, p.y]),
            PathEl::LineTo(p) => Op::L([p.x, p.y]),
            PathEl::QuadTo(a, p) => Op::Q([a.x, a.y], [p.x, p.y]),
            PathEl::CurveTo(a, b, p) => Op::C([a.x, a.y], [b.x, b.y], [p.x, p.y]),
            PathEl::ClosePath => Op::Z,
        })
        .collect();
    let source_centers = match tag {
        "path" => crate::svg_centers::path_centers(node.attribute("d").unwrap_or(""))?,
        "circle" | "ellipse" => vec![Point::new(attr(node, "cx", 0.)?, attr(node, "cy", 0.)?)],
        "rect" => vec![Point::new(
            attr(node, "x", 0.)? + attr(node, "width", 0.)? / 2.,
            attr(node, "y", 0.)? + attr(node, "height", 0.)? / 2.,
        )],
        _ => vec![],
    };
    let centers = source_centers
        .into_iter()
        .map(|p| {
            let p = transform * p;
            [p.x, p.y]
        })
        .collect();
    let (group, mut group_ids) = state.groups.register_ancestors(node)?;
    if let Some(root_id) = node.document().root_element().attribute("id") {
        group_ids.insert(0, root_id.to_owned());
    }
    state.paths.push(ImportedPath {
        name: node.attribute("id").unwrap_or("").to_owned(),
        ops,
        fill,
        source_fill_rule: None,
        stroke,
        stroke_width_mm,
        visible: style.display
            && style.visible
            && (fill.is_some() || (stroke.is_some() && stroke_width_mm > 0.)),
        group_ids,
        group,
        centers,
        extra: Default::default(),
    });
    Ok(())
}
fn shape(node: Node<'_, '_>, tolerance: f64, cancel: &AtomicBool) -> Result<BezPath, String> {
    let parse = |data: &str| {
        if !matches!(
            svgtypes::PathParser::from(data).next(),
            Some(Ok(svgtypes::PathSegment::MoveTo { .. }))
        ) {
            return Err("SVG paths must start with moveto".into());
        }
        super::path::parse(data, tolerance, Some(cancel))
    };
    match node.tag_name().name() {
        "path" => parse(node.attribute("d").ok_or("SVG path d required")?),
        "rect" => {
            let x = attr(node, "x", 0.)?;
            let y = attr(node, "y", 0.)?;
            let w = attr(node, "width", 0.)?;
            let h = attr(node, "height", 0.)?;
            if w <= 0. || h <= 0. {
                return Err("SVG rectangle requires positive dimensions".into());
            }
            let raw_rx = attr(node, "rx", attr(node, "ry", 0.)?)?;
            let raw_ry = attr(node, "ry", raw_rx)?;
            let rx = raw_rx.min(w / 2.);
            let ry = raw_ry.min(h / 2.);
            if rx < 0. || ry < 0. {
                return Err("Invalid SVG corner radius".into());
            }
            if rx == 0. || ry == 0. {
                return Ok(Rect::new(x, y, x + w, y + h).to_path(tolerance));
            }
            parse(&format!("M{} {} H{} A{rx} {ry} 0 0 1 {} {} V{} A{rx} {ry} 0 0 1 {} {} H{} A{rx} {ry} 0 0 1 {} {} V{} A{rx} {ry} 0 0 1 {} {} Z",x+rx,y,x+w-rx,x+w,y+ry,y+h-ry,x+w-rx,y+h,x+rx,x,y+h-ry,y+ry,x+rx,y))
        }
        "circle" | "ellipse" => {
            let cx = attr(node, "cx", 0.)?;
            let cy = attr(node, "cy", 0.)?;
            let (rx, ry) = if node.tag_name().name() == "circle" {
                let r = attr(node, "r", 0.)?;
                (r, r)
            } else {
                (attr(node, "rx", 0.)?, attr(node, "ry", 0.)?)
            };
            if rx <= 0. || ry <= 0. {
                return Err("SVG ellipse requires positive radii".into());
            }
            let mut path = BezPath::new();
            for element in Ellipse::new(Point::new(cx, cy), (rx, ry), 0.).path_elements(tolerance) {
                stop(cancel)?;
                if path.elements().len() >= 100_000 {
                    return Err("SVG ellipse exceeds segment resources".into());
                }
                path.extend(std::iter::once(element));
            }
            Ok(path)
        }
        "line" => parse(&format!(
            "M{} {} L{} {}",
            attr(node, "x1", 0.)?,
            attr(node, "y1", 0.)?,
            attr(node, "x2", 0.)?,
            attr(node, "y2", 0.)?
        )),
        "polyline" | "polygon" => {
            let numbers = svgtypes::NumberListParser::from(
                node.attribute("points").ok_or("SVG points required")?,
            )
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
            if numbers.len() % 2 != 0 {
                return Err("SVG points require coordinate pairs".into());
            }
            let points = numbers
                .chunks_exact(2)
                .map(|p| (p[0], p[1]))
                .collect::<Vec<_>>();
            if points.len() < 2 || points.len() > 100_000 {
                return Err("SVG points count outside supported resources".into());
            }
            let mut path = BezPath::new();
            for (i, (x, y)) in points.into_iter().enumerate() {
                stop(cancel)?;
                if !x.is_finite() || !y.is_finite() {
                    return Err("SVG points are non-finite".into());
                }
                if i == 0 {
                    path.move_to((x, y));
                } else {
                    path.line_to((x, y));
                }
            }
            if node.tag_name().name() == "polygon" {
                path.close_path();
            }
            Ok(path)
        }
        _ => Err("Unsupported SVG geometry".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prepare(source: &str) -> ParsedImport {
        parse(source.as_bytes(), 0.0001, &AtomicBool::new(false)).unwrap()
    }
    #[test]
    fn generated_svg_retains_decimal_f64_viewbox_transform_and_style() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="100mm" height="50mm" viewBox="0 0 100 50"><g transform="translate(10 5)" fill="none" stroke="#123456" stroke-width="0.2"><path id="curve" d="M0.1234567890123 1.9876543210987 C 3 2 4 5 6 7"/></g></svg>"##;
        let parsed = prepare(source);
        assert_eq!(parsed.document_size_mm, [100., 50.]);
        assert_eq!(parsed.paths[0].stroke, Some([0x12, 0x34, 0x56]));
        let Op::M(p) = parsed.paths[0].ops[0] else {
            panic!("Expected moveto")
        };
        assert!((p[0] - 10.1234567890123).abs() < 1e-12);
        assert!((p[1] - 6.9876543210987).abs() < 1e-12);
        assert!(parsed.paths[0].ops.iter().any(|o| matches!(o, Op::C(..))));
    }
    #[test]
    fn anisotropic_mapping_preserves_physical_size_and_current_color_inheritance() {
        let p = prepare(
            r#"<svg width="20mm" height="10mm" viewBox="0 0 10 10" preserveAspectRatio="none" fill="currentColor"><g color="red"><rect x="1" y="2" width="3" height="4"/></g></svg>"#,
        );
        let geometry = crate::document::Geometry::Path {
            ops: p.paths[0].ops.clone(),
        };
        let b = geometry.path([0., 0.], [1., 1.]).bounding_box();
        assert_eq!([b.x0, b.y0, b.x1, b.y1], [2., 2., 8., 6.]);
        assert_eq!(p.paths[0].fill, Some([255, 0, 0]));
    }
    #[test]
    fn unsupported_or_malformed_svg_never_silently_drops_content() {
        for body in [
            r#"<path d="M1 1 L2 2"><script/></path>"#,
            r#"<text>hello</text>"#,
            r#"<image href="file:///private"/>"#,
            r#"<polygon points="1,2 3,4 bad"/>"#,
            r#"<path d="L1 2"/>"#,
            r#"<g><rect width="1" height="1" filter="url(#x)"/></g>"#,
        ] {
            let source =
                format!(r#"<svg width="10mm" height="10mm" viewBox="0 0 10 10">{body}</svg>"#);
            assert!(
                parse(source.as_bytes(), 0.0001, &AtomicBool::new(false)).is_err(),
                "{body}"
            );
        }
        let source = r#"<svg width="10mm" height="10mm" viewBox="0 0 10 10"><circle cx="5" cy="5" r="2"/></svg>"#;
        assert!(parse(source.as_bytes(), 0.0001, &AtomicBool::new(true)).is_err());
    }
    #[test]
    fn rounded_rect_and_arcs_remain_finite_at_named_tolerance() {
        let p = prepare(
            r#"<svg width="100mm" height="100mm" viewBox="0 0 100 100"><rect x="10" y="10" width="20" height="60" rx="30"/><path d="M40 40 a10 20 30 0 1 20 10 S80 70 90 80 Q70 90 60 80 T40 60 Z"/></svg>"#,
        );
        assert_eq!(p.paths.len(), 2);
        assert!(p
            .paths
            .iter()
            .all(|p| p.ops.iter().any(|op| matches!(op, Op::C(..)))));
    }
}
