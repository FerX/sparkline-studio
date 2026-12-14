use super::*;
use kurbo::Circle;
use std::{cell::Cell, sync::atomic::AtomicBool};
#[test]
fn cancelled_capture_refuses_without_mutation_and_unset_flag_retains_native_request() {
    let mut document = Document::default();
    let id = document.add("Material", Geometry::Rectangle, [10., 20.], [30., 40.]);
    document.add("Obstacle", Geometry::Rectangle, [100., 100.], [10., 10.]);
    let before = document.clone();
    assert!(
        capture_document_cancellable(&document, 7, &[id], 0.05, true, &AtomicBool::new(true))
            .is_err()
    );
    assert_eq!(document, before);
    let native = capture_document(&document, 7, &[id], 0.05).unwrap();
    let checked =
        capture_document_cancellable(&document, 7, &[id], 0.05, true, &AtomicBool::new(false))
            .unwrap();
    let settings = NestingSettings::default();
    assert_eq!(
        serde_json::to_value(native.request(&settings).unwrap()).unwrap(),
        serde_json::to_value(checked.request(&settings).unwrap()).unwrap()
    );
    assert_eq!(document, before);
}
#[test]
fn long_contour_parse_checks_inside_traversal_and_discards_partial_results() {
    let mut path = BezPath::new();
    path.move_to((0., 0.));
    for n in 1..256 {
        path.line_to((n as f64, if n % 2 == 0 { 1. } else { 2. }));
    }
    path.close_path();
    let original = path.clone();
    let calls = Cell::new(0);
    let result = closed_contours(&path, &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 17 {
            Err("cancelled during contour".into())
        } else {
            Ok(())
        }
    });
    assert!(result.unwrap_err().contains("cancelled during contour"));
    assert_eq!(calls.get(), 17);
    assert_eq!(path, original);
}
#[test]
fn curved_proxy_and_dependency_walks_forward_midwork_cancellation() {
    let path = Circle::new((0., 0.), 10.).to_path(0.001);
    let calls = Cell::new(0);
    let result = path_regions(&path, 0.001, "cancel-proxy".into(), &|| {
        calls.set(calls.get() + 1);
        if calls.get() == 16 {
            Err("cancelled".into())
        } else {
            Ok(())
        }
    });
    assert!(result.is_err());
    assert_eq!(calls.get(), 16);
    let mut document = Document::default();
    let ids = (0..30)
        .map(|n| document.add(&format!("Part{n}"), Geometry::Rectangle, [0., 0.], [1., 1.]))
        .collect::<Vec<_>>();
    document
        .create_group(document.active_page, "Rigid material", &ids)
        .unwrap();
    let before = document.clone();
    let calls = Cell::new(0);
    assert!(
        dependency_components(&document, &ids.into_iter().collect(), &[], &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 10 {
                Err("cancelled dependency".into())
            } else {
                Ok(())
            }
        })
        .is_err()
    );
    assert_eq!(calls.get(), 10);
    assert_eq!(document, before);
}

#[test]
fn interrupted_copy_and_move_publication_discard_the_private_draft() {
    for destination in [NestingDestination::NewPages, NestingDestination::ActivePage] {
        let mut document = Document::default();
        let ids = vec![
            document.add("A", Geometry::Rectangle, [10., 20.], [20., 10.]),
            document.add("B", Geometry::Rectangle, [70., 60.], [15., 10.]),
        ];
        let before = document.clone();
        let settings = NestingSettings {
            destination,
            duration: SearchDuration::Custom,
            custom_seconds: 1.,
            ..NestingSettings::default()
        };
        let prepared = crate::commands::nesting::prepare(
            &document,
            7,
            &ids,
            &settings,
            &AtomicBool::new(false),
            None,
        )
        .unwrap();
        let capture = capture_document(&document, 7, &ids, settings.tolerance_mm).unwrap();
        let outcome = &prepared.portfolio.proposals[0];
        let available = document
            .objects
            .iter()
            .map(|object| object.id.to_string())
            .collect();
        let commands = prepare_apply(outcome, &capture.document_id, 7, &available).unwrap();
        let checks = Cell::new(0);
        let checkpoint = || {
            checks.set(checks.get() + 1);
            if checks.get()
                == match destination {
                    NestingDestination::NewPages => 8,
                    _ => 5,
                }
            {
                Err("publication interrupted".into())
            } else {
                Ok(())
            }
        };
        let interrupted = if destination == NestingDestination::NewPages {
            publish_copies_on_new_pages(&document, &capture, commands, &settings, &checkpoint)
        } else {
            publish_rearranged_existing_pages(
                &document,
                &capture,
                commands,
                true,
                true,
                &checkpoint,
            )
        };
        assert!(interrupted.unwrap_err().contains("publication interrupted"));
        assert_eq!(document, before);
    }
}
