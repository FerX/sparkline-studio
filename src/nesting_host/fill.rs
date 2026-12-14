//! Finite repeat admission reuses the existing solver and independent verifier.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn copy_budget(objects: &[&Object], cancel: &AtomicBool) -> Result<usize, String> {
    struct Counter<'a> {
        bytes: usize,
        stop: &'a AtomicBool,
    }
    impl std::io::Write for Counter<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.stop.load(Ordering::Relaxed) {
                return Err(std::io::Error::other("Capture cancelled"));
            }
            self.bytes = self.bytes.saturating_add(bytes.len());
            if self.bytes > 16 * 1024 * 1024 {
                return Err(std::io::Error::other("Copy estimate ceiling"));
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Counter {
        bytes: 0,
        stop: cancel,
    };
    // A copy shares its original's font file: only the rest is new memory.
    let lean: Vec<Object> = objects
        .iter()
        .map(|object| {
            let mut copy = (*object).clone();
            if let Some(font) = copy.font_file_mut() {
                *font = std::sync::Arc::new(Vec::new());
            }
            copy
        })
        .collect();
    let result = serde_json::to_writer(&mut count, &lean);
    if cancel.load(Ordering::Relaxed) {
        return Err("Nesting capture cancelled".into());
    }
    if result.is_err() {
        return Ok(usize::MAX);
    }
    // Allow for in-memory artwork and publication drafts. Solver geometry
    // expansion has a separate budget and never clones these source objects.
    Ok(count
        .bytes
        .saturating_mul(4)
        .saturating_add(objects.len().saturating_mul(4096)))
}

pub(super) fn request(
    capture: &CapturedNestingDraft,
    settings: &NestingSettings,
) -> Result<NestRequest, String> {
    if capture.pieces.is_empty() || settings.destination != NestingDestination::ActivePage {
        return Err("Fill sheet requires selected parts on the active Page".into());
    }
    let mut members = 0usize;
    let mut copy_bytes = 0usize;
    for piece in &capture.pieces {
        let unit = capture
            .source_units
            .get(&piece.piece_id)
            .ok_or("Fill source is missing")?;
        if unit.original_page != Some(capture.active_page) || !unit.fill_supported {
            return Err("Fill sheet supports independent artwork or ordinary rigid groups on the active Page; detach generated or linked families first".into());
        }
        members = members.saturating_add(unit.member_ids.len());
        copy_bytes = copy_bytes.saturating_add(unit.copy_bytes);
    }
    let base = NestingSettings {
        fill_sheet: false,
        quantity: 1,
        max_pages: 1,
        allow_incomplete: true,
        ..settings.clone()
    };
    let mut request = capture.request(&base)?;
    let area: f64 = request
        .pieces
        .iter()
        .map(|piece| {
            piece
                .regions
                .iter()
                .map(|r| {
                    polygon_area(&r.outer) - r.holes.iter().map(|h| polygon_area(h)).sum::<f64>()
                })
                .sum::<f64>()
        })
        .sum();
    if !area.is_finite() || area <= 0.0 {
        return Err("Fill requires positive finite material area".into());
    }
    let stock = capture.page_size[0] * capture.page_size[1];
    let area_cap = (stock / area)
        .ceil()
        .max(1.)
        .min(MAX_DOCUMENT_OBJECTS as f64) as usize;
    let object_cap = (MAX_DOCUMENT_OBJECTS.saturating_sub(capture.source_object_count)
        / members.max(1))
    .saturating_add(1);
    let budget = settings.memory_mib.saturating_mul(1024 * 1024) / 4;
    let memory_cap = budget / copy_bytes.max(1);
    let region_bytes = request.pieces.iter().try_fold(0usize, |total, piece| {
        serde_json::to_vec(piece)
            .map(|bytes| total.saturating_add(bytes.len().saturating_mul(32).saturating_add(4096)))
            .map_err(|e| e.to_string())
    })?;
    let geometry_cap = budget / region_bytes.max(1);
    let quantity = area_cap.min(object_cap).min(memory_cap).min(geometry_cap);
    if quantity == 0 {
        return Err("The selected set exceeds the Fill memory budget".into());
    }
    for piece in &mut request.pieces {
        piece.quantity = quantity as u32;
    }
    request.options.max_pages = 1;
    request.options.incomplete_policy = IncompletePolicy::AllowPartial;
    let requested = request.work_budget.max_search_time_ms;
    request.work_budget.max_search_time_ms = if requested == 0 {
        60000
    } else {
        requested.min(300000)
    };
    Ok(request)
}

fn polygon_area(points: &[Point]) -> f64 {
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum::<f64>()
        .abs()
        * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Document, u64, NestingSettings) {
        let mut doc = Document::default();
        doc.pages[0].size = [100., 60.];
        let id = doc.add("Tile", Geometry::Rectangle, [5., 5.], [20., 20.]);
        let settings = NestingSettings {
            fill_sheet: true,
            destination: NestingDestination::ActivePage,
            edge_margin_mm: 0.,
            spacing_mm: 0.,
            duration: SearchDuration::Custom,
            custom_seconds: 2.,
            ..Default::default()
        };
        (doc, id, settings)
    }
    #[test]
    fn a_copy_of_text_does_not_count_the_font_file_it_shares_740() {
        let (mut doc, _, _) = fixture();
        let plain = copy_budget(&[&doc.objects[0]], &AtomicBool::new(false)).unwrap();
        doc.objects[0].content_source = Some(ContentSource::Text(crate::document::TextSource {
            content: "A".into(),
            font_family: "Fixture".into(),
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.,
            // Half a megabyte, as the operator's file carries in every letter.
            font_data: std::sync::Arc::new(vec![7; 512 * 1024]),
            face_index: 0,
            monoline: false,
            height_mm: 10.,
            line_height_mm: 12.,
            letter_spacing_mm: 0.,
            horizontal_align: 0,
            vertical_align: 0,
            uppercase: false,
        }));
        let text = copy_budget(&[&doc.objects[0]], &AtomicBool::new(false)).unwrap();
        assert!(text < plain + 8 * 1024, "plain {plain}, text {text}");
    }

    #[test]
    fn native_translated_circle_fills_beside_fixed_zone() {
        let (mut doc, id, mut settings) = fixture();
        doc.pages[0].size = [160., 100.];
        doc.objects[0].geometry = Geometry::Ellipse;
        doc.objects[0].origin = [36.753623691086744, 25.84930392790315];
        doc.objects[0].size = [21.055298394193695; 2];
        doc.objects[0].placement = crate::placement::AffinePlacement::new([
            1.,
            0.,
            0.,
            1.,
            3.3513832092285156,
            3.846881866455078,
        ])
        .unwrap();
        let stop = AtomicBool::new(false);
        super::super::validate_stock_regions(&doc.objects[0], &stop).unwrap();
        let zone = doc.add("Stock damage", Geometry::Rectangle, [110., 0.], [50., 100.]);
        doc.objects
            .iter_mut()
            .find(|o| o.id == zone)
            .unwrap()
            .nesting_role = ArtworkNestingRole::NoGo;
        settings.custom_seconds = 3.;
        let capture = capture_document(&doc, 1, &[id], 0.05).unwrap();
        let request = capture.request(&settings).unwrap();
        let outcome = sparkline_nesting::NestService
            .solve(
                &request,
                &sparkline_nesting::CancellationToken::default(),
                None,
            )
            .unwrap();
        assert!(outcome.verification.verified);
        assert!(!outcome.placements.is_empty(), "{outcome:?}");
        let published = publish_layout(&doc, 1, &capture, &outcome, &settings).unwrap();
        assert_eq!(
            published.document.objects.iter().find(|o| o.id == zone),
            doc.objects.iter().find(|o| o.id == zone)
        );
    }

    #[test]
    fn finite_fill_moves_original_once_and_copies_on_one_page_around_hidden_zone() {
        let (mut doc, id, settings) = fixture();
        let zone = doc.add("No material", Geometry::Rectangle, [60., 0.], [40., 60.]);
        doc.objects[1].nesting_role = ArtworkNestingRole::NoGo;
        doc.objects[1].visible = false;
        let before = doc.clone();
        let capture = capture_document(&doc, 7, &[id], 0.05).unwrap();
        let request = capture.request(&settings).unwrap();
        assert_eq!(request.sheets.len(), 1);
        assert_eq!(request.sheets[0].quantity, 1);
        assert!(request.pieces[0].quantity > 1 && request.pieces[0].quantity <= 15);
        let outcome = sparkline_nesting::NestService
            .solve(
                &request,
                &sparkline_nesting::CancellationToken::default(),
                None,
            )
            .unwrap();
        assert!(outcome.verification.verified);
        assert!(!outcome.placements.is_empty());
        let published = publish_layout(&doc, 7, &capture, &outcome, &settings).unwrap();
        assert_eq!(doc, before);
        assert_eq!(published.document.pages.len(), 1);
        assert_eq!(
            published
                .document
                .objects
                .iter()
                .filter(|o| o.id == id)
                .count(),
            1
        );
        assert_eq!(
            published.document.objects.iter().find(|o| o.id == zone),
            doc.objects.iter().find(|o| o.id == zone)
        );
        assert_eq!(published.selected_ids.len(), outcome.placements.len());
        assert!(published
            .document
            .objects
            .iter()
            .filter(|o| !o.is_no_go())
            .all(|o| o.bounds().x1 <= 60. + 1e-8));
        assert!(publish_layout(&doc, 8, &capture, &outcome, &settings).is_err());
        let cancelled = AtomicBool::new(true);
        assert!(
            publish_layout_cancellable(&doc, 7, &capture, &outcome, &settings, &cancelled).is_err()
        );
    }

    #[test]
    fn fill_admission_bounds_tiny_copies_and_aggregates_multiple_types() {
        let (mut doc, id, settings) = fixture();
        doc.objects[0].size = [0.01, 0.01];
        let capture = capture_document(&doc, 1, &[id], 0.05).unwrap();
        let request = capture.request(&settings).unwrap();
        assert!(request.pieces[0].quantity < MAX_DOCUMENT_OBJECTS as u32);
        assert!(request.work_budget.max_search_time_ms > 0);
        let other = doc.add("Other", Geometry::Rectangle, [30., 30.], [10., 10.]);
        let capture = capture_document(&doc, 1, &[id, other], 0.05).unwrap();
        let request = capture.request(&settings).unwrap();
        assert_eq!(request.pieces.len(), 2);
        assert_eq!(request.pieces[0].quantity, request.pieces[1].quantity);
    }
}

#[cfg(test)]
mod mixed_tests {
    use super::*;
    use sparkline_nesting::{NestService, NestingControl};
    #[test]
    fn equal_mixed_fill_reuses_each_type_and_group_once_and_preserves_source() {
        let mut doc = Document::default();
        doc.pages[0].size = [100., 60.];
        let big = doc.add("Big", Geometry::Rectangle, [5., 5.], [20., 20.]);
        let inner = doc.add("Inner", Geometry::Ellipse, [10., 10.], [8., 8.]);
        let small = doc.add("Small", Geometry::Rectangle, [40., 5.], [10., 10.]);
        let mark = doc.add("Mark", Geometry::Ellipse, [43., 8.], [3., 3.]);
        doc.create_group(doc.active_page, "Big set", &[big, inner])
            .unwrap();
        doc.create_group(doc.active_page, "Small set", &[small, mark])
            .unwrap();
        let zone = doc.add("Fixed", Geometry::Rectangle, [70., 0.], [30., 60.]);
        let o = doc.objects.iter_mut().find(|o| o.id == zone).unwrap();
        o.nesting_role = ArtworkNestingRole::NoGo;
        o.visible = false;
        let before = doc.clone();
        let capture = capture_document(&doc, 7, &[big, small], 0.05).unwrap();
        let settings = NestingSettings {
            fill_sheet: true,
            destination: NestingDestination::ActivePage,
            spacing_mm: 1.,
            edge_margin_mm: 1.,
            duration: SearchDuration::Custom,
            custom_seconds: 3.,
            ..Default::default()
        };
        let request = capture.request(&settings).unwrap();
        assert_eq!(request.pieces.len(), 2);
        assert_eq!(request.pieces[0].quantity, request.pieces[1].quantity);
        let portfolio = NestService
            .solve_equal_sets(&request, &NestingControl::default(), None)
            .unwrap();
        let result = &portfolio.proposals[0];
        sparkline_nesting::equal_sets::verify_counts(&request, result).unwrap();
        let copies = result.placements.len() / 2;
        assert!(copies > 0);
        let published = publish_layout(&doc, 7, &capture, result, &settings).unwrap();
        assert_eq!(doc, before);
        assert_eq!(published.document.objects.len(), copies * 4 + 1);
        assert_eq!(published.document.groups.len(), copies * 2);
        for id in [big, inner, small, mark] {
            assert_eq!(
                published
                    .document
                    .objects
                    .iter()
                    .filter(|o| o.id == id)
                    .count(),
                1
            );
            let original = doc.objects.iter().find(|o| o.id == id).unwrap();
            let placed = published
                .document
                .objects
                .iter()
                .find(|o| o.id == id)
                .unwrap();
            assert_eq!(placed.geometry, original.geometry);
            assert_eq!(placed.nesting_role, original.nesting_role);
        }
        assert_eq!(
            published.document.objects.iter().find(|o| o.id == zone),
            doc.objects.iter().find(|o| o.id == zone)
        );
        for group in &doc.groups {
            assert_eq!(
                published
                    .document
                    .groups
                    .iter()
                    .filter(|g| g.id == group.id)
                    .count(),
                1
            );
        }
        assert!(publish_layout(&doc, 8, &capture, result, &settings).is_err());
        assert!(publish_layout_cancellable(
            &doc,
            7,
            &capture,
            result,
            &settings,
            &AtomicBool::new(true)
        )
        .is_err());
        let mut forged = result.clone();
        forged.placements.pop();
        assert!(publish_layout(&doc, 7, &capture, &forged, &settings).is_err());
    }
    #[test]
    fn expanded_mixed_set_budgets_charge_all_types() {
        let mut doc = Document::default();
        doc.pages[0].size = [1000., 1000.];
        let ids = (0..40)
            .map(|n| {
                doc.add(
                    "Tiny",
                    Geometry::Rectangle,
                    [(n % 10) as f64 * 3., (n / 10) as f64 * 3.],
                    [0.01, 0.01],
                )
            })
            .collect::<Vec<_>>();
        let capture = capture_document(&doc, 1, &ids, 0.05).unwrap();
        let settings = NestingSettings {
            fill_sheet: true,
            destination: NestingDestination::ActivePage,
            memory_mib: 16,
            ..Default::default()
        };
        let request = capture.request(&settings).unwrap();
        let copies = request.pieces[0].quantity as usize;
        assert!(request.pieces.iter().all(|p| p.quantity as usize == copies));
        assert!((copies - 1) * ids.len() + doc.objects.len() <= MAX_DOCUMENT_OBJECTS);
        let bytes: usize = capture.source_units.values().map(|u| u.copy_bytes).sum();
        assert!(copies * bytes <= 16 * 1024 * 1024 / 4);
    }
}
