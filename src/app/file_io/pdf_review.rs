//! Explicit PDF page choices; the final native document is assembled off the UI thread.
use super::*;
impl Studio {
    pub(super) fn pdf_import_review(&mut self, ctx: &egui::Context, mut review: ImportReview) {
        let mut decision = None;
        let title = localization::text(ctx, "pdf_import.title");
        let response = crate::app::form_controls::named_dialog(
            ctx,
            egui::Id::new("pdf-pages-review"),
            &title,
            |ui| {
                ui.set_width(680.);
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                ui.heading(&title);
                review.show_rejected_drop(ui);
                ui.label(localization::text(ctx, "pdf_import.help"));
                ui.label(localization::text(ctx, "pdf_import.group_help"));
                pdf_review_body(ui, ctx, &mut review);
                review.show_changes(ui);
                if review.prepared.raster_count > 0 {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        localization::counted(
                            ctx,
                            "pdf_import.svg_omissions",
                            review.prepared.raster_count,
                        ),
                    );
                }
                let count = review
                    .prepared
                    .pdfs
                    .iter()
                    .flat_map(|f| &f.proposal.pages)
                    .filter(|p| p.selected && p.issues.is_empty())
                    .count();
                ui.horizontal(|ui| {
                    if ui.button(localization::text(ctx, "cancel")).clicked() {
                        decision = Some(false);
                    }
                    if ui
                        .add_enabled(
                            count > 0 || !review.prepared.selection.is_empty(),
                            egui::Button::new(localization::text_with(
                                ctx,
                                match (count, review.prepared.selection.is_empty()) {
                                    (0, false) => "pdf_import.apply_other",
                                    (1, true) => "pdf_import.apply_one",
                                    (1, false) => "pdf_import.apply_mixed_one",
                                    (_, true) => "pdf_import.apply",
                                    (_, false) => "pdf_import.apply_mixed",
                                },
                                &[("count", count.to_string())],
                            )),
                        )
                        .clicked()
                    {
                        decision = Some(true);
                    }
                });
            },
        );
        if response.should_close() || ctx.input(|i| i.key_pressed(Key::Escape)) {
            decision = Some(false);
        }
        match decision {
            Some(true) => self.confirm_import(review.prepared, finalize_pdf_import),
            Some(false) => self.notice = self.notice_text("journey.import.review_cancelled"),
            None => self.import_review = Some(review),
        }
    }
}
fn pdf_review_body(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    review: &mut ImportReview,
) -> egui::Response {
    let width = ui.available_width();
    let list_width = (width - 216.).max(240.);
    ui.allocate_ui_with_layout(
        Vec2::new(width, 330.),
        egui::Layout::left_to_right(egui::Align::Min),
        |ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(list_width, 330.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(list_width);
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                    egui::ScrollArea::vertical()
                        .id_salt("pdf-page-list")
                        .max_height(330.)
                        .auto_shrink([false, false])
                        .show(ui, |ui| pdf_review_pages(ui, ctx, review));
                },
            );
            ui.separator();
            ui.allocate_ui_with_layout(
                Vec2::new(192., 330.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(192.);
                    pdf_review_thumbnail(ui, ctx, review);
                },
            );
        },
    )
    .response
}

fn pdf_page_summary(ctx: &egui::Context, page: &crate::pdf_io::Page) -> String {
    let (vectors, images) = page.counts();
    let size = page
        .size_mm
        .map(|[w, h]| format!("{w:.2} × {h:.2} mm"))
        .unwrap_or_else(|| "—".into());
    let count_label = |count: usize, singular, plural| {
        localization::text_with(
            ctx,
            if count == 1 { singular } else { plural },
            &[("count", count.to_string())],
        )
    };
    localization::text_with(
        ctx,
        "pdf_import.page",
        &[
            ("page", (page.index + 1).to_string()),
            ("size", size),
            (
                "vectors",
                count_label(vectors, "pdf_import.vector_one", "pdf_import.vectors"),
            ),
            (
                "images",
                count_label(images, "pdf_import.image_one", "pdf_import.images"),
            ),
            (
                "glyphs",
                count_label(
                    page.text_glyphs,
                    "pdf_import.glyph_one",
                    "pdf_import.glyphs",
                ),
            ),
        ],
    )
}

fn pdf_review_pages(ui: &mut egui::Ui, ctx: &egui::Context, review: &mut ImportReview) {
    for (file_index, file) in review.prepared.pdfs.iter_mut().enumerate() {
        ui.strong(&file.name);
        for (page_index, page) in file.proposal.pages.iter_mut().enumerate() {
            let label = pdf_page_summary(ctx, page);
            let (include, preview) = ui
                .horizontal_top(|ui| {
                    let include = ui.add_enabled(
                        page.issues.is_empty(),
                        egui::Checkbox::without_text(&mut page.selected),
                    );
                    let preview =
                        ui.selectable_label(review.pdf_preview == (file_index, page_index), &label);
                    if preview.clicked() {
                        review.pdf_preview = (file_index, page_index);
                        review.pdf_texture = None;
                    }
                    (include, preview)
                })
                .inner;
            let source = [
                ("page", (page.index + 1).to_string()),
                ("file_index", (file_index + 1).to_string()),
                ("summary", label),
                ("file", file.name.clone()),
            ];
            let include_name = localization::text_with(ctx, "pdf_import.include_page", &source);
            let preview_name = localization::text_with(ctx, "pdf_import.preview_page", &source);
            let mut description = String::new();
            for issue in &page.issues {
                let summary = localization::text(ctx, pdf_issue_key(issue));
                ui.colored_label(ui.visuals().error_fg_color, &summary)
                    .on_hover_text(issue);
                description.push_str(&summary);
                description.push(' ');
            }
            ctx.accesskit_node_builder(include.id, |node| node.set_label(include_name));
            ctx.accesskit_node_builder(preview.id, |node| {
                node.set_label(preview_name);
                if !description.is_empty() {
                    node.set_description(description.trim_end());
                }
            });
            if page.invisible_text_glyphs > 0 {
                ui.small(localization::text_with(
                    ctx,
                    if page.invisible_text_glyphs == 1 {
                        "pdf_import.invisible_text_one"
                    } else {
                        "pdf_import.invisible_text"
                    },
                    &[("count", page.invisible_text_glyphs.to_string())],
                ));
            }
        }
        ui.separator();
    }
}

fn pdf_review_thumbnail(ui: &mut egui::Ui, ctx: &egui::Context, review: &mut ImportReview) {
    let (file_index, page_index) = review.pdf_preview;
    let Some(file) = review.prepared.pdfs.get(file_index) else {
        return;
    };
    let Some(page) = file.proposal.pages.get(page_index) else {
        return;
    };
    let source = [
        ("page", (page.index + 1).to_string()),
        ("file_index", (file_index + 1).to_string()),
        ("file", file.name.clone()),
    ];
    let Some(bytes) = &page.thumbnail else {
        ui.label(localization::text_with(
            ctx,
            "pdf_import.no_preview",
            &source,
        ));
        return;
    };
    if review
        .pdf_texture
        .as_ref()
        .is_none_or(|(f, p, _)| (*f, *p) != (file_index, page_index))
    {
        let texture = ctx.load_texture(
            "pdf-page-review",
            egui::ColorImage::from_rgba_unmultiplied([192, 192], bytes),
            egui::TextureOptions::LINEAR,
        );
        review.pdf_texture = Some((file_index, page_index, texture));
    }
    if let Some((_, _, texture)) = &review.pdf_texture {
        let label = localization::text_with(ctx, "pdf_import.thumbnail", &source);
        egui::Frame::new()
            .fill(egui::Color32::WHITE)
            .show(ui, |ui| {
                ui.add(egui::Image::new((texture.id(), Vec2::splat(192.))).alt_text(label));
            });
    }
}

pub(super) fn finalize_pdf_import(
    mut prepared: PreparedImport,
    cancel: &AtomicBool,
) -> Result<PreparedImport, String> {
    let (mut vectors, mut images) = match prepared.notice {
        ImportNotice::Vectors(n) => (n, 0),
        ImportNotice::Image => (0, 1),
        ImportNotice::Artwork { vectors, images }
        | ImportNotice::Pdf {
            vectors, images, ..
        } => (vectors, images),
    };
    let (mut pages, mut glyphs) = (0, 0);
    let mut first = None;
    for file in std::mem::take(&mut prepared.pdfs) {
        check_cancel(cancel)?;
        let center = match file.landing {
            Landing::Standard => None,
            Landing::ActivePage(point) => {
                Some(point.unwrap_or_else(|| prepared.document.page_size().map(|d| d * 0.5)))
            }
        };
        let adopted =
            crate::pdf_io::prepare_selected_at(&prepared.document, file.proposal, cancel, center)?;
        if adopted.pages > 0 {
            first.get_or_insert(adopted.document.active_page);
        }
        pages += adopted.pages;
        glyphs += adopted.glyphs;
        vectors += adopted.vectors;
        images += adopted.images;
        prepared.document = adopted.document;
        prepared.selection.extend(adopted.selection);
    }
    if let Some(first) = first {
        prepared.document.set_active_page(first)?;
    }
    prepared.raster_count = 0;
    prepared.changes = Default::default();
    prepared.notice = ImportNotice::Pdf {
        pages,
        vectors,
        images,
        glyphs,
    };
    check_cancel(cancel)?;
    prepared.document.validate()?;
    Ok(prepared)
}

fn pdf_issue_key(issue: &str) -> &'static str {
    let value = issue.to_ascii_lowercase();
    if value.contains("font") || value.contains("glyph") || value.contains("type3") {
        "pdf_import.issue_font"
    } else if value.contains("clip") {
        "pdf_import.issue_clip"
    } else if value.contains("color") || value.contains("cmyk") || value.contains("profile") {
        "pdf_import.issue_color"
    } else if value.contains("stroke") || value.contains("hairline") {
        "pdf_import.issue_stroke"
    } else if value.contains("limit") || value.contains("budget") || value.contains("exceed") {
        "pdf_import.issue_limit"
    } else if [
        "opacity",
        "transparency",
        "gradient",
        "pattern",
        "mask",
        "blend",
        "annotation",
    ]
    .iter()
    .any(|word| value.contains(word))
    {
        "pdf_import.issue_effect"
    } else if [
        "invalid",
        "malformed",
        "missing",
        "unresolved",
        "truncated",
        "unbalanced",
    ]
    .iter()
    .any(|word| value.contains(word))
    {
        "pdf_import.issue_invalid"
    } else {
        "pdf_import.issue_other"
    }
}

#[cfg(test)]
use crate::pdf_io::test_pdf;
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "Requires the pinned PDF worker; exercises the actual import modal lifecycle"]
    fn tooltips_return_after_pdf_loading_review_and_adoption_577() {
        fn text_shapes(shape: &egui::Shape, all: &mut String, apply: &mut Option<Pos2>) {
            match shape {
                egui::Shape::Text(t) => {
                    all.push_str(&t.galley.job.text);
                    all.push('\n');
                    if t.galley.job.text == "Importa 1 pagina selezionata" {
                        *apply = Some(t.pos + t.galley.size() * 0.5);
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        text_shapes(shape, all, apply);
                    }
                }
                _ => {}
            }
        }
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("nested.pdf");
        std::fs::write(&file, test_pdf::nested_groups()).unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        localization::set_locale(&ctx, localization::UiLocale::Italian);
        let prepared = prepare_import_batch(
            app.doc.clone(),
            &[(file, false)],
            &AtomicBool::new(false),
            &AtomicU8::new(0),
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        app.import_job = Some(FileImportJob {
            revision: app.revision,
            cancel: Arc::new(AtomicBool::new(false)),
            stage: Arc::new(AtomicU8::new(3)),
            progress: Arc::new(ImportProgress::new(&[])),
            rx,
        });
        let mut clock = 0.;
        let mut frame = |app: &mut Studio, events: Vec<egui::Event>| {
            clock += 1. / 60.;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    time: Some(clock),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.poll_file_import(ctx);
                    app.workspace(ctx);
                    app.import_progress_modal(ctx);
                },
            );
            let mut all = String::new();
            let mut apply = None;
            for shape in &output.shapes {
                text_shapes(&shape.shape, &mut all, &mut apply);
            }
            (all, apply)
        };
        for _ in 0..5 {
            frame(&mut app, vec![]);
        }
        tx.send(Ok(prepared)).unwrap();
        let mut apply = None;
        for _ in 0..5 {
            apply = frame(&mut app, vec![]).1;
        }
        let point = apply.expect("PDF confirmation must be rendered");
        frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(point),
                egui::Event::PointerButton {
                    pos: point,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
            ],
        );
        frame(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        for _ in 0..300 {
            frame(&mut app, vec![]);
            if app.import_job.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(app.import_job.is_none() && app.import_review.is_none());
        assert_eq!(app.doc.objects.len(), 6);
        for (icon, key) in [
            ("group", "arrange.group"),
            ("ungroup", "arrange.ungroup"),
            ("rectangle", "rail.group.shapes"),
        ] {
            let point = ctx
                .data_mut(|d| {
                    d.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", icon)))
                })
                .unwrap()
                .0
                .center();
            frame(&mut app, vec![egui::Event::PointerMoved(point)]);
            let mut visible = String::new();
            for _ in 0..100 {
                visible = frame(&mut app, vec![]).0;
            }
            assert!(visible.contains(&localization::text(&ctx,key)),"tooltip missing after PDF import: {icon}; modal={:?}, popup={}, pointer_down={}; drawn={visible}",ctx.memory(|m|m.top_modal_layer()),ctx.memory(|m|m.any_popup_open()),ctx.input(|i|i.pointer.any_down()));
        }
    }
    #[test]
    fn page_review_keeps_many_long_rows_vertical_and_bounded_in_both_locales() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            localization::set_locale(&ctx, locale);
            let mut review = ImportReview {
                revision: 0,
                prepared: PreparedImport {
                    document: Document::default(),
                    selection: Vec::new(),
                    notice: ImportNotice::Vectors(0),
                    raster_count: 0,
                    changes: Default::default(),
                    fonts: Default::default(),
                    svg_colors: Vec::new(),
                    own_pages: Default::default(),
                    pdfs: vec![PdfFile {
                        landing: Landing::Standard,
                        name: "Long source document name with many pages and source details.pdf"
                            .repeat(3),
                        proposal: crate::pdf_io::Proposal {
                            source_sha256: "0".repeat(64),
                            pixels: 0,
                            pages: (0..64)
                                .map(|index| crate::pdf_io::Page {
                                    groups: Vec::new(),
                                    index,
                                    size_mm: Some([210., 297.]),
                                    objects: Vec::new(),
                                    text_glyphs: 123456,
                                    invisible_text_glyphs: 0,
                                    issues: Vec::new(),
                                    selected: true,
                                    thumbnail: None,
                                })
                                .collect(),
                        },
                    }],
                },
                pdf_preview: (0, 0),
                pdf_texture: None,
                rejected_drop: None,
            };
            for _ in 0..2 {
                let mut bounds = egui::Rect::NOTHING;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1280., 850.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            bounds = ui
                                .allocate_ui_with_layout(
                                    Vec2::new(680., 350.),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| pdf_review_body(ui, ctx, &mut review),
                                )
                                .inner
                                .rect;
                        });
                    },
                );
                assert!(
                    bounds.width() <= 700.,
                    "review body must not expand with page count: {bounds:?}"
                );
                assert!(
                    bounds.height() <= 350.,
                    "page list must scroll inside its body: {bounds:?}"
                );
                let positions: Vec<_> = output
                    .shapes
                    .iter()
                    .filter_map(|clipped| {
                        if let egui::epaint::Shape::Text(text) = &clipped.shape {
                            let label = text.galley.text();
                            if label.starts_with("Page 1 ·")
                                || label.starts_with("Page 2 ·")
                                || label.starts_with("Pagina 1 ·")
                                || label.starts_with("Pagina 2 ·")
                            {
                                return Some(text.pos);
                            }
                        }
                        None
                    })
                    .collect();
                assert_eq!(
                    positions.len(),
                    2,
                    "first two page choices must remain visible"
                );
                assert!(
                    positions[1].y > positions[0].y,
                    "page choices must be vertically ordered"
                );
                assert!(
                    (positions[1].x - positions[0].x).abs() < 1.,
                    "page choices share one column"
                );
            }
        }
    }

    #[test]
    #[ignore = "Requires the built pinned PDF worker"]
    fn mixed_drop_pdf_review_and_one_undo_keep_all_pages_and_pixels() {
        let directory = tempfile::tempdir().unwrap();
        let pdf = directory.path().join("mixed.pdf");
        let svg = directory.path().join("shape.svg");
        let png = directory.path().join("photo.png");
        let image=test_pdf::stream("/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8",&[255,0,0,0,255,0]);
        let bytes = test_pdf::fixture(
            "/CropBox [0 0 100 100]",
            "/XObject << /Im 5 0 R >>",
            "10 10 20 20 re f q 20 0 0 10 50 50 cm /Im Do Q",
            vec![image],
        );
        std::fs::write(&pdf, bytes).unwrap();
        std::fs::write(&svg,r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><path d="M1 1L9 1L9 9Z" fill="red"/></svg>"#).unwrap();
        image::save_buffer_with_format(
            &png,
            &[1, 2, 3, 255, 4, 5, 6, 128],
            2,
            1,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let original = studio.doc.clone();
        let cancel = AtomicBool::new(false);
        let mut pasted = prepare_import_batch_reporting(
            original.clone(),
            &[(png.clone(), false), (pdf.clone(), false)],
            &cancel,
            &AtomicU8::new(0),
            None,
            Landing::ActivePage(Some([30., 40.])),
        )
        .unwrap();
        pasted.pdfs[0].proposal.pages[0].selected = true;
        let pasted = finalize_pdf_import(pasted, &cancel).unwrap();
        assert_eq!(pasted.document.pages, original.pages);
        let export = crate::pdf_export::plan(
            &pasted.document,
            crate::pdf_export::Scope::Page,
            &[],
            &cancel,
        )
        .unwrap();
        assert_eq!(export.pages[0].ids.len(), 3);
        let mut proposal = prepare_import_batch(
            original.clone(),
            &[(svg, true), (png, false), (pdf, false)],
            &cancel,
            &AtomicU8::new(0),
        )
        .unwrap();
        assert_eq!(proposal.pdfs.len(), 1);
        assert_eq!(proposal.document.objects.len(), 2);
        assert_eq!(studio.doc, original);
        assert!(proposal.pdfs[0].proposal.pages[0].thumbnail.is_some());
        let chosen = proposal.pdfs[0].proposal.pages[0].objects[0].path();
        let bytes = match &proposal.pdfs[0].proposal.pages[0].objects[1].geometry {
            Geometry::Image { rgba, .. } => Arc::clone(rgba),
            _ => panic!(),
        };
        proposal.pdfs[0].proposal.pages[0].selected = true;
        let prepared = finalize_pdf_import(proposal, &cancel).unwrap();
        assert!(prepared.pdfs.is_empty());
        assert_eq!(prepared.document.objects.len(), 4);
        assert_eq!(prepared.document.pages.len(), 2);
        studio.preferences.display.language = crate::preferences::LanguagePreference::Italian;
        studio.adopt_import(prepared);
        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(studio.selected_ids().len(), 2);
        assert_eq!(
            studio.notice,
            "Importata 1 pagina PDF · vettori 2 · immagini 2 · caratteri in contorni 0 · Assegnati alla lavorazione 0 · senza assegnazione 4"
        );
        assert_eq!(studio.doc.objects[2].path(), chosen);
        let Geometry::Image { rgba, .. } = &studio.doc.objects[3].geometry else {
            panic!()
        };
        assert!(Arc::ptr_eq(&bytes, rgba));
        assert!(studio.doc.objects.iter().all(|o| !o.processing_assigned));
        let after = studio.doc.clone();
        studio.undo_action();
        assert_eq!(studio.doc, original);
        studio.redo_action();
        assert_eq!(studio.doc, after);
        let file = directory.path().join("import.spark");
        studio.doc.save(&file).unwrap();
        assert_eq!(Document::load(&file).unwrap(), after);
    }
    #[test]
    #[ignore = "Requires the pinned protocol2 PDF worker"]
    fn nested_group_pdf_review_commits_once_and_undo_redo_keeps_the_tree() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("nested.pdf");
        let bytes = test_pdf::nested_groups();
        std::fs::write(&file, &bytes).unwrap();
        if let Some(path) = std::env::var_os("SPARKLINE_NESTED_FIXTURE") {
            std::fs::write(path, &bytes).unwrap();
        }
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let before = studio.doc.clone();
        let cancel = AtomicBool::new(false);
        let prepared =
            prepare_import_batch(before.clone(), &[(file, false)], &cancel, &AtomicU8::new(0))
                .unwrap();
        let adopted = finalize_pdf_import(prepared, &cancel).unwrap();
        studio.adopt_import(adopted);
        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(studio.doc.groups.len(), 8);
        let after = studio.doc.clone();
        studio.undo_action();
        assert_eq!(studio.doc, before);
        studio.redo_action();
        assert_eq!(studio.doc, after);
        studio.select_hit(Some(studio.doc.objects[0].id), false);
        assert_eq!(studio.selected_ids().len(), 6);
        studio.group_scope = Some(studio.doc.groups[0].id);
        studio.select_single(None);
        studio.select_hit(Some(studio.doc.objects[0].id), false);
        assert_eq!(studio.selected_ids().len(), 6);
        let document = studio
            .doc
            .groups
            .iter()
            .find(|g| g.name == "PDF marked_content Document")
            .unwrap()
            .id;
        studio.group_scope = Some(document);
        studio.select_single(None);
        studio.select_hit(Some(studio.doc.objects[0].id), false);
        assert_eq!(studio.selected_ids().len(), 3);
        assert_eq!(
            studio.doc, after,
            "entering groups is not a document mutation"
        );
        let section = studio
            .doc
            .groups
            .iter()
            .find(|g| g.name == "PDF marked_content Section")
            .unwrap()
            .id;
        let leaf = studio.doc.objects[0].id;
        let snapshot =
            crate::artwork_clipboard::capture_in(&studio.doc, &[leaf], Some(section), &cancel)
                .unwrap();
        assert_eq!(
            snapshot.ids(),
            &[leaf],
            "copy inside a group must not expand to the page"
        );
        let root = after.groups[0].id;
        studio.group_scope = Some(root);
        studio.select_single(None);
        studio.select_hit(Some(studio.doc.objects[0].id), false);
        studio.apply_artwork(crate::commands::ArtworkCommand::Ungroup);
        assert!(studio.doc.groups.iter().any(|g| g.id == root));
        assert!(!studio.doc.groups.iter().any(|g| g.id == document));
        studio.undo_action();
        assert_eq!(studio.doc, after);
        studio.group_scope = Some(document);
        studio.select_single(None);
        studio.select_hit(Some(studio.doc.objects[0].id), false);
        let outer = studio
            .doc
            .group_unit_in(studio.doc.objects[0].id, Some(document))
            .unwrap()
            .id;
        studio.group_scope = Some(outer);
        studio.select_single(None);
        let ids = studio
            .doc
            .groups
            .iter()
            .find(|g| g.id == outer)
            .unwrap()
            .member_ids
            .clone();
        studio.selection = ids.iter().copied().collect();
        studio.selected = ids.first().copied();
        studio.apply_artwork(crate::commands::ArtworkCommand::Group);
        assert_eq!(
            studio.doc.groups.len(),
            after.groups.len() + 1,
            "regroup inside the current group: {}",
            studio.notice
        );
        assert_eq!(
            studio
                .doc
                .groups
                .iter()
                .filter(|g| g.parent_id == Some(outer))
                .count(),
            1
        );
        studio.undo_action();
        assert_eq!(studio.doc, after);
    }
    #[test]
    fn pdf_issue_summaries_are_localized_and_raw_causes_stay_separate() {
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for cause in [
                "UnsupportedFont",
                "PDF clipping changes artwork",
                "PDF CMYK colors",
                "PDF hairline stroke",
                "PDF pixel budget exceeded",
                "PDF opacity unsupported",
                "PDF missing resource",
                "other",
            ] {
                let text = localization::text(&ctx, pdf_issue_key(cause));
                assert!(!text.starts_with("[missing:"));
                assert_ne!(text, cause);
            }
        }
    }

    #[test]
    fn quality869_pasted_pdf_and_picture_share_page_and_undo() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let before = studio.doc.clone();
        let mut doc = before.clone();
        let id = doc.add(
            "Photo",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: vec![1, 2, 3, 255].into(),
            },
            [1., 1.],
            [2., 2.],
        );
        let mut input = Document::default();
        input.add("Outline", Geometry::Rectangle, [1., 2.], [10., 6.]);
        input.objects[0].imported_source = Some(crate::document::ImportedSource {
            format: crate::document::ImportedFormat::Pdf,
            source_sha256: "a".repeat(64),
            element_id: Some("page:1/object:1".into()),
            group_ids: vec![],
        });
        input.objects[0].processing_assigned = false;
        let page = crate::pdf_io::Page {
            index: 0,
            objects: input.objects,
            groups: vec![],
            size_mm: Some([21., 28.]),
            text_glyphs: 0,
            invisible_text_glyphs: 0,
            issues: vec![],
            selected: true,
            thumbnail: None,
        };
        let file = PdfFile {
            name: "paste.pdf".into(),
            landing: Landing::ActivePage(Some([30., 40.])).stepped(1),
            proposal: crate::pdf_io::Proposal {
                source_sha256: "a".repeat(64),
                pixels: 0,
                pages: vec![page],
            },
        };
        let batch = PreparedImport {
            document: doc,
            selection: vec![id],
            notice: ImportNotice::Image,
            raster_count: 0,
            changes: Default::default(),
            fonts: Default::default(),
            pdfs: vec![file],
            svg_colors: vec![],
            own_pages: Default::default(),
        };
        let prepared = finalize_pdf_import(batch, &AtomicBool::new(false)).unwrap();
        assert_eq!(prepared.document.pages, before.pages);
        let object = &prepared.document.objects[1];
        assert_eq!(object.bounds().center(), kurbo::Point::new(40., 50.));
        assert_eq!(object.size, [10., 6.]);
        assert_eq!(object.location, before.active_page.into());
        studio.fit = false;
        studio.adopt_import(prepared);
        assert!(!studio.fit);
        assert_eq!(studio.doc.active_objects().count(), 2);
        let plan = crate::pdf_export::plan(
            &studio.doc,
            crate::pdf_export::Scope::Page,
            &[],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(plan.pages.len(), 1);
        assert_eq!(plan.pages[0].ids.len(), 2);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }
}
