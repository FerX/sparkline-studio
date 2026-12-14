use super::model::*;
use super::path::{attribute, finite};
use kurbo::{Affine, Point, Rect, Shape};
use roxmltree::Node;

pub(super) fn transform(node: Node<'_, '_>) -> Result<Affine> {
    let mut forms = node.children().filter(|n| n.has_tag_name("XForm"));
    let Some(form) = forms.next() else {
        return Ok(Affine::IDENTITY);
    };
    if forms.next().is_some() {
        return Err(ReadError::invalid("Duplicate LBRN transform"));
    }
    let mut coefficients = [0.; 6];
    let mut values = super::parse::plain_text(form)?.split_whitespace();
    for out in &mut coefficients {
        *out = finite(
            values
                .next()
                .ok_or_else(|| ReadError::invalid("LBRN XForm requires six coefficients"))?,
        )?;
    }
    if values.next().is_some() {
        return Err(ReadError::invalid("LBRN XForm has extra coefficients"));
    }
    let affine = Affine::new(coefficients);
    validate_transform(affine)?;
    Ok(affine)
}
// Compare serialized coefficients at single precision, retaining the original f64 values.
pub(super) fn matches_serialized_transform(saved: Affine, composed: Affine) -> bool {
    saved
        .as_coeffs()
        .into_iter()
        .zip(composed.as_coeffs())
        .all(|(a, b)| (a - b).abs() <= 4. * f64::from(f32::EPSILON) * a.abs().max(b.abs()).max(1.))
}

pub(super) fn validate_transform(affine: Affine) -> Result<()> {
    if affine
        .as_coeffs()
        .iter()
        .any(|v| !v.is_finite() || v.abs() > 1e9)
        || !affine.determinant().is_finite()
        || affine.determinant().abs() < 1e-12
    {
        return Err(ReadError::invalid(
            "LBRN transform is collapsed or outside finite limits",
        ));
    }
    Ok(())
}
pub(super) fn analytic(node: Node<'_, '_>, kind: &str) -> Result<ArtworkGeometry> {
    match kind {
        "Rect" => {
            let width_mm = attribute(node, "W")?;
            let height_mm = attribute(node, "H")?;
            let radius_mm = node.attribute("Cr").map(finite).transpose()?.unwrap_or(0.);
            if width_mm <= 0.
                || height_mm <= 0.
                || radius_mm < 0.
                || radius_mm > width_mm.min(height_mm) / 2.
            {
                return Err(ReadError::invalid(
                    "Invalid LBRN rectangle dimensions/radius",
                ));
            }
            Ok(ArtworkGeometry::Rectangle {
                width_mm,
                height_mm,
                radius_mm,
            })
        }
        "Ellipse" => {
            let x = attribute(node, "Rx")?;
            let y = attribute(node, "Ry")?;
            if x <= 0. || y <= 0. {
                return Err(ReadError::invalid("Invalid LBRN ellipse radii"));
            }
            Ok(ArtworkGeometry::Ellipse { radii_mm: [x, y] })
        }
        _ => Err(ReadError::invalid("Unknown analytic geometry")),
    }
}

/// Bounds of the source geometry, without rasterization or curve flattening.
pub(super) fn bounds(geometry: &ArtworkGeometry, affine: Affine) -> Rect {
    match geometry {
        ArtworkGeometry::Path(path) => (affine * path).bounding_box(),
        ArtworkGeometry::Ellipse { radii_mm: [rx, ry] } => {
            let [a, b, c, d, e, f] = affine.as_coeffs();
            let dx = (a * rx).hypot(c * ry);
            let dy = (b * rx).hypot(d * ry);
            Rect::new(e - dx, f - dy, e + dx, f + dy)
        }
        ArtworkGeometry::Rectangle {
            width_mm,
            height_mm,
            radius_mm: r,
        } => {
            let [a, b, c, d, e, f] = affine.as_coeffs();
            let dx =
                a.abs() * (width_mm / 2. - r) + c.abs() * (height_mm / 2. - r) + r * a.hypot(c);
            let dy =
                b.abs() * (width_mm / 2. - r) + d.abs() * (height_mm / 2. - r) + r * b.hypot(d);
            Rect::new(e - dx, f - dy, e + dx, f + dy)
        }
        ArtworkGeometry::Bitmap {
            size_mm: [width_mm, height_mm],
            ..
        } => {
            let x = width_mm / 2.;
            let y = height_mm / 2.;
            let points = [
                Point::new(-x, -y),
                Point::new(x, -y),
                Point::new(x, y),
                Point::new(-x, y),
            ]
            .map(|p| affine * p);
            points
                .into_iter()
                .map(|p| Rect::new(p.x, p.y, p.x, p.y))
                .reduce(|a, b| a.union(b))
                .unwrap()
        }
    }
}

/// Keep exact analytic bounds in the reader, and reserve the native path before adoption.
pub(super) fn rounded_outline(
    geometry: &ArtworkGeometry,
    transform: Affine,
    budget: &mut Budget<'_>,
) -> Result<Option<kurbo::BezPath>> {
    let ArtworkGeometry::Rectangle {
        width_mm,
        height_mm,
        radius_mm,
    } = *geometry
    else {
        return Ok(None);
    };
    if radius_mm == 0. {
        return Ok(None);
    }
    // Bound the linear operator norm with the Frobenius norm. Large placements
    // must not amplify a local quarter-arc error beyond 0.001 document mm.
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let scale = a.hypot(b).hypot(c.hypot(d)).max(1.);
    let cancel = budget.cancel;
    let path = crate::geometry::rounded_rectangle_path(
        [-width_mm / 2., -height_mm / 2.],
        [width_mm, height_mm],
        radius_mm,
        [true; 4],
        0.001 / scale,
        || checkpoint(cancel).map_err(|e| e.message),
    );
    checkpoint(cancel)?;
    let path = path.map_err(ReadError::invalid)?;
    budget.operations(path.elements().len())?;
    budget.reserve(path.elements().len() * 4 * std::mem::size_of::<kurbo::PathEl>())?;
    Ok(Some(path))
}
