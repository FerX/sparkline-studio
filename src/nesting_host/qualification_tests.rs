use super::*;
use crate::{
    document::{Group, TextOnPathSource, TextSource},
    geometry::Op,
    linked_artwork::{
        self, LinearArraySpec, LinkedOffsetSpec, LinkedPathArraySpec, OffsetCap, OffsetDirection,
        OffsetJoin, RadialArraySpec,
    },
};
use sparkline_nesting::{
    service::NestError, CancellationToken, NestService, Objective, Placement, RigidTransform,
    VerificationReceipt,
};
use std::{
    collections::BTreeSet,
    fs,
    sync::{atomic::AtomicBool, Arc},
    time::{SystemTime, UNIX_EPOCH},
};

fn complete_outcome(capture: &CapturedNestingDraft, copies: u32, rotation_deg: f64) -> NestOutcome {
    let mut placements = Vec::new();
    for copy in 0..copies {
        for (piece_index, piece) in capture.pieces.iter().enumerate() {
            placements.push(Placement {
                instance_id: format!("{}#{copy}", piece.piece_id),
                piece_id: piece.piece_id.clone(),
                member_ids: piece.member_ids.clone(),
                sheet_instance_id: "page-template:0#0".into(),
                sheet_id: "page-template:0".into(),
                transform: RigidTransform {
                    rotation_deg,
                    translation_mm: Point {
                        x: 30.0 + 110.0 * piece_index as f64 + 20.0 * copy as f64,
                        y: 35.0 + 70.0 * copy as f64,
                    },
                },
            });
        }
    }
    let total = placements.len();
    NestOutcome {
        schema_version: SCHEMA_VERSION,
        operation_id: "qualification".into(),
        document_id: capture.document_id.clone(),
        document_revision: capture.source_revision,
        request_sha256: "0".repeat(64),
        solver_id: "qualification-verifier".into(),
        complete: true,
        placements,
        unplaced: Vec::new(),
        objective: Objective {
            shared_cut_mm: 0.0,
            pages_used: 1,
            placed_count: total,
            total_count: total,
            material_area_mm2: 1.0,
            required_stock_area_mm2: 1.0,
            allocated_sheet_area_mm2: capture.page_size[0] * capture.page_size[1],
            used_envelope_area_mm2: 1.0,
        },
        candidates_tested: 1,
        verification: VerificationReceipt {
            verifier_id: "qualification-verifier".into(),
            verified: true,
            minimum_clearance_mm: Some(1.0),
            checked_pairs: 0,
        },
    }
}

fn clone_document() -> (Document, u64, u64) {
    let mut document = Document::default();
    document.pages[0].size = [500.0, 500.0];
    let source = document.add("Source", Geometry::Rectangle, [15.0, 20.0], [30.0, 20.0]);
    let proposal = linked_artwork::create_in_document(
        &document,
        source,
        LinkKind::Clone,
        [55.0, 0.0],
        &AtomicBool::new(false),
    )
    .unwrap();
    let output = proposal.selection[0];
    (proposal.document, source, output)
}

fn add_group(document: &mut Document, name: &str, members: Vec<u64>) {
    let id = document.next_group_id;
    document.next_group_id += 1;
    document.groups.push(Group {
        parent_id: None,
        id,
        location: ArtworkLocation::Page(document.active_page),
        name: name.into(),
        member_ids: members,
        source: None,
    });
}

#[test]
fn project_container_round_trip_preserves_nested_raster_assets_links_and_text_provenance() {
    let (mut document, source, output) = clone_document();
    let pixels = Arc::new(vec![255, 0, 0, 255, 0, 255, 0, 255]);
    let image = document.add(
        "Raster",
        Geometry::Image {
            width: 2,
            height: 1,
            rgba: Arc::clone(&pixels),
        },
        [120.0, 30.0],
        [60.0, 30.0],
    );
    let image_index = document
        .objects
        .iter()
        .position(|object| object.id == image)
        .unwrap();
    document.objects[image_index].placement = document.objects[image_index]
        .placement
        .rotate_about_world(23_f64.to_radians(), KPoint::new(150.0, 45.0))
        .unwrap();
    let attached = document.add(
        "Attached text",
        Geometry::Rectangle,
        [205.0, 30.0],
        [30.0, 10.0],
    );
    document
        .objects
        .iter_mut()
        .find(|object| object.id == attached)
        .unwrap()
        .content_source = Some(ContentSource::TextOnPath(Box::new(TextOnPathSource {
        text: TextSource {
            content: "Nested".into(),
            font_family: "Fixture".into(),
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.0,
            font_data: Arc::new(vec![1, 2, 3, 4]),
            face_index: 0,
            monoline: false,
            height_mm: 8.0,
            line_height_mm: 8.0,
            letter_spacing_mm: 0.0,
            horizontal_align: 0,
            vertical_align: 0,
            uppercase: false,
        },
        text_anchor: None,
        path_ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
        path_origin: [0.0, 0.0],
        path_size: [1.0, 1.0],
        source_text_id: Some(source),
        source_path_id: Some(output),
        alignment: 0,
        start_offset_mm: 0.0,
        baseline_offset_mm: 0.0,
        extra_spacing_mm: 0.0,
        reverse_path: false,
        use_kerning: true,
        tolerance_mm: 0.001,
    })));
    add_group(&mut document, "Linked text", vec![source, output, attached]);
    document.validate().unwrap();

    let capture = capture_document(&document, 4, &[source, image], 0.05).unwrap();
    let published = publish_new_pages(
        &document,
        4,
        &capture,
        &complete_outcome(&capture, 1, 0.0),
        false,
    )
    .unwrap();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "sparkline-nesting-qualification-{}-{unique}.spark",
        std::process::id()
    ));
    let cancel = AtomicBool::new(false);
    let receipt = crate::project_storage::save(&published.document, &path, None, &cancel).unwrap();
    let loaded = crate::project_storage::load(&path, &cancel).unwrap();
    let _ = fs::remove_file(&path);

    assert_eq!(receipt.document, published.document);
    assert_eq!(loaded.document, published.document);
    crate::linked_artwork::require_document_fresh(&loaded.document).unwrap();
    let nested_raster = loaded
        .document
        .objects
        .iter()
        .find(|object| object.name == "Raster (nested)")
        .unwrap();
    let Geometry::Image { rgba, .. } = &nested_raster.geometry else {
        panic!("nested raster")
    };
    assert_eq!(rgba.as_slice(), pixels.as_slice());
}

#[test]
fn quantity_copies_allocate_disjoint_object_group_and_link_identity_spaces() {
    let (mut document, source, output) = clone_document();
    add_group(&mut document, "Linked pair", vec![source, output]);
    document.validate().unwrap();
    let capture = capture_document(&document, 5, &[source], 0.05).unwrap();
    let published = publish_new_pages(
        &document,
        5,
        &capture,
        &complete_outcome(&capture, 2, 0.0),
        false,
    )
    .unwrap();

    assert_eq!(published.document.linked_artwork.len(), 3);
    assert_eq!(published.document.groups.len(), 3);
    let copied_links = &published.document.linked_artwork[1..];
    assert_ne!(copied_links[0].id, copied_links[1].id);
    let first: BTreeSet<_> = copied_links[0].endpoint_ids().into_iter().collect();
    let second: BTreeSet<_> = copied_links[1].endpoint_ids().into_iter().collect();
    assert!(first.is_disjoint(&second));
    assert!(first.is_disjoint(&BTreeSet::from([source, output])));
    assert!(second.is_disjoint(&BTreeSet::from([source, output])));
    crate::linked_artwork::require_document_fresh(&published.document).unwrap();
}

#[test]
fn every_supported_link_family_and_two_groups_form_one_fresh_rigid_copy() {
    let mut document = Document::default();
    document.pages[0].size = [600.0, 600.0];
    let first = document.add("First", Geometry::Rectangle, [20.0, 20.0], [20.0, 15.0]);
    let second = document.add("Second", Geometry::Rectangle, [48.0, 20.0], [16.0, 15.0]);
    let clone = linked_artwork::create_multi_clone_in_document(
        &document,
        &[first, second],
        [75.0, 0.0],
        &AtomicBool::new(false),
    )
    .unwrap();
    document = clone.document;
    let clone_output = clone.selection[0];
    let linear = linked_artwork::create_in_document(
        &document,
        clone_output,
        LinkKind::LinearArray(LinearArraySpec {
            columns: 2,
            rows: 1,
            pitch_mm: [60.0, 0.0],
        }),
        [0.0, 55.0],
        &AtomicBool::new(false),
    )
    .unwrap();
    document = linear.document;
    let linear_output = linear.selection[0];
    let radial = linked_artwork::create_in_document(
        &document,
        linear_output,
        LinkKind::RadialArray(RadialArraySpec {
            count: 3,
            center_mm: [20.0, 20.0],
            start_degrees: 0.0,
            step_degrees: 120.0,
            rotate_items: true,
        }),
        [90.0, 40.0],
        &AtomicBool::new(false),
    )
    .unwrap();
    document = radial.document;
    let radial_output = radial.selection[0];
    let offset = linked_artwork::create_in_document(
        &document,
        radial_output,
        LinkKind::Offset(LinkedOffsetSpec {
            distance_mm: 1.0,
            count: 1,
            step_mm: 1.0,
            direction: OffsetDirection::Positive,
            join: OffsetJoin::Round,
            close_open: false,
            cap: OffsetCap::Straight,
            tolerance_mm: 0.01,
        }),
        [180.0, 0.0],
        &AtomicBool::new(false),
    )
    .unwrap();
    document = offset.document;
    let offset_output = offset.selection[0];
    add_group(&mut document, "Inputs", vec![first, second]);
    add_group(
        &mut document,
        "Derived",
        vec![clone_output, linear_output, radial_output, offset_output],
    );
    document.validate().unwrap();

    let capture = capture_document(&document, 8, &[first], 0.05).unwrap();
    assert_eq!(capture.pieces.len(), 1);
    assert_eq!(capture.group_review.len(), 2);
    assert_eq!(
        capture.source_units.values().next().unwrap().link_ids.len(),
        4
    );
    let published = publish_new_pages(
        &document,
        8,
        &capture,
        &complete_outcome(&capture, 1, 0.0),
        false,
    )
    .unwrap();
    assert_eq!(published.document.linked_artwork.len(), 8);
    assert_eq!(published.document.groups.len(), 4);
    crate::linked_artwork::require_document_fresh(&published.document).unwrap();
}

#[test]
fn disconnected_material_islands_remain_separate_regions_with_their_own_holes() {
    let mut document = Document::default();
    let compound = document.add(
        "Two perforated islands",
        Geometry::Path {
            ops: vec![
                Op::M([0.0, 0.0]),
                Op::L([0.4, 0.0]),
                Op::L([0.4, 1.0]),
                Op::L([0.0, 1.0]),
                Op::Z,
                Op::M([0.1, 0.2]),
                Op::L([0.3, 0.2]),
                Op::L([0.3, 0.8]),
                Op::L([0.1, 0.8]),
                Op::Z,
                Op::M([0.6, 0.0]),
                Op::L([1.0, 0.0]),
                Op::L([1.0, 1.0]),
                Op::L([0.6, 1.0]),
                Op::Z,
                Op::M([0.7, 0.2]),
                Op::L([0.9, 0.2]),
                Op::L([0.9, 0.8]),
                Op::L([0.7, 0.8]),
                Op::Z,
            ],
        },
        [20.0, 30.0],
        [100.0, 60.0],
    );

    let capture = capture_document(&document, 1, &[compound], 0.05).unwrap();
    assert_eq!(capture.pieces.len(), 1);
    assert_eq!(capture.pieces[0].regions.len(), 2);
    assert!(capture.pieces[0]
        .regions
        .iter()
        .all(|region| region.holes.len() == 1));
}

#[test]
fn editing_a_copied_source_updates_only_its_copied_output() {
    let (document, source, output) = clone_document();
    let capture = capture_document(&document, 3, &[source], 0.05).unwrap();
    let published = publish_new_pages(
        &document,
        3,
        &capture,
        &complete_outcome(&capture, 1, 0.0),
        false,
    )
    .unwrap();
    let copied_link = published.document.linked_artwork.last().unwrap().clone();
    let original_source = published
        .document
        .objects
        .iter()
        .find(|object| object.id == source)
        .unwrap()
        .clone();
    let original_output = published
        .document
        .objects
        .iter()
        .find(|object| object.id == output)
        .unwrap()
        .clone();
    let copied_before = published
        .document
        .objects
        .iter()
        .find(|object| object.id == copied_link.output_id)
        .unwrap()
        .local_path();
    let mut edited = published.document.clone();
    edited
        .objects
        .iter_mut()
        .find(|object| object.id == copied_link.source_id)
        .unwrap()
        .size[0] += 7.0;
    let resolved = linked_artwork::resolve_document(&edited, &AtomicBool::new(false)).unwrap();

    assert_eq!(
        resolved
            .document
            .objects
            .iter()
            .find(|o| o.id == source)
            .unwrap(),
        &original_source
    );
    assert_eq!(
        resolved
            .document
            .objects
            .iter()
            .find(|o| o.id == output)
            .unwrap(),
        &original_output
    );
    assert_ne!(
        resolved
            .document
            .objects
            .iter()
            .find(|o| o.id == copied_link.output_id)
            .unwrap()
            .local_path(),
        copied_before
    );
    linked_artwork::require_document_fresh(&resolved.document).unwrap();
}

#[test]
fn rotated_path_array_family_moves_rigidly_and_remains_fresh() {
    let mut document = Document::default();
    document.pages[0].size = [500.0, 500.0];
    let source = document.add("Source", Geometry::Rectangle, [30.0, 30.0], [15.0, 10.0]);
    let guide = document.add(
        "Guide",
        Geometry::Path {
            ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
        },
        [50.0, 90.0],
        [100.0, 1.0],
    );
    let guide_index = document.objects.iter().position(|o| o.id == guide).unwrap();
    document.objects[guide_index].placement = document.objects[guide_index]
        .placement
        .rotate_about_world(17_f64.to_radians(), KPoint::new(100.0, 90.0))
        .unwrap();
    let proposal = linked_artwork::create_in_document(
        &document,
        source,
        LinkKind::PathArray(LinkedPathArraySpec {
            guide_id: guide,
            creation_frame: Default::default(),
            layout: Default::default(),
        }),
        [0.0, 0.0],
        &AtomicBool::new(false),
    )
    .unwrap();
    document = proposal.document;
    let output = proposal.selection[0];
    for id in [guide, output] {
        document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap()
            .nesting_role = ArtworkNestingRole::Follower;
    }
    let before = [source, guide, output].map(|id| {
        document
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap()
            .placement
    });
    let capture = capture_document(&document, 9, &[source, guide, output], 0.05).unwrap();
    let mut reviewed = complete_outcome(&capture, 1, 37.0);
    reviewed.placements[0].sheet_instance_id = format!("existing-page:{}#1", capture.active_page);
    reviewed.placements[0].sheet_id = format!("existing-page:{}", capture.active_page);
    let published = publish_layout(
        &document,
        9,
        &capture,
        &reviewed,
        &NestingSettings {
            destination: NestingDestination::ActivePage,
            ..NestingSettings::default()
        },
    )
    .unwrap();

    for (id, prior) in [source, guide, output].into_iter().zip(before) {
        assert_ne!(
            published
                .document
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap()
                .placement,
            prior
        );
    }
    linked_artwork::require_document_fresh(&published.document).unwrap();
}

#[test]
fn linked_stale_apply_and_pre_cancelled_search_preserve_the_source_exactly() {
    let (document, source, _) = clone_document();
    let capture = capture_document(&document, 12, &[source], 0.05).unwrap();
    let before = document.clone();
    let stale = publish_new_pages(
        &document,
        13,
        &capture,
        &complete_outcome(&capture, 1, 0.0),
        false,
    )
    .unwrap_err();
    assert!(stale.contains("revision") || stale.contains("changed"));
    assert_eq!(document, before);

    let request = capture.request(&NestingSettings::default()).unwrap();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        NestService.solve(&request, &cancel, None),
        Err(NestError::Cancelled)
    ));
    assert_eq!(document, before);
}
