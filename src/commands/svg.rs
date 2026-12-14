//! Native f64 SVG preparation shared by AI and future in-memory callers.
use crate::document::{Document, LayerId, PageId};
use std::sync::atomic::{AtomicBool, Ordering};
pub struct Destination<'a> {
    pub name: &'a str,
    pub page: PageId,
    pub layer: LayerId,
    pub origin_mm: [f64; 2],
}
pub fn prepare(
    source: &Document,
    svg: &str,
    target: &Destination<'_>,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("SVG preparation cancelled".into());
    }
    if target.name.trim().is_empty() || target.name.len() > 128 {
        return Err("SVG artwork name requires1..=128 bytes".into());
    }
    let mut draft = source.clone();
    draft.set_active_page(target.page)?;
    let previous_layer = draft.active_layer_id();
    draft.set_active_layer(target.layer)?;
    let first = draft.objects.len();
    let proposal = crate::svg_io::propose_generated(
        svg.as_bytes(),
        &draft,
        target.origin_mm,
        tolerance_mm,
        cancel,
    )?;
    if cancel.load(Ordering::Acquire) {
        return Err("SVG preparation cancelled".into());
    }
    crate::svg_io::adopt(proposal, &mut draft)?;
    for (index, object) in draft.objects[first..].iter_mut().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("SVG preparation cancelled".into());
        }
        object.name = if object
            .imported_source
            .as_ref()
            .and_then(|s| s.element_id.as_ref())
            .is_none()
        {
            format!("{} {}", target.name, index + 1)
        } else {
            format!("{} / {}", target.name, object.name)
        };
    }
    let visible_ids: Vec<_> = draft.objects[first..]
        .iter()
        .filter(|o| o.visible)
        .map(|o| o.id)
        .collect();
    if !visible_ids.is_empty() {
        draft.assign_layer(&visible_ids, target.layer)?;
    }
    draft.set_active_layer(previous_layer)?;
    draft.set_active_page(source.active_page)?;
    draft.validate()?;
    let selection = if target.page == source.active_page {
        visible_ids
    } else {
        vec![]
    };
    Ok(super::Proposal {
        document: draft,
        selection,
    })
}

/// Explicit physical geometry dimensions for generated artwork, excluding stroke.
#[derive(Clone, Debug, serde::Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct FitBounds {
    pub width_mm: Option<f64>,
    pub height_mm: Option<f64>,
}
impl FitBounds {
    fn factors(&self, bounds: kurbo::Rect) -> Result<[f64; 2], String> {
        if self.width_mm.is_none() && self.height_mm.is_none() {
            return Err("Specify at least one generated artwork dimension".into());
        }
        let ratio = |value: Option<f64>, extent: f64| -> Result<Option<f64>, String> {
            value.map(|value| {
                if !value.is_finite() || value <= 0. || !extent.is_finite() || extent <= 0. {
                    return Err("Requested bounds require positive finite dimensions and nonzero source extent".into());
                }
                let factor = value / extent;
                if !factor.is_finite() || factor <= 0. { return Err("Invalid bounds scale".into()); }
                Ok(factor)
            }).transpose()
        };
        let x = ratio(self.width_mm, bounds.width())?;
        let y = ratio(self.height_mm, bounds.height())?;
        Ok([x.or(y).unwrap(), y.or(x).unwrap()])
    }
}
fn new_bounds(
    document: &Document,
    first: usize,
    cancel: &AtomicBool,
) -> Result<kurbo::Rect, String> {
    let mut bounds: Option<kurbo::Rect> = None;
    for object in &document.objects[first..] {
        if cancel.load(Ordering::Acquire) {
            return Err("SVG preparation cancelled".into());
        }
        if object.visible {
            let next = object.bounds();
            if ![next.x0, next.y0, next.x1, next.y1]
                .iter()
                .all(|v| v.is_finite())
            {
                return Err("Generated artwork has nonfinite bounds".into());
            }
            bounds = Some(bounds.map_or(next, |old| old.union(next)));
        }
    }
    bounds.ok_or_else(|| "Generated artwork has no visible geometry to fit".into())
}

/// Fit a private generated import; ordinary SVG import retains viewport semantics.
pub fn prepare_fitted(
    source: &Document,
    svg: &str,
    target: &Destination<'_>,
    tolerance_mm: f64,
    fit: &FitBounds,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let first = source.objects.len();
    let mut prepared = prepare(source, svg, target, tolerance_mm, cancel)?;
    let mut bounds = new_bounds(&prepared.document, first, cancel)?;
    let mut factors = fit.factors(bounds)?;
    let mut conversion_tolerance = tolerance_mm;
    if factors[0].max(factors[1]) > 1. {
        // Re-admit conics at final physical precision, not an enlarged source error.
        conversion_tolerance = tolerance_mm / (factors[0].max(factors[1]) * 1.01);
        prepared = prepare(source, svg, target, conversion_tolerance, cancel)?;
        bounds = new_bounds(&prepared.document, first, cancel)?;
        factors = fit.factors(bounds)?;
    }
    if conversion_tolerance * factors[0].max(factors[1]) > tolerance_mm * (1. + 1e-12) {
        return Err("Generated bounds cannot retain the requested curve tolerance".into());
    }
    let ids: Vec<_> = prepared.document.objects[first..]
        .iter()
        .map(|o| o.id)
        .collect();
    prepared.document = super::propose_cancellable(
        &prepared.document,
        &ids,
        super::ArtworkCommand::ScaleAbout {
            factors,
            pivot: [bounds.x0, bounds.y0],
        },
        cancel,
    )?
    .document;
    prepared.document = super::propose_cancellable(
        &prepared.document,
        &ids,
        super::ArtworkCommand::Translate {
            delta: [
                target.origin_mm[0] - bounds.x0,
                target.origin_mm[1] - bounds.y0,
            ],
        },
        cancel,
    )?
    .document;
    let actual = new_bounds(&prepared.document, first, cancel)?;
    let mut checks = vec![
        (actual.x0, target.origin_mm[0]),
        (actual.y0, target.origin_mm[1]),
    ];
    if let Some(width) = fit.width_mm {
        checks.push((actual.width(), width));
    }
    if let Some(height) = fit.height_mm {
        checks.push((actual.height(), height));
    }
    if checks.iter().any(|(actual, wanted)| {
        !actual.is_finite()
            || (actual - wanted).abs()
                > (64. * f64::EPSILON * actual.abs().max(wanted.abs())).max(1e-9)
    }) {
        return Err("Generated artwork does not meet requested physical bounds".into());
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_svg_fit_uses_cubic_extrema_preserves_sources_and_exact_history() {
        let mut before = Document::default();
        before.add(
            "Peer",
            crate::document::Geometry::Rectangle,
            [1., 2.],
            [3., 4.],
        );
        let svg = r#"<svg width="120mm" height="120mm" viewBox="0 0 120 120" overflow="visible"><path id="body" d="M10 10C10 110 110 110 110 10Z"/><circle id="hole" cx="50" cy="40" r="5"/><rect id="hidden" display="none" x="1000" y="1000" width="10" height="10"/></svg>"#;
        let target = Destination {
            name: "Precise",
            page: 0,
            layer: 0,
            origin_mm: [120., 40.],
        };
        let cancel = AtomicBool::new(false);
        let legacy = prepare(&before, svg, &target, 0.0001, &cancel).unwrap();
        let old_bounds = new_bounds(&legacy.document, 1, &cancel).unwrap();
        assert!((old_bounds.width() - 100.).abs() < 1e-10);
        assert!((old_bounds.height() - 75.).abs() < 1e-10); // Analytic cubic maximum, not control hull110.
        for (fit, size) in [
            (
                FitBounds {
                    width_mm: Some(80.),
                    height_mm: None,
                },
                [80., 60.],
            ),
            (
                FitBounds {
                    width_mm: None,
                    height_mm: Some(30.),
                },
                [40., 30.],
            ),
            (
                FitBounds {
                    width_mm: Some(80.),
                    height_mm: Some(20.),
                },
                [80., 20.],
            ),
            (
                FitBounds {
                    width_mm: Some(200.),
                    height_mm: None,
                },
                [200., 150.],
            ),
        ] {
            let result = prepare_fitted(&before, svg, &target, 0.0001, &fit, &cancel).unwrap();
            assert_eq!(result.document.objects[0], before.objects[0]);
            assert_eq!(result.document.layers, before.layers);
            assert_eq!(result.document.pages, before.pages);
            let bounds = new_bounds(&result.document, 1, &cancel).unwrap();
            for (actual, expected) in [bounds.x0, bounds.y0, bounds.width(), bounds.height()]
                .into_iter()
                .zip([120., 40., size[0], size[1]])
            {
                assert!((actual - expected).abs() < 1e-9);
            }
            for (new, old) in result.document.objects[1..]
                .iter()
                .zip(&legacy.document.objects[1..])
            {
                // Upscaled conics are re-admitted at tighter tolerance; exact cubic source stays unchanged.
                if new.name != "Precise / hole" || size[0] <= 100. {
                    assert_eq!(new.geometry, old.geometry);
                }
                assert_eq!(new.origin, old.origin);
                assert_eq!(new.size, old.size);
                assert_eq!(new.imported_source, old.imported_source);
                assert_eq!(new.id, old.id);
                assert_eq!(new.placement, result.document.objects[1].placement);
            }
            let sx = size[0] / 100.;
            let sy = size[1] / 75.;
            let center = [120. + 40. * sx, 40. + 30. * sy];
            use kurbo::ParamCurve;
            for segment in result.document.objects[2].path().segments() {
                for i in 0..=32 {
                    let p = segment.eval(f64::from(i) / 32.);
                    let radial =
                        ((p.x - center[0]) / (5. * sx)).hypot((p.y - center[1]) / (5. * sy));
                    assert!((radial - 1.).abs() * 5. * sx.max(sy) < 0.0001);
                }
            }
            let after = result.document;
            let mut live = after.clone();
            let mut history = crate::document::History::default();
            history.record(before.clone(), &live);
            history.undo(&mut live);
            assert_eq!(live, before);
            history.redo(&mut live);
            assert_eq!(live, after);
        }
    }

    #[test]
    fn generated_svg_fit_rejects_invalid_degenerate_cancelled_and_precision_overflow() {
        let before = Document::default();
        let svg = r#"<svg width="10mm" height="10mm" viewBox="0 0 10 10"><rect x="1" y="1" width="8" height="8"/></svg>"#;
        let target = Destination {
            name: "Precise",
            page: 0,
            layer: 0,
            origin_mm: [20., 30.],
        };
        let cancel = AtomicBool::new(false);
        for width in [
            None,
            Some(0.),
            Some(-1.),
            Some(f64::NAN),
            Some(f64::INFINITY),
        ] {
            assert!(prepare_fitted(
                &before,
                svg,
                &target,
                0.0001,
                &FitBounds {
                    width_mm: width,
                    height_mm: None
                },
                &cancel
            )
            .is_err());
        }
        let fit = FitBounds {
            width_mm: Some(80.),
            height_mm: None,
        };
        cancel.store(true, Ordering::Release);
        assert!(prepare_fitted(&before, svg, &target, 0.0001, &fit, &cancel).is_err());
        cancel.store(false, Ordering::Release);
        let line = r#"<svg width="10mm" height="10mm" viewBox="0 0 10 10"><path d="M1 1V9" stroke="black"/></svg>"#;
        assert!(prepare_fitted(&before, line, &target, 0.0001, &fit, &cancel).is_err());
        assert!(prepare_fitted(&before, svg, &target, 1e-8, &fit, &cancel).is_err());
        assert!(before.objects.is_empty());
    }

    #[test]
    fn canonical_svg_preparation_preserves_source_and_has_exact_history() {
        let mut original = Document::default();
        original.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [1., 2.],
            [3., 4.],
        );
        let svg = r#"<svg width="20mm" height="10mm" viewBox="0 0 20 10"><rect id="body" x="1.1234567890123" y="2" width="3" height="4"/><circle id="hidden" display="none" cx="10" cy="5" r="1"/></svg>"#;
        let target = Destination {
            name: "AI drawing",
            page: 0,
            layer: 0,
            origin_mm: [40., 50.],
        };
        let prepared = prepare(&original, svg, &target, 0.0001, &AtomicBool::new(false)).unwrap();
        assert_eq!(original.objects.len(), 1);
        assert_eq!(prepared.document.objects[0], original.objects[0]);
        assert_eq!(prepared.document.objects.len(), 3);
        assert!((prepared.document.objects[1].bounds().x0 - 41.1234567890123).abs() < 1e-12);
        assert!(prepared.document.objects[1].processing_assigned);
        assert!(!prepared.document.objects[2].processing_assigned);
        assert!(!prepared.document.objects[2].visible);
        assert!(prepared.document.objects[1].imported_source.is_some());
        let mut live = prepared.document;
        let after = live.clone();
        let mut history = crate::document::History::default();
        history.record(original.clone(), &live);
        history.undo(&mut live);
        assert_eq!(live, original);
        history.redo(&mut live);
        assert_eq!(live, after);
    }
}
