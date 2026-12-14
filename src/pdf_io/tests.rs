use super::*;
use std::{path::PathBuf, sync::atomic::AtomicBool, time::Duration};
use test_pdf::{fixture, pdf, stream};
fn worker() -> PathBuf {
    std::env::var_os("SPARKLINE_PDF_WORKER_TEST")
        .map(Into::into)
        .expect("Set SPARKLINE_PDF_WORKER_TEST to the separately built worker")
}
fn report(bytes: Vec<u8>) -> Proposal {
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let cancel = AtomicBool::new(false);
    let frame = process::run(
        &worker(),
        bytes,
        &cancel,
        |_, _| {},
        Duration::from_secs(15),
    )
    .unwrap();
    convert(frame, &hash, &cancel).unwrap()
}
#[test]
#[ignore = "Requires the built pinned PDF worker"]
fn real_pdf_pages_adopt_exact_physical_geometry_unassigned_and_save_reopen() {
    let bytes = fixture(
        "/CropBox [0 0 100 200] /UserUnit 2",
        "",
        "10 10 m 20 30 30 20 40 40 c S 10 10 0.0000001 10 re f*",
        vec![],
    );
    let proposal = report(bytes);
    assert_eq!(proposal.pages.len(), 1);
    assert!(proposal.pages[0].issues.is_empty());
    assert!(proposal.pages[0].selected);
    let original = Document::default();
    let cancel = AtomicBool::new(false);
    let expected = proposal.pages[0].objects[0].path();
    let adopted = prepare_selected(&original, proposal, &cancel).unwrap();
    assert_eq!(adopted.document.pages.len(), 2);
    assert_eq!(adopted.pages, 1);
    assert_eq!(adopted.vectors, 2);
    assert_eq!(adopted.images, 0);
    assert_eq!(adopted.glyphs, 0);
    assert_eq!(adopted.selection.len(), 2);
    assert_eq!(adopted.document.objects[0].path(), expected);
    assert!(!adopted.document.objects[0].processing_assigned);
    assert!(adopted.document.objects[1].uses_even_odd_fill());
    let origin = adopted.document.active_page_record().unwrap().origin;
    assert_eq!(origin, [320., 0.]);
    for (actual, expected) in adopted
        .document
        .page_size()
        .into_iter()
        .zip([100. * 2. * 25.4 / 72., 200. * 2. * 25.4 / 72.])
    {
        assert!((actual - expected).abs() < 1e-12);
    }
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("page.spark");
    adopted.document.save(&file).unwrap();
    let restored = Document::load(&file).unwrap();
    assert_eq!(restored, adopted.document);
    assert_eq!(restored.objects[0].path(), expected);
    assert_eq!(original.pages.len(), 1);
    assert!(original.objects.is_empty());
}
#[test]
#[ignore = "Requires the built pinned PDF worker"]
fn real_pdf_affine_raster_keeps_pixels_corners_and_native_persistence() {
    let image=stream("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",&[255,0,0,0,255,0]);
    let proposal = report(fixture(
        "",
        "/XObject << /Im 5 0 R >>",
        "q 20 4 3 10 50 50 cm /Im Do Q",
        vec![image],
    ));
    assert!(
        proposal.pages[0].issues.is_empty(),
        "{:?}",
        proposal.pages[0].issues
    );
    assert_eq!(proposal.pixels, 2);
    let object = &proposal.pages[0].objects[0];
    let Geometry::Image {
        rgba,
        width,
        height,
    } = &object.geometry
    else {
        panic!()
    };
    assert_eq!((*width, *height), (2, 1));
    assert_eq!(rgba.as_slice(), [255, 0, 0, 255, 0, 255, 0, 255]);
    let mm = 25.4 / 72.;
    let point = object
        .placement
        .map_point(kurbo::Point::new(object.size[0], object.size[1]));
    // Bottom-right source pixel corner maps to PDF (70,54); image Y is inverted once.
    assert!((point.x - 70. * mm).abs() < 1e-12);
    assert!((point.y - (2000.123456789 - 54.) * mm).abs() < 1e-12);
    let cancel = AtomicBool::new(false);
    let original = Document::default();
    let adopted = prepare_selected(&original, proposal, &cancel).unwrap();
    let encoded = serde_json::to_vec(&adopted.document).unwrap();
    let decoded: Document = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, adopted.document);
}
#[test]
#[ignore = "Requires the built pinned PDF worker"]
fn real_pdf_page_choice_and_failed_page_never_publish_partial_artwork() {
    let objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 100 200] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        stream("", b"10 10 20 20 re f"),
        b"<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".to_vec(),
        stream("", b"10 10 20 20 re f unsupported"),
    ];
    let proposal = report(pdf(objects.clone()));
    assert!(proposal.pages[0].selected);
    assert!(!proposal.pages[1].selected);
    assert!(!proposal.pages[1].issues.is_empty());
    let original = Document::default();
    let cancel = AtomicBool::new(false);
    let adopted = prepare_selected(&original, proposal, &cancel).unwrap();
    assert_eq!(adopted.pages, 1);
    assert_eq!(adopted.document.objects.len(), 1);
    let mut unsafe_choice = report(pdf(objects));
    unsafe_choice.pages[1].selected = true;
    assert!(prepare_selected(&original, unsafe_choice, &cancel).is_err());
    assert_eq!(original.pages.len(), 1);
    assert!(original.objects.is_empty());
}
#[test]
fn report_identity_and_geometry_cannot_bypass_host_validation() {
    let cancel = AtomicBool::new(false);
    let hash = "0".repeat(64);
    let frame = wire::Frame::Report {
        version: wire::VERSION,
        source_sha256: "f".repeat(64),
        decoded_pixels: 0,
        pages: vec![],
    };
    assert!(convert(frame, &hash, &cancel).is_err());
    let page = wire::Page {
        groups: Vec::new(),
        index: 0,
        size_mm: Some([100., 100.]),
        objects: vec![wire::Artwork::Image {
            width: 1,
            height: 1,
            rgba_base64: STANDARD.encode([0u8; 3]),
            pixel_to_mm: [1., 0., 0., 1., 0., 0.],
        }],
        text_glyphs: 0,
        invisible_text_glyphs: 0,
        issues: vec![],
    };
    assert!(convert(
        wire::Frame::Report {
            version: wire::VERSION,
            source_sha256: hash.clone(),
            decoded_pixels: 1,
            pages: vec![page]
        },
        &hash,
        &cancel
    )
    .is_err());
}
#[cfg(unix)]
fn stalled_worker(completed: Option<usize>) -> (tempfile::TempDir, PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let script = directory.path().join("worker");
    let pid = directory.path().join("pid");
    let quoted = pid.to_str().unwrap().replace('\'', "'\\''");
    let progress = completed
        .map(|completed| {
            let frame = serde_json::to_string(&wire::Frame::Progress {
                version: wire::VERSION,
                completed,
                total: 1,
            })
            .unwrap();
            format!("printf '%s\\n' '{frame}'\n")
        })
        .unwrap_or_default();
    std::fs::write(
        &script,
        format!("#!/bin/sh\necho $$ > '{quoted}'\n{progress}exec /bin/sleep 30\n"),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    (directory, script, pid)
}
#[cfg(unix)]
fn assert_reaped(pid: &std::path::Path) {
    let pid: u32 = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    let status = std::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(
        !status.success(),
        "PDF worker must be reaped before returning"
    );
}
#[cfg(unix)]
#[test]
fn deadline_kills_and_reaps_a_stalled_process_with_blocked_input() {
    let (_dir, script, pid) = stalled_worker(None);
    let cancel = AtomicBool::new(false);
    let start = std::time::Instant::now();
    let result = process::run(
        &script,
        vec![b' '; 256 * 1024],
        &cancel,
        |_, _| {},
        Duration::from_secs(1),
    );
    assert!(result.unwrap_err().contains("time limit"));
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_reaped(&pid);
}
#[cfg(unix)]
#[test]
fn cancellation_after_worker_start_kills_and_reaps_before_return() {
    let (_dir, script, pid) = stalled_worker(Some(0));
    let cancel = AtomicBool::new(false);
    let mut observed = Vec::new();
    let result = process::run(
        &script,
        vec![b' '; 256 * 1024],
        &cancel,
        |done, total| {
            observed.push((done, total));
            cancel.store(true, Ordering::Relaxed);
        },
        Duration::from_secs(5),
    );
    assert_eq!(observed, [(0, 1)]);
    assert_eq!(result.unwrap_err(), "PDF import cancelled");
    assert_reaped(&pid);
}

#[cfg(unix)]
#[test]
fn invalid_progress_reaps_the_worker_without_notifying_the_caller() {
    let (_dir, script, pid) = stalled_worker(Some(2));
    let cancel = AtomicBool::new(false);
    let result = process::run(
        &script,
        vec![b' '; 256 * 1024],
        &cancel,
        |_, _| panic!("Invalid progress reached the caller"),
        Duration::from_secs(5),
    );
    assert_eq!(
        result.unwrap_err(),
        "PDF worker progress identity is invalid"
    );
    assert_reaped(&pid);
}

#[test]
#[ignore = "Targeted operator fixture timing; requires the pinned worker"]
fn profile_operator_pdf_04() {
    let bytes = std::fs::read("evidence/import-573/operator-fixtures/04-pages.pdf").unwrap();
    let cancel = AtomicBool::new(false);
    let hash = format!("{:x}", Sha256::digest(&bytes));
    for run in 1..=3 {
        let started = std::time::Instant::now();
        let trusted = process::bundled_worker(&cancel).unwrap();
        let identity = started.elapsed();
        let frame = process::run(
            &trusted,
            bytes.clone(),
            &cancel,
            |_, _| {},
            Duration::from_secs(120),
        )
        .unwrap();
        let received = started.elapsed();
        let proposal = convert(frame, &hash, &cancel).unwrap();
        let converted = started.elapsed();
        assert_eq!(proposal.pages.len(), 2);
        assert_eq!(
            proposal
                .pages
                .iter()
                .map(|p| p.objects.len())
                .sum::<usize>(),
            817
        );
        let original = Document::default();
        let adopted = prepare_selected(&original, proposal, &cancel).unwrap();
        let adopted_at = started.elapsed();
        assert_eq!(adopted.document.objects.len(), 817);
        eprintln!("PDF04 run {run}: identity={identity:?} process_and_receive={:?} conversion_and_thumbnails={:?} adoption={:?} total={adopted_at:?}", received-identity, converted-received, adopted_at-converted);
    }
}

#[test]
#[ignore = "Requires the pinned protocol2 worker"]
fn nested_group_pdf_adoption_retains_tree_images_geometry_and_persistence() {
    let proposal = report(test_pdf::nested_groups());
    let before = Document::default();
    let cancel = AtomicBool::new(false);
    let paths = proposal.pages[0]
        .objects
        .iter()
        .map(|o| o.path())
        .collect::<Vec<_>>();
    let adopted = prepare_selected(&before, proposal, &cancel).unwrap();
    assert_eq!(adopted.document.groups.len(), 8);
    assert_eq!(adopted.document.objects.len(), 6);
    assert_eq!(
        adopted
            .document
            .groups
            .iter()
            .map(|g| adopted.document.group_depth(g.id).unwrap())
            .max(),
        Some(5)
    );
    assert_eq!(
        adopted
            .document
            .groups
            .iter()
            .filter(|g| g.parent_id.is_none())
            .count(),
        1
    );
    for (object, path) in adopted.document.objects.iter().zip(&paths) {
        assert_eq!(&object.path(), path);
        assert!(!object.processing_assigned);
        assert!(!object
            .imported_source
            .as_ref()
            .unwrap()
            .group_ids
            .is_empty());
    }
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("nested.spark");
    adopted.document.save(&file).unwrap();
    assert_eq!(Document::load(&file).unwrap(), adopted.document);
    let separated = crate::commands::propose(
        &adopted.document,
        &adopted.selection,
        crate::commands::ArtworkCommand::Ungroup,
    )
    .unwrap()
    .document;
    assert_eq!(separated.groups.len(), 7);
    assert_eq!(separated.objects, adopted.document.objects);
    assert!(before.objects.is_empty());
    assert!(before.groups.is_empty());
}
