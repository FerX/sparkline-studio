use super::*;
use sparkline_nesting::NestService;
use std::sync::atomic::AtomicBool;
fn fixture() -> (Document, u64, u64, u64) {
    let mut d = Document::default();
    d.pages[0].size = [100., 100.];
    let outer = d.add("Outer", Geometry::Ellipse, [20., 20.], [40., 40.]);
    let inner = d.add("Inner", Geometry::Ellipse, [25., 25.], [30., 30.]);
    let free = d.add("Free", Geometry::Ellipse, [70., 70.], [5., 5.]);
    (d, outer, inner, free)
}
fn capture(d: &Document, ids: &[u64], keep: bool) -> CapturedNestingDraft {
    capture_document_cancellable(d, 1, ids, 0.05, keep, &AtomicBool::new(false)).unwrap()
}
#[test]
fn automatic_internal_units_are_optional_and_never_make_waste() {
    let (d, outer, inner, free) = fixture();
    let before = serde_json::to_vec(&d).unwrap();
    let kept = capture(&d, &[], true);
    assert_eq!(kept.pieces.len(), 2);
    let unit = kept
        .pieces
        .iter()
        .find(|p| p.member_ids.contains(&outer.to_string()))
        .unwrap();
    assert_eq!(unit.member_ids, vec![outer.to_string(), inner.to_string()]);
    assert_eq!(unit.regions.len(), 1);
    assert!(unit.regions[0].holes.is_empty());
    assert!(!unit.member_ids.contains(&free.to_string()));
    let split = capture(&d, &[], false);
    assert_eq!(split.pieces.len(), 3);
    assert!(split.request(&NestingSettings::default()).is_err());
    assert_eq!(serde_json::to_vec(&d).unwrap(), before);
    assert!(d.groups.is_empty());
    let mut legacy = serde_json::to_value(NestingSettings::default()).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("keep_internal_objects");
    assert!(
        serde_json::from_value::<NestingSettings>(legacy)
            .unwrap()
            .keep_internal_objects
    );
}
#[test]
fn outer_selection_expands_downward_and_preserves_native_sources_on_publication() {
    let (d, outer, inner, _) = fixture();
    let kept = capture(&d, &[outer], true);
    assert_eq!(kept.pieces.len(), 1);
    assert_eq!(
        kept.pieces[0].member_ids,
        vec![outer.to_string(), inner.to_string()]
    );
    assert!(kept.move_missing_dependency_ids.is_empty());
    let alone = capture(&d, &[inner], true);
    assert_eq!(alone.pieces[0].member_ids, vec![inner.to_string()]);
    let settings = NestingSettings {
        destination: NestingDestination::ActivePage,
        duration: SearchDuration::Custom,
        custom_seconds: 2.,
        ..Default::default()
    };
    let req = kept.request(&settings).unwrap();
    let solved = NestService.solve(&req, &Default::default(), None).unwrap();
    let published = publish_layout(&d, 1, &kept, &solved, &settings).unwrap();
    assert!(published.document.groups.is_empty());
    let mut deltas = Vec::new();
    for id in [outer, inner] {
        let original = d.objects.iter().find(|o| o.id == id).unwrap();
        let moved = published
            .document
            .objects
            .iter()
            .find(|o| o.id == id)
            .unwrap();
        assert_eq!(moved.geometry, original.geometry);
        assert_eq!(moved.nesting_role, original.nesting_role);
        let a = original.bounds();
        let b = moved.bounds();
        deltas.push([b.x0 - a.x0, b.y0 - a.y0]);
    }
    assert!(
        (deltas[0][0] - deltas[1][0]).abs() < 1e-8 && (deltas[0][1] - deltas[1][1]).abs() < 1e-8
    );
}
#[test]
fn explicit_nested_groups_work_with_the_flag_disabled_and_keep_all_members() {
    let (mut d, outer, inner, _) = fixture();
    d.groups.push(Group {
        parent_id: None,
        id: 1,
        location: ArtworkLocation::Page(d.active_page),
        name: "Ring graphics".into(),
        member_ids: vec![outer, inner],
        source: None,
    });
    d.next_group_id = 2;
    let kept = capture(&d, &[outer], false);
    assert_eq!(kept.pieces.len(), 1);
    assert_eq!(kept.pieces[0].member_ids.len(), 2);
    assert_eq!(kept.pieces[0].regions.len(), 1);
    let settings = NestingSettings {
        keep_internal_objects: false,
        duration: SearchDuration::Custom,
        custom_seconds: 2.,
        ..Default::default()
    };
    let req = kept.request(&settings).unwrap();
    let solved = NestService.solve(&req, &Default::default(), None).unwrap();
    let result = publish_layout(&d, 1, &kept, &solved, &settings).unwrap();
    assert_eq!(result.document.objects.len(), d.objects.len() + 2);
    assert_eq!(result.document.groups.len(), 2);
}
#[test]
fn open_internal_artwork_follows_but_no_go_hidden_and_other_owner_do_not() {
    let (mut d, outer, inner, _) = fixture();
    d.objects
        .iter_mut()
        .find(|o| o.id == inner)
        .unwrap()
        .visible = false;
    let open = d.add(
        "Open mark",
        Geometry::Curve {
            points: [[0., 0.], [0.3, 0.2], [0.7, 0.8], [1., 1.]],
        },
        [35., 35.],
        [5., 5.],
    );
    let no_go = d.add("Fixed", Geometry::Ellipse, [36., 36.], [2., 2.]);
    d.objects
        .iter_mut()
        .find(|o| o.id == no_go)
        .unwrap()
        .nesting_role = ArtworkNestingRole::NoGo;
    let kept = capture(&d, &[outer], true);
    assert_eq!(
        kept.pieces[0].member_ids,
        vec![outer.to_string(), open.to_string()]
    );
    assert!(!kept.job_pages[0].obstacles.is_empty());
    let page = d
        .add_page(d.active_job, "Other", [100., 100.], [120., 0.])
        .unwrap();
    d.objects
        .iter_mut()
        .find(|o| o.id == open)
        .unwrap()
        .location = ArtworkLocation::Page(page);
    let kept = capture(&d, &[outer], true);
    assert_eq!(kept.pieces[0].member_ids, vec![outer.to_string()]);
    assert!(
        capture_document_cancellable(&d, 1, &[outer], 0.05, true, &AtomicBool::new(true)).is_err()
    );
}

#[test]
fn unprovable_unrelated_followers_do_not_block_capture_and_many_disjoint_parts_fit_the_budget() {
    use crate::geometry::Op;
    let (mut d, outer, _, _) = fixture();
    let other = d
        .add_page(d.active_job, "Other", [100., 100.], [120., 0.])
        .unwrap();
    let bad = d.add(
        "Crossed follower",
        Geometry::Path {
            ops: vec![
                Op::M([0., 0.]),
                Op::L([1., 1.]),
                Op::L([0., 1.]),
                Op::L([1., 0.]),
                Op::Z,
            ],
        },
        [0., 0.],
        [10., 10.],
    );
    let object = d.objects.iter_mut().find(|o| o.id == bad).unwrap();
    object.location = ArtworkLocation::Page(other);
    object.nesting_role = ArtworkNestingRole::Follower;
    assert_eq!(capture(&d, &[outer], true).pieces.len(), 1);
    let mut many = Document::default();
    many.pages[0].size = [1000., 1000.];
    for n in 0..500 {
        many.add(
            "Tile",
            Geometry::Rectangle,
            [(n % 25) as f64 * 20., (n / 25) as f64 * 20.],
            [10., 10.],
        );
    }
    assert_eq!(capture(&many, &[], true).pieces.len(), 500);
}
#[test]
fn crossing_a_declared_hole_does_not_create_an_invalid_automatic_unit() {
    use crate::geometry::Op;
    let mut d = Document::default();
    d.pages[0].size = [150., 150.];
    d.add(
        "Holed part",
        Geometry::Path {
            ops: vec![
                Op::M([0., 0.]),
                Op::L([1., 0.]),
                Op::L([1., 1.]),
                Op::L([0., 1.]),
                Op::Z,
                Op::M([0.25, 0.25]),
                Op::L([0.75, 0.25]),
                Op::L([0.75, 0.75]),
                Op::L([0.25, 0.75]),
                Op::Z,
            ],
        },
        [0., 0.],
        [80., 80.],
    );
    d.add(
        "Crossing hole edge",
        Geometry::Rectangle,
        [15., 30.],
        [10., 10.],
    );
    let kept = capture(&d, &[], true);
    assert_eq!(kept.pieces.len(), 2);
    sparkline_nesting::service::validate_request_with_checkpoint(
        &kept.request(&NestingSettings::default()).unwrap(),
        &|| Ok(()),
    )
    .unwrap();
}
#[test]
fn automatic_copy_keeps_inner_source_and_preview_without_permanent_group() {
    let (d, outer, inner, _) = fixture();
    let kept = capture(&d, &[outer], true);
    let unit = kept.source_units.values().next().unwrap();
    assert_eq!(unit.preview_lines.len(), 2);
    let settings = NestingSettings {
        duration: SearchDuration::Custom,
        custom_seconds: 2.,
        ..Default::default()
    };
    let req = kept.request(&settings).unwrap();
    let solved = NestService.solve(&req, &Default::default(), None).unwrap();
    let result = publish_layout(&d, 1, &kept, &solved, &settings).unwrap();
    assert!(result.document.groups.is_empty());
    assert_eq!(result.document.objects.len(), d.objects.len() + 2);
    for id in [outer, inner] {
        assert_eq!(
            result.document.objects.iter().find(|o| o.id == id),
            d.objects.iter().find(|o| o.id == id)
        );
    }
}
