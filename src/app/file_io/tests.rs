//! Integration coverage for import paths, workers and publication.
use super::{preparation::prepare_import, *};
use std::path::Path;
fn temp(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "sparkline-import-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ))
}
#[test]
fn drop_without_mouse_release_restores_toolbar_and_rail_tooltips_577() {
    fn text_shapes(shape: &egui::Shape, all: &mut String) {
        match shape {
            egui::Shape::Text(t) => {
                all.push_str(&t.galley.job.text);
                all.push('\n');
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    text_shapes(shape, all);
                }
            }
            _ => {}
        }
    }
    let folder = tempfile::tempdir().unwrap();
    let paths = [folder.path().join("a.svg"), folder.path().join("b.svg")];
    for path in &paths {
        std::fs::write(path, br#"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20"><rect width="40" height="20"/></svg>"#).unwrap();
    }
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    localization::set_locale(&ctx, localization::UiLocale::Italian);
    let mut time = 0.;
    let mut frame = |app: &mut Studio, events, dropped_files, draw| {
        time += 1. / 60.;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                time: Some(time),
                events,
                dropped_files,
                ..Default::default()
            },
            |ctx| {
                app.dropped_artwork(ctx);
                if draw {
                    app.workspace(ctx);
                    app.poll_file_import(ctx);
                    app.import_progress_modal(ctx);
                }
            },
        );
        let mut all = String::new();
        for shape in &output.shapes {
            text_shapes(&shape.shape, &mut all);
        }
        all
    };
    let start = egui::pos2(500., 250.);
    frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(start),
            egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
        vec![],
        false,
    );
    frame(
        &mut app,
        vec![
            egui::Event::PointerMoved(start + egui::vec2(100., 50.)),
            egui::Event::PointerGone,
        ],
        vec![],
        false,
    );
    assert!(ctx.input(|i| i.pointer.any_down()));
    ctx.set_dragged_id(egui::Id::new("external-file-drag"));
    frame(
        &mut app,
        vec![],
        paths
            .iter()
            .map(|p| egui::DroppedFile {
                path: Some(p.clone()),
                ..Default::default()
            })
            .collect(),
        true,
    );
    for _ in 0..300 {
        frame(&mut app, vec![], vec![], true);
        if app.import_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.import_job.is_none());
    let review = app.import_review.take().expect("SVG color review");
    app.start_import_finalization(review.prepared, |prepared, cancel| {
        svg_colors::apply_colors(prepared, cancel, &Default::default())
    });
    for _ in 0..300 {
        frame(&mut app, vec![], vec![], true);
        if app.import_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc.objects.len(), 2);
    for (icon, key) in [
        ("group", "arrange.group"),
        ("ungroup", "arrange.ungroup"),
        ("rectangle", "rail.group.shapes"),
    ] {
        let point = ctx
            .data_mut(|d| d.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", icon))))
            .unwrap()
            .0
            .center();
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(point)],
            vec![],
            true,
        );
        let mut visible = String::new();
        for _ in 0..90 {
            visible = frame(&mut app, vec![], vec![], true);
        }
        assert!(
            visible.contains(&localization::text(&ctx, key)),
            "{icon} tooltip missing after drop without release; pointer_down={}, dragged={:?}",
            ctx.input(|i| i.pointer.any_down()),
            ctx.dragged_id()
        );
    }
    assert!(!ctx.input(|i| i.pointer.any_down()));
    assert!(ctx.dragged_id().is_none());
    assert_eq!(app.history.undo.len(), 1);
}
#[test]
fn dropped_svg_batch_is_atomic_selected_and_one_undo() {
    let dir = temp("drop");
    std::fs::create_dir_all(&dir).unwrap();
    let paths = vec![dir.join("first.svg"), dir.join("second.SVG")];
    for path in &paths {
        std::fs::write(path, br##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20"><g id="tile"><g id="engrave"><rect width="40" height="20"/></g><g id="cut"><path d="M2 2H38" fill="none" stroke="#ff0000"/></g></g></svg>"##).unwrap();
    }
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let before = studio.doc.clone();
    let input = egui::RawInput {
        dropped_files: paths
            .iter()
            .map(|path| egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| studio.dropped_artwork(ctx));
    for _ in 0..2000 {
        let _ = ctx.run(Default::default(), |ctx| studio.poll_file_import(ctx));
        if studio.import_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(studio.import_job.is_none());
    assert_eq!(studio.doc, before);
    studio.preferences.display.language = crate::preferences::LanguagePreference::English;
    svg_review::confirm_test_mapping(&mut studio);
    for _ in 0..2000 {
        let _ = ctx.run(Default::default(), |ctx| studio.poll_file_import(ctx));
        if studio.import_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(studio.import_job.is_none());
    assert_eq!(studio.doc.objects.len(), before.objects.len() + 4);
    // Each file has its own Page, sized as the file; the first one is shown.
    assert_eq!(studio.selected_ids().len(), 2);
    assert_eq!(studio.doc.pages.len(), before.pages.len() + 1);
    assert_eq!(studio.doc.jobs.len(), before.jobs.len());
    assert_eq!(studio.doc.page_size(), [40., 20.]);
    let last = studio.doc.pages.last().unwrap();
    assert_eq!((last.name.as_str(), last.size), ("second", [40., 20.]));
    assert_eq!(studio.doc.active_objects().count(), 2);
    assert_eq!(
        studio.notice,
        "Imported vector paths 4 · Assigned to processing 2 · unassigned 2"
    );
    let single = prepare_import(
        before.clone(),
        &paths[0],
        true,
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    )
    .unwrap();
    for object in &studio.doc.objects {
        assert_eq!(object.size, single.document.objects[0].size);
        assert_eq!(object.processing_assigned, object.color == [255, 0, 0]);
        if object.processing_assigned {
            assert_eq!(
                studio.doc.layer(object.layer_id).unwrap().palette_key,
                Some(crate::palette::PaletteKey::Red)
            );
        }
        assert!((object.size[0] - 40.).abs() < 0.00001);
        assert!((object.size[1] - 20.).abs() < 0.00001);
    }
    // The groups of each file, without one around the whole file: the file
    // has a Page of its own.
    assert_eq!(studio.doc.groups.len(), 6);
    for (groups, objects) in studio
        .doc
        .groups
        .chunks_exact(3)
        .zip(studio.doc.objects.chunks_exact(2))
    {
        let [tile, engrave, cut] = groups else {
            unreachable!()
        };
        assert_eq!(tile.name, "tile");
        assert_eq!(tile.parent_id, None);
        assert_eq!(tile.member_ids, [objects[0].id, objects[1].id]);
        assert_eq!(engrave.parent_id, Some(tile.id));
        assert_eq!(engrave.member_ids, [objects[0].id]);
        assert_eq!(cut.parent_id, Some(tile.id));
        assert_eq!(cut.member_ids, [objects[1].id]);
    }
    let after = studio.doc.clone();
    studio.undo_action();
    assert_eq!(studio.doc, before);
    studio.redo_action();
    assert_eq!(studio.doc, after);
    std::fs::write(&paths[1], b"invalid SVG").unwrap();
    assert!(prepare_import_batch(
        before.clone(),
        &paths
            .iter()
            .cloned()
            .map(|path| (path, true))
            .collect::<Vec<_>>(),
        &AtomicBool::new(false),
        &AtomicU8::new(0)
    )
    .is_err());
    assert!(prepare_import_batch(
        before,
        &paths
            .iter()
            .cloned()
            .map(|path| (path, true))
            .collect::<Vec<_>>(),
        &AtomicBool::new(true),
        &AtomicU8::new(0)
    )
    .is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn dropped_png_and_jpeg_keep_pixels_proportions_and_share_one_commit() {
    let dir = temp("raster-drop");
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("transparent.PNG");
    let jpg = dir.join("photo.jpg");
    image::save_buffer_with_format(
        &png,
        &[255, 0, 0, 128, 0, 255, 0, 255],
        2,
        1,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .unwrap();
    image::save_buffer_with_format(
        &jpg,
        &[120, 80, 40, 20, 60, 100],
        1,
        2,
        image::ColorType::Rgb8,
        image::ImageFormat::Jpeg,
    )
    .unwrap();
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let before = studio.doc.clone();
    let input = egui::RawInput {
        dropped_files: [&png, &jpg]
            .into_iter()
            .map(|path| egui::DroppedFile {
                path: Some(path.clone()),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| studio.dropped_artwork(ctx));
    for _ in 0..2000 {
        studio.poll_file_import(&ctx);
        if studio.import_job.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(studio.import_job.is_none());
    assert_eq!(studio.doc.objects.len(), 2);
    assert_eq!(studio.selected_ids().len(), 2);
    assert_eq!(studio.doc.objects[0].size, [80., 40.]);
    assert_eq!(studio.doc.objects[1].size, [80., 160.]);
    for (object, path) in studio.doc.objects.iter().zip([&png, &jpg]) {
        let expected = image::open(path).unwrap().to_rgba8();
        let Geometry::Image {
            width,
            height,
            rgba,
        } = &object.geometry
        else {
            panic!("expected raster");
        };
        assert_eq!((*width, *height), expected.dimensions());
        assert_eq!(rgba.as_ref(), expected.as_raw());
        assert!(!object.processing_assigned);
    }
    let svg = dir.join("mixed.svg");
    std::fs::write(&svg, br#"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm" viewBox="0 0 20 20"><rect width="20" height="20"/><image href="https://invalid.example/image.png" width="10" height="10"/></svg>"#).unwrap();
    let mixed = prepare_import_batch(
        before.clone(),
        &[(svg, true), (png.clone(), false)],
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    )
    .unwrap();
    assert_eq!(mixed.selection.len(), 2);
    assert_eq!(mixed.raster_count, 1);
    assert!(matches!(
        mixed.notice,
        ImportNotice::Artwork {
            vectors: 1,
            images: 1
        }
    ));
    let after = studio.doc.clone();
    studio.undo_action();
    assert_eq!(studio.doc, before);
    studio.redo_action();
    assert_eq!(studio.doc, after);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unsupported_or_blocked_drop_does_not_mutate_or_start_worker() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    studio.preferences.display.language = crate::preferences::LanguagePreference::English;
    let before = studio.doc.clone();
    for paths in [
        vec![None],
        vec![Some(PathBuf::from("file.txt"))],
        vec![Some(PathBuf::from("file.eps"))],
        vec![Some(PathBuf::from("a.svg")); 33],
    ] {
        let input = egui::RawInput {
            dropped_files: paths
                .into_iter()
                .map(|path| egui::DroppedFile {
                    path,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| studio.dropped_artwork(ctx));
        assert!(studio.import_job.is_none());
        assert_eq!(studio.doc, before);
        assert!(!studio.notice.is_empty());
    }
    studio.about_open = true;
    let input = egui::RawInput {
        dropped_files: vec![egui::DroppedFile {
            path: Some(PathBuf::from("file.svg")),
            ..Default::default()
        }],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| studio.dropped_artwork(ctx));
    assert!(studio.import_job.is_none());
    assert_eq!(studio.doc, before);
    assert_eq!(
        studio.notice,
        "Files not imported: 1. Finish the current operation, then drop them again."
    );
}

#[test]
fn svg_worker_keeps_styles_unassigned_and_requests_explicit_raster_consent() {
    let file = temp("mixed.svg");
    std::fs::write(&file, br##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="40mm" viewBox="0 0 80 40"><g id="group"><rect id="shape" x="10" y="10" width="20" height="10" fill="#ff0000"/></g><image href="https://invalid.example/private.png" width="20" height="20"/></svg>"##).unwrap();
    let document = Document::default();
    let before = document.clone();
    let prepared = prepare_import(
        document.clone(),
        &file,
        true,
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    )
    .unwrap();
    assert_eq!(prepared.raster_count, 1);
    assert_eq!(prepared.selection.len(), 1);
    assert_eq!(prepared.document.layers, before.layers);
    assert!(!prepared.document.objects[0].processing_assigned);
    assert_eq!(prepared.document.objects[0].fill, Some([255, 0, 0]));
    assert_eq!(document, before);
    std::fs::remove_file(file).unwrap();
}
#[test]
fn raster_above_prototype_limit_keeps_every_original_pixel_and_no_recipe() {
    let file = temp("large.png");
    let pixels = vec![70; 2100 * 2100 * 4];
    image::save_buffer_with_format(
        &file,
        &pixels,
        2100,
        2100,
        image::ColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .unwrap();
    let before = Document::default();
    let prepared = prepare_import(
        before.clone(),
        &file,
        false,
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    )
    .unwrap();
    let object = &prepared.document.objects[0];
    match &object.geometry {
        Geometry::Image {
            width,
            height,
            rgba,
        } => {
            assert_eq!((*width, *height), (2100, 2100));
            assert_eq!(rgba.as_ref(), &pixels);
        }
        _ => panic!("expected original raster"),
    }
    assert_eq!(object.size, [80., 80.]);
    assert!(!object.processing_assigned);
    assert_eq!(prepared.document.layers, before.layers);
    std::fs::remove_file(file).unwrap();
}
#[test]
fn stale_import_result_cannot_replace_a_newer_document() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let mut draft = studio.doc.clone();
    draft.add("Old import", Geometry::Rectangle, [10., 10.], [10., 10.]);
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(PreparedImport {
        document: draft,
        selection: vec![0],
        notice: ImportNotice::Image,
        raster_count: 0,
        changes: Default::default(),
        fonts: Default::default(),
        pdfs: Vec::new(),
        svg_colors: Vec::new(),
        own_pages: Default::default(),
    }))
    .unwrap();
    studio.import_job = Some(FileImportJob {
        revision: studio.revision,
        cancel: Arc::new(AtomicBool::new(false)),
        stage: Arc::new(AtomicU8::new(2)),
        progress: Arc::new(ImportProgress::new(&[])),
        rx,
    });
    studio.revision += 1;
    let before = studio.doc.clone();
    studio.poll_file_import(&ctx);
    assert_eq!(studio.doc, before);
    assert!(studio.history.undo.is_empty());
    assert!(studio.import_review.is_none());
    assert_eq!(
        studio.notice,
        localization::text_for(
            localization::locale_for_preference(studio.preferences.display.language),
            "journey.import.stale"
        )
    );
}

#[test]
fn disconnected_import_worker_has_bilingual_recovery_without_publication() {
    for (language, expected) in [
        (
            crate::preferences::LanguagePreference::English,
            "Artwork import stopped before completion",
        ),
        (
            crate::preferences::LanguagePreference::Italian,
            "L’importazione dell’elemento si è interrotta prima del completamento",
        ),
    ] {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        studio.preferences.display.language = language;
        let (tx, rx) = mpsc::channel();
        drop(tx);
        studio.import_job = Some(FileImportJob {
            revision: studio.revision,
            cancel: Arc::new(AtomicBool::new(false)),
            stage: Arc::new(AtomicU8::new(0)),
            progress: Arc::new(ImportProgress::new(&[])),
            rx,
        });
        let before = studio.doc.clone();

        studio.poll_file_import(&context);

        assert_eq!(studio.notice, expected);
        assert!(studio.has_notice_details());
        assert_eq!(studio.doc, before);
        assert!(studio.import_job.is_none());
        assert!(studio.import_review.is_none());
        assert!(studio.history.undo.is_empty());
    }
}
#[test]
fn refused_import_stays_on_screen_with_advice_and_exact_detail() {
    let context = egui::Context::default();
    let mut studio = Studio::initialize(&context, false, None);
    let (tx, rx) = mpsc::channel();
    tx.send(Err("SVG transparency is not supported yet".into()))
        .unwrap();
    studio.import_job = Some(FileImportJob {
        revision: studio.revision,
        cancel: Arc::new(AtomicBool::new(false)),
        stage: Arc::new(AtomicU8::new(0)),
        progress: Arc::new(ImportProgress::new(&[])),
        rx,
    });
    let before = studio.doc.clone();
    for _ in 0..4 {
        let _ = context.run(Default::default(), |ctx| studio.poll_file_import(ctx));
    }
    assert_eq!(
        studio.import_failure.as_deref(),
        Some("SVG transparency is not supported yet")
    );
    assert_eq!(
        failure_help("SVG transparency is not supported yet"),
        "journey.import.help_effect"
    );
    assert_eq!(failure_help("unknown"), "journey.import.failed_help");
    assert_eq!(studio.doc, before);
    assert!(studio.history.undo.is_empty());
}

#[test]
fn svg_text_arrives_as_editable_text_through_the_file_reader() {
    let path = std::env::temp_dir().join(format!("sparkline-svg-text-{}.svg", std::process::id()));
    std::fs::write(
        &path,
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="20mm" height="20mm" viewBox="0 0 20 20"><path fill="none" stroke="#000000" style="stroke-opacity:1;stroke-dasharray:none" d="M1 1H19V19"/><text x="1" y="10">A</text></svg>"##,
    )
    .unwrap();
    let prepared = prepare_import(
        Document::default(),
        &path,
        true,
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    );
    std::fs::remove_file(path).unwrap();
    let prepared = prepared.unwrap();
    assert_eq!(prepared.selection.len(), 2);
    assert_eq!(prepared.changes.omitted_texts, 0);
    assert!(prepared.changes.missing_fonts.is_empty());
    assert!(prepared.document.objects.iter().any(|object| matches!(
        object.content_source,
        Some(crate::document::ContentSource::Text(_))
    )));
}

#[cfg(target_os = "macos")]
#[test]
fn a_chosen_replacement_resets_the_text_in_place_or_returns_to_the_review() {
    use kurbo::Shape;
    let path = std::env::temp_dir().join(format!("sparkline-svg-font-{}.svg", std::process::id()));
    std::fs::write(
        &path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="80mm" height="40mm" viewBox="0 0 80 40"><path fill="none" stroke="#000000" d="M0 0H80V40"/><text x="40" y="15" font-size="8" text-anchor="middle" font-family="No Such Face 0c1d">Nucleo</text><text x="10" y="30" font-size="8" font-family="Other Missing 0c1d">Ж</text></svg>"##,
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let prepare = || {
        prepare_import_batch(
            Document::default(),
            &[(path.clone(), true)],
            &cancel,
            &AtomicU8::new(0),
        )
        .unwrap()
    };
    let mut prepared = prepare();
    assert_eq!(prepared.changes.missing_fonts.len(), 2);
    assert_eq!(prepared.fonts.substitutions.len(), 2);
    assert!(prepared
        .fonts
        .families
        .iter()
        .any(|f| f == "Snell Roundhand"));
    let find = |document: &Document, wanted: &str| {
        document
            .objects
            .iter()
            .find_map(|object| match &object.content_source {
                Some(crate::document::ContentSource::Text(text)) if text.content == wanted => {
                    Some((text.font_family.clone(), object.path().bounding_box()))
                }
                _ => None,
            })
            .unwrap()
    };
    let (family, before) = find(&prepared.document, "Nucleo");
    assert_eq!(family, "Roboto");
    prepared
        .fonts
        .chosen
        .insert("No Such Face 0c1d".into(), "Snell Roundhand".into());
    let applied = font_choice::apply_choices(prepared, &cancel).unwrap();
    assert!(applied.fonts.refused.is_none() && applied.fonts.chosen.is_empty());
    let (family, after) = find(&applied.document, "Nucleo");
    assert_eq!(family, "Snell Roundhand");
    // Still centered on the same point and standing on the same baseline.
    assert!(
        (after.center().x - before.center().x).abs() < 1.5,
        "{after:?} {before:?}"
    );
    assert!((after.y1 - before.y1).abs() < 1.0);
    assert_eq!(find(&applied.document, "Ж").0, "Roboto");

    // A face without the letter changes nothing and says which text.
    let mut prepared = prepare();
    let untouched = prepared.document.clone();
    prepared
        .fonts
        .chosen
        .insert("Other Missing 0c1d".into(), "Zapf Dingbats".into());
    let refused = font_choice::apply_choices(prepared, &cancel).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(
        refused.fonts.refused,
        Some(("Zapf Dingbats".into(), "Ж".into()))
    );
    assert!(refused.fonts.chosen.is_empty());
    assert_eq!(refused.document, untouched);
    assert!(refused.changes.needs_review() && !refused.svg_colors.is_empty());
}

#[test]
fn review_menu_chooses_a_replacement_and_escape_closes_only_the_open_list() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let mut fonts = font_choice::FontChoice::default();
    fonts.families = vec!["Alpha Face".into()];
    studio.import_review = Some(ImportReview {
        revision: studio.revision,
        prepared: PreparedImport {
            document: studio.doc.clone(),
            selection: vec![],
            notice: ImportNotice::Vectors(0),
            raster_count: 0,
            changes: crate::svg_io::SvgChanges {
                missing_fonts: vec![crate::svg_io::MissingFont {
                    family: "Gone".into(),
                    texts: vec!["Nucleo".into()],
                }],
                ..Default::default()
            },
            fonts,
            pdfs: Vec::new(),
            svg_colors: Vec::new(),
            own_pages: Default::default(),
        },
        pdf_preview: (0, 0),
        pdf_texture: None,
        rejected_drop: None,
    });
    let before = studio.doc.clone();
    let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 900.),
                )),
                events,
                ..Default::default()
            },
            |ctx| studio.poll_file_import(ctx),
        )
    };
    let find = |output: &egui::FullOutput, wanted: &str| {
        output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if text.galley.text() == wanted => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .next_back()
    };
    let press = |at: egui::Pos2| {
        [true, false].map(|pressed| {
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        })
    };
    let click = |studio: &mut Studio, at| {
        for events in press(at) {
            frame(studio, events);
        }
        for _ in 0..3 {
            frame(studio, vec![]);
        }
        frame(studio, vec![])
    };
    for _ in 0..3 {
        frame(&mut studio, vec![]);
    }
    let output = frame(&mut studio, vec![]);
    let menu = find(&output, "Roboto").expect("the bundled face is chosen");
    let output = click(&mut studio, menu);
    // Escape closes the list and keeps the review.
    assert!(find(&output, "Alpha Face").is_some());
    frame(
        &mut studio,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(&mut studio, vec![]);
    assert!(studio.import_review.is_some());
    let output = click(&mut studio, menu);
    let item = find(&output, "Alpha Face").expect("the list offers installed faces");
    click(&mut studio, item);
    let review = studio.import_review.as_ref().expect("review stays open");
    assert_eq!(
        review.prepared.fonts.chosen.get("Gone").map(String::as_str),
        Some("Alpha Face")
    );
    assert_eq!(studio.doc, before);
}

#[test]
fn pre_cancelled_import_never_reads_or_adopts() {
    assert!(prepare_import(
        Document::default(),
        Path::new("nonexistent-test-fixture"),
        false,
        &AtomicBool::new(true),
        &AtomicU8::new(0)
    )
    .unwrap_err()
    .contains("cancelled"));
}

#[test]
fn quality869_escape_precedes_a_result_ready_in_the_same_frame() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let mut draft = studio.doc.clone();
    draft.add("Old import", Geometry::Rectangle, [10., 10.], [10., 10.]);
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(PreparedImport {
        document: draft,
        selection: vec![0],
        notice: ImportNotice::Image,
        raster_count: 0,
        changes: Default::default(),
        fonts: Default::default(),
        pdfs: Vec::new(),
        svg_colors: Vec::new(),
        own_pages: Default::default(),
    }))
    .unwrap();
    studio.import_job = Some(FileImportJob {
        revision: studio.revision,
        cancel: Arc::new(AtomicBool::new(false)),
        stage: Arc::new(AtomicU8::new(2)),
        progress: Arc::new(ImportProgress::new(&[])),
        rx,
    });

    let before = studio.doc.clone();
    let raw = egui::RawInput {
        events: vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        ..Default::default()
    };
    let _ = ctx.run(raw, |ctx| studio.poll_file_import(ctx));
    assert_eq!(studio.doc, before);
    assert!(studio.history.undo.is_empty() && studio.import_review.is_none());
}
