//! Display-only source rendering; placement geometry remains independent.
use super::*;

pub const THUMBNAIL_SIZE: usize = 80;

impl SymbolEntry {
    pub fn thumbnail_rgba(&self, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol thumbnail cancelled".into());
        }
        let source = self.resolved_source(cancel)?;
        let (body, view_box, transform) = match &source {
            SymbolSource::Indexed { .. } => return Err("Unresolved indexed symbol source".into()),
            SymbolSource::Builtin(key) => {
                let paths = builtin_paths(key)?;
                let bounds = combined_bounds(&paths).ok_or("Empty symbol")?;
                let body = paths
                    .iter()
                    .map(|p| {
                        format!(
                            "<path d=\"{}\" fill=\"none\" stroke=\"black\" stroke-width=\"0.8\"/>",
                            p.to_svg()
                        )
                    })
                    .collect::<String>();
                (
                    body,
                    [bounds.x0, bounds.y0, bounds.width(), bounds.height()],
                    IconTransform::default(),
                )
            }
            SymbolSource::Iconify {
                body,
                view_box,
                transform,
            } => (body.clone(), *view_box, *transform),
        };
        validate_body_for_display(&body, true)?;
        let [left, top, width, height] = view_box;
        let center = Point::new(left + width / 2.0, top + height / 2.0);
        let mut affine = Affine::translate((-center.x, -center.y));
        if transform.horizontal_flip {
            affine = affine.then_scale_non_uniform(-1.0, 1.0);
        }
        if transform.vertical_flip {
            affine = affine.then_scale_non_uniform(1.0, -1.0);
        }
        affine = affine.then_rotate(f64::from(transform.rotate) * std::f64::consts::FRAC_PI_2);
        let bounds =
            affine.transform_rect_bbox(kurbo::Rect::new(left, top, left + width, top + height));
        let scale = 68.0 / bounds.width().max(bounds.height()).max(1e-9);
        let fitted = Affine::translate((40.0, 40.0)) * Affine::scale(scale) * affine;
        let [a, b, c, d, e, f] = fitted.as_coeffs();
        let body = format!(
            r#"<svg x="{left}" y="{top}" width="{width}" height="{height}" viewBox="{left} {top} {width} {height}">{body}</svg>"#
        );
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="80"><rect width="80" height="80" fill="white"/><g transform="matrix({a} {b} {c} {d} {e} {f})">{body}</g></svg>"#
        );
        let pixels = crate::svg_io::render(&svg, THUMBNAIL_SIZE as u32, THUMBNAIL_SIZE as u32)?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Symbol thumbnail cancelled".into());
        }
        Ok(pixels)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn entry(body: &str, transform: IconTransform) -> SymbolEntry {
        let mut entry = SymbolCatalog::builtins()
            .get("sparkline:arrow")
            .unwrap()
            .clone();
        entry.source = SymbolSource::Iconify {
            body: body.into(),
            view_box: [0.0, 0.0, 20.0, 10.0],
            transform,
        };
        entry
    }
    fn pixel(image: &[u8], x: usize, y: usize) -> &[u8] {
        &image[(y * 80 + x) * 4..(y * 80 + x + 1) * 4]
    }
    #[test]
    fn local_gradient_is_visible_but_does_not_admit_contour_conversion() {
        let body = "<defs><linearGradient id='paint'><stop stop-color='red'/><stop offset='1' stop-color='blue'/></linearGradient></defs><rect width='20' height='10' fill='url(#paint)'/>";
        let image = entry(body, IconTransform::default())
            .thumbnail_rgba(&AtomicBool::new(false))
            .unwrap();
        let left = pixel(&image, 12, 40);
        let right = pixel(&image, 68, 40);
        assert!(left[0] > left[2] && right[2] > right[0]);
        assert!(iconify_paths(
            body,
            [0., 0., 20., 10.],
            IconTransform::default(),
            &AtomicBool::new(false)
        )
        .is_err());
    }

    #[test]
    fn gradient_inheritance_requires_unique_resolved_acyclic_targets() {
        for definitions in [
            "<linearGradient id='paint' href='#missing'/>",
            "<linearGradient id='paint' href='#paint'/>",
            "<linearGradient id='paint' href='#other'/><radialGradient id='other' href='#paint'/>",
            "<linearGradient id='paint'/><linearGradient id='paint'/>",
        ] {
            let body = format!(
                "<defs>{definitions}</defs><rect width='20' height='10' fill='url(#paint)'/>"
            );
            assert!(entry(&body, IconTransform::default())
                .thumbnail_rgba(&AtomicBool::new(false))
                .is_err());
        }
        let body = "<defs><linearGradient id='base'><stop stop-color='red'/><stop offset='1' stop-color='blue'/></linearGradient><linearGradient id='paint' href='#base'/></defs><rect width='20' height='10' fill='url(#paint)'/>";
        let image = entry(body, IconTransform::default())
            .thumbnail_rgba(&AtomicBool::new(false))
            .unwrap();
        assert!(pixel(&image, 12, 40)[0] > pixel(&image, 12, 40)[2]);
        assert!(pixel(&image, 68, 40)[2] > pixel(&image, 68, 40)[0]);
    }

    #[test]
    fn display_rejects_external_unresolved_and_nonpaint_references() {
        for body in [
            "<rect width='20' height='10' fill='url(https://example.invalid/a.svg#p)'/>",
            "<rect width='20' height='10' fill='url(#missing)'/>",
            "<defs><path id='paint' d='M0 0L10 10'/></defs><rect width='20' height='10' fill='url(#paint)'/>",
            "<defs><filter id='fx'/></defs><rect width='20' height='10' filter='url(#fx)'/>",
        ] {
            assert!(entry(body, IconTransform::default()).thumbnail_rgba(&AtomicBool::new(false)).is_err(), "{body}");
        }
    }

    #[test]
    fn physical_color_and_alias_flip_are_preserved() {
        let body = "<rect width='4' height='10' fill='red'/>";
        let normal = entry(body, IconTransform::default())
            .thumbnail_rgba(&AtomicBool::new(false))
            .unwrap();
        let flipped = entry(
            body,
            IconTransform {
                horizontal_flip: true,
                ..Default::default()
            },
        )
        .thumbnail_rgba(&AtomicBool::new(false))
        .unwrap();
        assert_eq!(pixel(&normal, 10, 40), &[255, 0, 0, 255]);
        assert_eq!(pixel(&normal, 70, 40), &[255, 255, 255, 255]);
        assert_eq!(pixel(&flipped, 70, 40), &[255, 0, 0, 255]);
        assert_eq!(pixel(&flipped, 10, 40), &[255, 255, 255, 255]);
        let rotated = entry(
            body,
            IconTransform {
                rotate: 1,
                ..Default::default()
            },
        )
        .thumbnail_rgba(&AtomicBool::new(false))
        .unwrap();
        assert_eq!(pixel(&rotated, 40, 10), &[255, 0, 0, 255]);
        assert_eq!(pixel(&rotated, 40, 70), &[255, 255, 255, 255]);
    }
    #[test]
    fn holes_nested_local_svg_and_cancellation_remain_explicit() {
        let body = "<svg viewBox='0 0 20 10'><path fill='red' fill-rule='evenodd' d='M0 0H20V10H0Z M5 2H15V8H5Z'/></svg>";
        let entry = entry(body, IconTransform::default());
        let image = entry.thumbnail_rgba(&AtomicBool::new(false)).unwrap();
        assert_eq!(pixel(&image, 40, 40), &[255, 255, 255, 255]);
        assert_eq!(pixel(&image, 10, 40), &[255, 0, 0, 255]);
        assert!(entry.thumbnail_rgba(&AtomicBool::new(true)).is_err());
    }
}
