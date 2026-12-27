use super::*;
use crate::document::{Geometry, Op};
fn sample() -> (Document, Vec<u64>) {
    let mut d = Document::default();
    d.name = "PDF export 578".into();
    d.set_page_size([120., 80.]).unwrap();
    let hole = d.add(
        "Red hole",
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
        [10.1234567890123, 10.],
        [30., 20.],
    );
    let o = d.objects.last_mut().unwrap();
    o.fill = Some([255, 0, 0]);
    o.source_fill_rule = Some(crate::fill::FillRule::EvenOdd);
    o.stroke_width_mm = 0.;
    let curve = d.add(
        "Cubic and quadratic",
        Geometry::Path {
            ops: vec![
                Op::M([0., 1.]),
                Op::C([0., 0.], [1., 0.], [1., 1.]),
                Op::Q([0.5, 0.5], [0., 1.]),
                Op::Z,
            ],
        },
        [55., 10.],
        [30., 20.],
    );
    d.objects.last_mut().unwrap().fill = Some([0, 170, 60]);
    let image = d.add(
        "Alpha image",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba: Arc::new(vec![
                255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0, 255, 200, 0, 255,
            ]),
        },
        [25., 40.],
        [20., 12.],
    );
    d.objects.last_mut().unwrap().placement = crate::placement::AffinePlacement {
        matrix: [1., 0.15, 0.2, 1., 5., -4.],
    };
    let root = d
        .create_group(d.active_page, "Outer α", &[hole, curve, image])
        .unwrap();
    d.create_subgroup(d.active_page, "Nested", &[hole, curve], Some(root))
        .unwrap();
    let hidden = d.add("Hidden", Geometry::Rectangle, [90., 60.], [5., 5.]);
    d.objects.last_mut().unwrap().visible = false;
    let loose = d.add("Without page", Geometry::Rectangle, [5., 5.], [4., 4.]);
    d.move_objects_to_unplaced(&[loose]).unwrap();
    d.add_page(d.active_job, "Small blank", [80., 60.], [135., 0.])
        .unwrap();
    d.add_job("Second job").unwrap();
    d.set_active_page(0).unwrap();
    d.validate().unwrap();
    assert!(!d.objects.iter().find(|o| o.id == hidden).unwrap().visible);
    (d, vec![hole, curve, image])
}
#[test]
fn pdf_export_four_scopes_keep_order_size_exclusions_and_selection_strokes() {
    let (d, selected) = sample();
    let before = d.clone();
    let c = AtomicBool::new(false);
    let project = plan(&d, Scope::Project, &[], &c).unwrap();
    assert_eq!(project.pages.len(), 3);
    assert!(project.pages[2].name.starts_with("Second job"));
    assert_eq!(project.pages[0].bounds.width(), 120.);
    assert_eq!(project.pages[1].bounds.width(), 80.);
    assert_eq!(project.omitted, 2);
    assert_eq!(plan(&d, Scope::Job, &[], &c).unwrap().pages.len(), 2);
    assert_eq!(plan(&d, Scope::Page, &[], &c).unwrap().pages.len(), 1);
    let selected_plan = plan(&d, Scope::Selection, &selected, &c).unwrap();
    for object in d.objects.iter().filter(|o| selected.contains(&o.id)) {
        assert!(selected_plan.pages[0].bounds.contains_rect(object.bounds()));
    }
    assert_eq!(d, before);
    assert!(plan(&d, Scope::Selection, &[], &c).is_err());
    assert!(plan(&d, Scope::Selection, &[999], &c).is_err());
}
#[test]
fn pdf_export_publication_is_atomic_cancellable_revision_checked_and_detects_tampering() {
    let (d, _) = sample();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("project.pdf");
    let c = AtomicBool::new(false);
    let progress = Progress::default();
    let staged = stage(
        Arc::new(d.clone()),
        Scope::Project,
        vec![],
        7,
        target.clone(),
        &c,
        &progress,
    )
    .unwrap();
    assert!(!target.exists());
    assert_eq!(progress.counts(), (3, 3));
    assert!(staged.publish(8, &c).is_err());
    assert!(!target.exists());
    std::fs::write(&target, b"original").unwrap();
    let staged = stage(
        Arc::new(d.clone()),
        Scope::Page,
        vec![],
        7,
        target.clone(),
        &c,
        &progress,
    )
    .unwrap();
    std::fs::write(&target, b"changed destination").unwrap();
    assert!(staged.publish(7, &c).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"changed destination");
    let staged = stage(
        Arc::new(d.clone()),
        Scope::Page,
        vec![],
        7,
        target.clone(),
        &c,
        &progress,
    )
    .unwrap();
    std::fs::write(&staged.temporary, b"tamper").unwrap();
    assert!(staged.publish(7, &c).is_err());
    let staged = stage(
        Arc::new(d.clone()),
        Scope::Page,
        vec![],
        7,
        target.clone(),
        &c,
        &progress,
    )
    .unwrap();
    c.store(true, Ordering::Relaxed);
    assert!(staged.publish(7, &c).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"changed destination");
    c.store(false, Ordering::Relaxed);
    let receipt = stage(
        Arc::new(d),
        Scope::Project,
        vec![],
        7,
        target.clone(),
        &c,
        &progress,
    )
    .unwrap()
    .publish(7, &c)
    .unwrap();
    assert_eq!(receipt.pages, 3);
    let bytes = std::fs::read(target).unwrap();
    assert!(bytes.starts_with(b"%PDF-1.7"));
    assert!(bytes.ends_with(b"%%EOF"));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
#[test]
fn pdf_export_f64_vector_and_rgba_fixtures_are_repeatable_without_document_changes() {
    let (d, selected) = sample();
    let before = d.clone();
    let c = AtomicBool::new(false);
    let progress = Progress::default();
    let output = std::env::var_os("SPARKLINE_PDF_EXPORT_EVIDENCE").map(PathBuf::from);
    if let Some(folder) = &output {
        std::fs::create_dir_all(folder).unwrap();
        d.save(&folder.join("fixture.spark")).unwrap();
    }
    for (scope, name) in [
        (Scope::Selection, "selection"),
        (Scope::Page, "page"),
        (Scope::Job, "job"),
        (Scope::Project, "project"),
    ] {
        let p = plan(&d, scope, &selected, &c).unwrap();
        let bytes = writer::encode(&d, &p, &c, &progress).unwrap();
        assert_eq!(writer::encode(&d, &p, &c, &progress).unwrap(), bytes);
        if let Some(folder) = &output {
            std::fs::write(folder.join(format!("{name}.pdf")), bytes).unwrap();
        }
    }
    assert_eq!(d, before);
}
#[test]
#[ignore = "Requires pinned PDF worker as independent vector parser"]
fn pdf_export_vector_page_roundtrips_physical_size_and_holes() {
    let (mut d, ids) = sample();
    d.objects.retain(|o| o.id != ids[2]);
    for group in &mut d.groups {
        group.member_ids.retain(|id| *id != ids[2]);
    }
    let cancel = AtomicBool::new(false);
    let p = plan(&d, Scope::Page, &[], &cancel).unwrap();
    let bytes = writer::encode(&d, &p, &cancel, &Progress::default()).unwrap();
    let read = crate::pdf_io::read(bytes, &cancel, |_, _| {}).unwrap();
    assert_eq!(read.pages.len(), 1);
    let page = &read.pages[0];
    assert!(page.issues.is_empty(), "{:?}", page.issues);
    let size = page.size_mm.unwrap();
    assert!((size[0] - p.pages[0].bounds.width()).abs() < 1e-8);
    assert!((size[1] - p.pages[0].bounds.height()).abs() < 1e-8);
    assert!(page.objects.iter().any(|o| o.uses_even_odd_fill()));
}

#[test]
fn pdf_export_selection_includes_stroke_ink_without_scaling_and_raster_has_no_fictitious_stroke() {
    let mut d = Document::default();
    let line = d.add(
        "Butt line",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
        },
        [10., 20.],
        [10., 1.],
    );
    d.objects.last_mut().unwrap().stroke_width_mm = 2.;
    let p = plan(&d, Scope::Selection, &[line], &AtomicBool::new(false)).unwrap();
    assert!((p.pages[0].bounds.width() - 10.).abs() < 0.000003);
    assert!((p.pages[0].bounds.height() - 2.).abs() < 0.000003);
    assert!(p.pages[0].bounds.y0 <= 19. && p.pages[0].bounds.y1 >= 21.);
    let image = d.add(
        "Raster",
        Geometry::Image {
            width: 1,
            height: 1,
            rgba: Arc::new(vec![0, 0, 0, 255]),
        },
        [30., 40.],
        [12., 7.],
    );
    d.objects.last_mut().unwrap().stroke_width_mm = 10.;
    let p = plan(&d, Scope::Selection, &[image], &AtomicBool::new(false)).unwrap();
    assert_eq!(p.pages[0].bounds, Rect::new(30., 40., 42., 47.));
}

#[test]
fn pdf_export_page_budget_and_large_physical_page_use_explicit_limits() {
    let mut d = Document::default();
    d.set_page_size([9999.123456789, 9998.987654321]).unwrap();
    let c = AtomicBool::new(false);
    let p = plan(&d, Scope::Page, &[], &c).unwrap();
    let bytes = writer::encode(&d, &p, &c, &Progress::default()).unwrap();
    if let Some(folder) = std::env::var_os("SPARKLINE_PDF_EXPORT_EVIDENCE") {
        std::fs::write(PathBuf::from(folder).join("large.pdf"), bytes).unwrap();
    }
    for n in 0..256 {
        d.add_page(d.active_job, &format!("Blank {n}"), [10., 10.], [0., 0.])
            .unwrap();
    }
    assert!(plan(&d, Scope::Project, &[], &c)
        .unwrap_err()
        .contains("1..256"));
    c.store(true, Ordering::Relaxed);
    assert!(plan(&d, Scope::Page, &[], &c)
        .unwrap_err()
        .contains("cancelled"));
}

#[test]
fn quality869_pdf_does_not_replace_a_file_created_after_the_dialog() {
    let (doc, _) = sample();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.pdf");
    let destination = DestinationReview::capture(path.clone(), true).unwrap();
    std::fs::write(&path, b"external").unwrap();
    assert!(stage_reviewed(
        Arc::new(doc),
        Scope::Project,
        vec![],
        7,
        destination,
        &AtomicBool::new(false),
        &Progress::default()
    )
    .is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"external");
}
