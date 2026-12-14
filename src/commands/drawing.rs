//! Native gestures and automation share source-preserving drawing adoption.
use crate::document::{ArtworkLocation, ContentSource, Document, Geometry, LayerId, Object};
use crate::drawing::{DrawingKind, DrawingProposal, DrawingSource};
use crate::geometry::PrimitiveFrame;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn curve_control_at_page_point(
    object: &Object,
    point: [f64; 2],
) -> Result<[f64; 2], String> {
    let page = kurbo::Point::new(point[0], point[1]);
    let local = object.placement.inverse()?.map_point(page);
    let normalized = [
        (local.x - object.origin[0]) / object.size[0],
        (local.y - object.origin[1]) / object.size[1],
    ];
    if normalized
        .iter()
        .any(|value| !value.is_finite() || value.abs() > 1000.)
    {
        return Err("Invalid curve handles".into());
    }
    Ok(normalized)
}

pub(crate) fn set_curve_control(
    object: &mut Object,
    index: usize,
    point: [f64; 2],
) -> Result<(), String> {
    let Geometry::Curve { points } = &mut object.geometry else {
        return Err("Artwork has no cubic curve controls".into());
    };
    let control = points.get_mut(index).ok_or("Invalid curve control index")?;
    *control = point;
    Ok(())
}

/// Insert into a detached draft. The caller validates and adopts the full transaction.
pub(crate) fn insert_primitive(
    draft: &mut Document,
    name: &str,
    location: ArtworkLocation,
    layer_id: LayerId,
    frame: PrimitiveFrame,
) -> Result<u64, String> {
    if frame
        .origin
        .into_iter()
        .chain(frame.size)
        .any(|v| !v.is_finite())
    {
        return Err("Coordinate contains a non-finite value".into());
    }
    if frame.size.into_iter().any(|v| v <= 0.) {
        return Err("Shape dimensions must be positive".into());
    }
    frame.placement.validate()?;
    let job = draft
        .location_job(location)
        .ok_or("Artwork owner does not exist")?;
    if draft
        .layer(layer_id)
        .is_none_or(|layer| layer.job_id != job)
    {
        return Err("Layer does not belong to the artwork Job".into());
    }
    if draft.next_id == u64::MAX {
        return Err("Artwork identities are exhausted".into());
    }
    let id = draft.add(name, frame.kind.geometry(), frame.origin, frame.size);
    let object = draft.objects.last_mut().expect("add appends an object");
    object.location = location;
    object.layer_id = layer_id;
    object.placement = frame.placement;
    Ok(id)
}

pub enum DrawingTarget {
    Create {
        name: String,
        location: ArtworkLocation,
        layer_id: u64,
    },
    Update {
        object_id: u64,
    },
}

#[derive(Clone, Copy)]
pub enum SourceFrame {
    /// Native gesture geometry already has the object's affine pose applied.
    Owner,
    /// Editable metadata coordinates before the object's affine pose.
    BeforePlacement,
}

pub fn propose_generated(
    source: &Document,
    kind: DrawingKind,
    proposal: &DrawingProposal,
    target: &DrawingTarget,
    frame: SourceFrame,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err("Drawing adoption cancelled")
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let minimum_version = match kind {
        DrawingKind::DualStar { .. } => 31,
        DrawingKind::Star { .. } => 30,
        _ => 1,
    };
    let mut draft = if source.version < minimum_version {
        source.upgraded_copy()?
    } else {
        source.clone()
    };
    let id = match target {
        DrawingTarget::Create {
            name,
            location,
            layer_id,
        } => {
            if name.trim().is_empty() || name.len() > 256 || name.chars().any(char::is_control) {
                return Err("Drawing name is invalid".into());
            }
            let job = source
                .location_job(*location)
                .ok_or("Drawing owner does not exist")?;
            let layer = source
                .layers
                .iter()
                .find(|l| l.id == *layer_id && l.job_id == job)
                .ok_or("Drawing layer must belong to its owner's Job")?;
            let id = draft.add(name, Geometry::Path { ops: vec![] }, [0., 0.], [1., 1.]);
            let object = draft
                .objects
                .iter_mut()
                .find(|o| o.id == id)
                .ok_or("Drawing identity was not created")?;
            object.location = *location;
            object.layer_id = *layer_id;
            object.color = layer.color;
            id
        }
        DrawingTarget::Update { object_id } => {
            let object = source
                .objects
                .iter()
                .find(|o| o.id == *object_id)
                .ok_or("Drawing artwork no longer exists")?;
            if !matches!(object.content_source, Some(ContentSource::Drawing(_))) {
                return Err("Drawing update requires editable Drawing artwork".into());
            }
            *object_id
        }
    };
    let object = draft
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or("Drawing identity is missing")?;
    let mut points = proposal.source_points.clone();
    let mut handles = proposal.source_handles.clone();
    let path =
        if matches!(target, DrawingTarget::Update { .. }) && matches!(frame, SourceFrame::Owner) {
            let inverse = object.placement.inverse()?;
            for point in &mut points {
                checkpoint()?;
                let p = inverse.map_point(kurbo::Point::new(point[0], point[1]));
                *point = [p.x, p.y];
            }
            for pair in &mut handles {
                checkpoint()?;
                for point in pair {
                    let p = inverse.map_point(kurbo::Point::new(point[0], point[1]));
                    *point = [p.x, p.y];
                }
            }
            inverse.map_path(proposal.path.clone())
        } else {
            proposal.path.clone()
        };
    if matches!(target, DrawingTarget::Create { .. }) {
        super::replace_path(object, path)?;
    } else {
        super::replace_local_path(object, path)?;
    }
    let kind = if matches!(kind, DrawingKind::BSpline { .. }) && proposal.closed {
        DrawingKind::BSpline { periodic: true }
    } else {
        kind
    };
    let editable = DrawingSource {
        kind,
        points,
        handles,
        closed: proposal.closed,
    };
    editable.validate().map_err(|e| e.to_string())?;
    object.content_source = Some(ContentSource::Drawing(Box::new(editable)));
    draft.validate()?;
    checkpoint()?;
    Ok(super::Proposal {
        document: draft,
        selection: vec![id],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::{evaluate_source, ArcDirection, DrawingSession};
    use crate::geometry::PrimitiveKind;
    use crate::placement::AffinePlacement;
    use kurbo::{ParamCurve, PathEl, Point};

    #[test]
    fn primitive_insertion_preflights_owner_layer_and_coordinates() {
        let mut doc = Document::default();
        let previous_layer = doc.active_layer_id();
        let job = doc.add_job("Second").unwrap();
        let page = doc.pages.iter().find(|page| page.job_id == job).unwrap().id;
        let layer = doc
            .jobs
            .iter()
            .find(|record| record.id == job)
            .unwrap()
            .active_layer;
        let before = doc.clone();
        let frame =
            PrimitiveFrame::axis_aligned(PrimitiveKind::Ellipse, [-3.75, 24.25], [0.1, 12.25]);
        assert!(insert_primitive(&mut doc, "Shape", page.into(), previous_layer, frame).is_err());
        let invalid = PrimitiveFrame {
            size: [0., 1.],
            ..frame
        };
        assert!(insert_primitive(&mut doc, "Shape", page.into(), layer, invalid).is_err());
        assert_eq!(doc, before);
        let id = insert_primitive(&mut doc, "Shape", page.into(), layer, frame).unwrap();
        let inserted = doc.objects.last().unwrap();
        assert_eq!(inserted.id, id);
        assert_eq!(inserted.location, page.into());
        assert_eq!(inserted.layer_id, layer);
        assert_eq!(inserted.path(), frame.path());
        doc.validate().unwrap();
    }

    fn sources() -> Vec<DrawingSource> {
        let source = |kind, points, closed| DrawingSource {
            kind,
            points,
            handles: vec![],
            closed,
        };
        vec![
            source(DrawingKind::Line, vec![[1., 2.], [20., 30.]], false),
            source(
                DrawingKind::Polyline,
                vec![[1., 2.], [10., 20.], [20., 5.]],
                true,
            ),
            source(
                DrawingKind::RegularPolygon { sides: 5 },
                vec![[20., 20.], [30., 20.]],
                true,
            ),
            source(
                DrawingKind::ArcThreePoint,
                vec![[10., 0.], [7., 7.], [0., 10.]],
                false,
            ),
            source(
                DrawingKind::ArcCenterStartEnd {
                    direction: ArcDirection::Clockwise,
                },
                vec![[20., 20.], [30., 20.], [20., 40.]],
                false,
            ),
            DrawingSource {
                kind: DrawingKind::BezierPath,
                points: vec![[10., 10.], [30., 20.]],
                handles: vec![[[10., 10.], [15., 5.]], [[25., 30.], [30., 20.]]],
                closed: false,
            },
            source(
                DrawingKind::BSpline { periodic: false },
                vec![[1., 2.], [10., 20.], [20., 5.]],
                false,
            ),
            source(
                DrawingKind::BSpline { periodic: true },
                vec![[1., 2.], [10., 20.], [20., 5.]],
                true,
            ),
            source(
                DrawingKind::Star {
                    tips: 5,
                    inner_ratio: 0.5,
                },
                vec![[20., 20.], [30., 20.], [20., 30.]],
                true,
            ),
        ]
    }

    #[test]
    fn explicit_sources_match_native_geometry_for_every_kind_without_flattening() {
        let cancel = AtomicBool::new(false);
        for source in sources() {
            let generated = evaluate_source(&source, &cancel).unwrap();
            let native = DrawingSession::from_source(&source, 1)
                .unwrap()
                .preview()
                .unwrap()
                .unwrap();
            assert_eq!(generated.path, native.path);
            assert_eq!(generated.closed, native.closed);
            assert_eq!(generated.max_curve_error_mm, native.max_curve_error_mm);
            assert_eq!(generated.source_points, source.points);
            assert_eq!(generated.source_handles, source.handles);
            if matches!(
                source.kind,
                DrawingKind::BezierPath
                    | DrawingKind::BSpline { .. }
                    | DrawingKind::ArcThreePoint
                    | DrawingKind::ArcCenterStartEnd { .. }
            ) {
                assert!(generated
                    .path
                    .elements()
                    .iter()
                    .any(|e| matches!(e, PathEl::CurveTo(..))));
            }
            let target = DrawingTarget::Create {
                name: "Editable drawing".into(),
                location: 0.into(),
                layer_id: 0,
            };
            let document = propose_generated(
                &Document::default(),
                source.kind,
                &generated,
                &target,
                SourceFrame::BeforePlacement,
                &cancel,
            )
            .unwrap()
            .document;
            assert_eq!(
                document.objects[0].content_source,
                Some(ContentSource::Drawing(Box::new(source)))
            );
        }
    }

    #[test]
    fn center_arc_pointer_selects_end_ray_and_preserves_original_pointer() {
        let source = sources().remove(4);
        let generated = evaluate_source(&source, &AtomicBool::new(false)).unwrap();
        let Some(PathEl::CurveTo(_, _, end)) = generated.path.elements().last() else {
            panic!("Expected native arc cubic")
        };
        assert!(end.distance(Point::new(20., 30.)) < 1e-9);
        assert_eq!(generated.source_points[2], [20., 40.]);
        assert!(generated.max_curve_error_mm <= 0.001);
    }

    #[test]
    fn native_owner_frame_and_ai_source_frame_converge_under_affine_pose() {
        let cancel = AtomicBool::new(false);
        let source = sources().remove(5);
        let generated = evaluate_source(&source, &cancel).unwrap();
        let target = DrawingTarget::Create {
            name: "Keep name".into(),
            location: 0.into(),
            layer_id: 0,
        };
        let mut document = propose_generated(
            &Document::default(),
            source.kind,
            &generated,
            &target,
            SourceFrame::BeforePlacement,
            &cancel,
        )
        .unwrap()
        .document;
        let pose = AffinePlacement::new([0., 2., -1.5, 0., 80., 12.]).unwrap();
        document.objects[0].placement = pose;
        let id = document.objects[0].id;
        let mut native = generated.clone();
        native.path = pose.map_path(native.path);
        for p in &mut native.source_points {
            let mapped = pose.map_point(Point::new(p[0], p[1]));
            *p = [mapped.x, mapped.y];
        }
        for h in &mut native.source_handles {
            for p in h {
                let mapped = pose.map_point(Point::new(p[0], p[1]));
                *p = [mapped.x, mapped.y];
            }
        }
        let update = DrawingTarget::Update { object_id: id };
        let ai = propose_generated(
            &document,
            source.kind,
            &generated,
            &update,
            SourceFrame::BeforePlacement,
            &cancel,
        )
        .unwrap()
        .document;
        let native = propose_generated(
            &document,
            source.kind,
            &native,
            &update,
            SourceFrame::Owner,
            &cancel,
        )
        .unwrap()
        .document;
        assert_eq!(ai.objects[0].placement, pose);
        assert_eq!(native.objects[0].placement, pose);
        assert_eq!(ai.objects[0].id, id);
        assert_eq!(native.objects[0].name, "Keep name");
        let Some(ContentSource::Drawing(actual)) = &native.objects[0].content_source else {
            panic!("Expected source")
        };
        for (a, b) in actual.points.iter().zip(&source.points) {
            assert!((a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
        }
        assert_eq!(
            ai.objects[0].content_source,
            Some(ContentSource::Drawing(Box::new(source.clone())))
        );
        let ai_path = ai.objects[0].path();
        let native_path = native.objects[0].path();
        let ai_segments: Vec<_> = ai_path.segments().collect();
        let native_segments: Vec<_> = native_path.segments().collect();
        assert_eq!(ai_segments.len(), native_segments.len());
        for (a, b) in ai_segments.iter().zip(&native_segments) {
            for t in [0., 0.25, 0.5, 0.75, 1.] {
                assert!(a.eval(t).distance(b.eval(t)) < 1e-9);
            }
        }
        for (a, b) in actual
            .handles
            .iter()
            .flatten()
            .zip(source.handles.iter().flatten())
        {
            assert!((a[0] - b[0]).abs() < 1e-9 && (a[1] - b[1]).abs() < 1e-9);
        }
    }

    #[test]
    fn malformed_extra_or_cancelled_sources_never_publish() {
        let cancel = AtomicBool::new(false);
        let mut source = sources().remove(0);
        source.points.push([30., 30.]);
        assert!(evaluate_source(&source, &cancel).is_err());
        source.points.pop();
        source.closed = true;
        assert!(evaluate_source(&source, &cancel).is_err());
        let mut source = sources().remove(5);
        source.handles.pop();
        assert!(evaluate_source(&source, &cancel).is_err());
        assert_eq!(
            evaluate_source(&sources()[0], &AtomicBool::new(true)).unwrap_err(),
            crate::drawing::DrawingError::Cancelled
        );
        let document = Document::default();
        let generated = evaluate_source(&sources()[0], &cancel).unwrap();
        let invalid = DrawingTarget::Create {
            name: "Drawing".into(),
            location: 0.into(),
            layer_id: u64::MAX,
        };
        assert!(propose_generated(
            &document,
            DrawingKind::Line,
            &generated,
            &invalid,
            SourceFrame::BeforePlacement,
            &cancel
        )
        .is_err());
        assert!(document.objects.is_empty());
    }
    #[test]
    fn star_legacy_upgrade_save_reopen_and_node_conversion_preserve_source() {
        let cancel = AtomicBool::new(false);
        let mut legacy = Document::default();
        legacy.version = 29;
        let before = legacy.clone();
        let star = DrawingSource {
            kind: DrawingKind::Star {
                tips: 9,
                inner_ratio: 0.4,
            },
            points: vec![[20., 20.], [30., 20.], [20., 30.]],
            handles: vec![],
            closed: true,
        };
        let proposal = evaluate_source(&star, &cancel).unwrap();
        let target = DrawingTarget::Create {
            name: "Star".into(),
            location: 0.into(),
            layer_id: 0,
        };
        let document = propose_generated(
            &legacy,
            star.kind,
            &proposal,
            &target,
            SourceFrame::BeforePlacement,
            &cancel,
        )
        .unwrap()
        .document;
        assert_eq!(legacy, before);
        assert_eq!(document.version, crate::document::CURRENT_VERSION);
        let mut wrong = document.clone();
        wrong.version = 29;
        assert!(wrong.validate().unwrap_err().contains("schema 30"));
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("star.spark");
        document.save(&path).unwrap();
        let loaded = Document::load(&path).unwrap();
        assert_eq!(loaded.objects, document.objects);
        let Some(ContentSource::Drawing(source)) = &loaded.objects[0].content_source else {
            panic!("star source missing")
        };
        assert_eq!(**source, star);
        let regenerated = evaluate_source(source, &cancel).unwrap();
        for (a, b) in loaded.objects[0]
            .path()
            .elements()
            .iter()
            .zip(regenerated.path.elements())
        {
            match (a, b) {
                (PathEl::MoveTo(p) | PathEl::LineTo(p), PathEl::MoveTo(q) | PathEl::LineTo(q)) => {
                    assert!(p.distance(*q) < 1e-11)
                }
                _ => assert_eq!(a, b),
            }
        }
        let model = loaded.objects[0].node_model(&cancel).unwrap();
        let converted = super::super::node_editing::adopt_models(
            &loaded,
            &[(loaded.objects[0].id, model)],
            &cancel,
        )
        .unwrap()
        .document;
        assert_eq!(converted.objects[0].id, loaded.objects[0].id);
        assert_eq!(converted.objects[0].layer_id, loaded.objects[0].layer_id);
        // Merely entering unchanged node mode retains the parametric source.
        assert_eq!(
            converted.objects[0].content_source,
            loaded.objects[0].content_source
        );
        assert!(propose_generated(
            &legacy,
            star.kind,
            &proposal,
            &target,
            SourceFrame::BeforePlacement,
            &AtomicBool::new(true)
        )
        .is_err());
        assert_eq!(legacy, before);
    }
}
