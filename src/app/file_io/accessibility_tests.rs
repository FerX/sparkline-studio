use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId, Role, TreeUpdate};

fn studio() -> (egui::Context, Studio) {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    app.preferences.display.language = crate::preferences::LanguagePreference::English;
    localization::set_locale(&ctx, localization::UiLocale::English);
    (ctx, app)
}

fn frame(ctx: &egui::Context, app: &mut Studio, events: Vec<egui::Event>) -> TreeUpdate {
    frame_with_drops(ctx, app, events, Vec::new())
}

fn frame_with_drops(
    ctx: &egui::Context,
    app: &mut Studio,
    events: Vec<egui::Event>,
    dropped_files: Vec<egui::DroppedFile>,
) -> TreeUpdate {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
            events,
            dropped_files,
            ..Default::default()
        },
        |ctx| {
            app.dropped_artwork(ctx);
            app.inspector(ctx);
            app.poll_file_import(ctx);
            app.import_progress_modal(ctx);
        },
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

#[test]
fn rejected_drop_count_is_accessible_and_belongs_to_current_review() {
    let (ctx, mut app) = studio();
    let before = app.doc.clone();
    let prepared = || PreparedImport {
        document: before.clone(),
        selection: Vec::new(),
        notice: ImportNotice::Vectors(0),
        raster_count: 1,
        changes: Default::default(),
        fonts: Default::default(),
        pdfs: Vec::new(),
        svg_colors: Vec::new(),
        own_pages: Default::default(),
    };
    review(&mut app, prepared());
    frame(&ctx, &mut app, Vec::new());
    let cases = [
        (
            localization::UiLocale::English,
            crate::preferences::LanguagePreference::English,
            4,
            "Files not imported: 4. Confirming imports only the files already under review.",
        ),
        (
            localization::UiLocale::Italian,
            crate::preferences::LanguagePreference::Italian,
            1,
            "File non importati: 1. La conferma riguarda solo i file già in revisione.",
        ),
    ];
    for (locale, preference, count, label) in cases {
        app.preferences.display.language = preference;
        localization::set_locale(&ctx, locale);
        frame_with_drops(
            &ctx,
            &mut app,
            Vec::new(),
            vec![
                egui::DroppedFile {
                    path: Some(PathBuf::from("must-not-be-opened.svg")),
                    ..Default::default()
                };
                count
            ],
        );
        let result = frame(&ctx, &mut app, Vec::new());
        let modal = result
            .nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| node.role() == Role::Dialog && node.is_modal() && !node.is_hidden())
            .expect("review dialog remains visible");
        assert!(result.nodes.iter().any(|(id, node)| {
            modal.children().contains(id)
                && node.role() == Role::Label
                && node.value() == Some(label)
        }));
        assert_eq!(app.notice, label);
        assert_eq!(app.doc, before);
        assert!(app.import_job.is_none() && app.history.undo.is_empty());
    }

    frame(&ctx, &mut app, vec![escape()]);
    assert_cancelled(&ctx, &mut app, &before);
    review(&mut app, prepared());
    let next = frame(&ctx, &mut app, Vec::new());
    assert!(next
        .nodes
        .iter()
        .all(|(_, node)| node.value() != Some(cases[1].3)));
}

fn click(target: NodeId) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })
}

fn escape() -> egui::Event {
    egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn dialog<'a>(tree: &'a TreeUpdate, title: &str) -> &'a Node {
    let mut dialogs = tree
        .nodes
        .iter()
        .map(|(_, node)| node)
        .filter(|node| node.role() == Role::Dialog && node.is_modal() && !node.is_hidden());
    let dialog = dialogs.next().expect("visible import dialog");
    assert_eq!(dialog.label(), Some(title));
    assert!(
        dialogs.next().is_none(),
        "only the current import step is visible"
    );
    dialog
}

fn control<'a>(tree: &'a TreeUpdate, dialog: &Node, name: &str, role: Role) -> (NodeId, &'a Node) {
    tree.nodes
        .iter()
        .find(|(id, node)| {
            dialog.children().contains(id) && node.role() == role && node.label() == Some(name)
        })
        .map(|(id, node)| (*id, node))
        .unwrap_or_else(|| panic!("missing {role:?} {name}"))
}

fn review(app: &mut Studio, prepared: PreparedImport) {
    app.import_review = Some(ImportReview {
        revision: app.revision,
        prepared,
        pdf_preview: (0, 0),
        pdf_texture: None,
        rejected_drop: None,
    });
}

fn assert_cancelled(ctx: &egui::Context, app: &mut Studio, before: &Document) {
    let tree = frame(ctx, app, Vec::new());
    assert!(tree
        .nodes
        .iter()
        .all(|(_, node)| node.role() != Role::Dialog));
    assert!(app.import_review.is_none() && app.import_job.is_none());
    assert_eq!(&app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn svg_mapping_names_colors_and_closes_a_chosen_or_reselected_option() {
    let (ctx, mut app) = studio();
    app.doc.layers[0].name = "Fixture destination".into();
    let before = app.doc.clone();
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("colors.svg");
    std::fs::write(
        &file,
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20">
        <rect width="10" height="10" fill="#2266AA"/>
        <rect x="20" width="10" height="10" fill="#CC4422"/>
        </svg>"##,
    )
    .unwrap();
    let prepared = prepare_import_batch(
        before.clone(),
        &[(file, true)],
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    )
    .unwrap();
    review(&mut app, prepared);

    frame(&ctx, &mut app, Vec::new());
    let tree = frame(&ctx, &mut app, Vec::new());
    let modal = dialog(&tree, "Assign SVG colors");
    let primary_name = "Processing layer · #2266AA";
    let (selector, blue) = control(&tree, modal, primary_name, Role::ComboBox);
    let (_, red) = control(&tree, modal, "Processing layer · #CC4422", Role::ComboBox);
    assert_eq!(blue.value(), Some("Unassigned"));
    assert_eq!(red.value(), Some("Unassigned"));

    for _ in 0..2 {
        frame(&ctx, &mut app, vec![click(selector)]);
        let open = frame(&ctx, &mut app, Vec::new());
        let (choice, _) = control(
            &open,
            dialog(&open, "Assign SVG colors"),
            "Fixture destination",
            Role::Button,
        );
        frame(&ctx, &mut app, vec![click(choice)]);
        let updated = frame(&ctx, &mut app, Vec::new());
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert_eq!(updated.focus, selector);
        let (same_selector, blue) = control(
            &updated,
            dialog(&updated, "Assign SVG colors"),
            primary_name,
            Role::ComboBox,
        );
        assert_eq!(same_selector, selector);
        assert_eq!(blue.value(), Some("Fixture destination"));
        assert_eq!(app.doc, before);
    }

    frame(&ctx, &mut app, vec![click(selector)]);
    assert!(ctx.memory(|memory| memory.any_popup_open()));
    frame(&ctx, &mut app, vec![escape()]);
    let closed = frame(&ctx, &mut app, Vec::new());
    dialog(&closed, "Assign SVG colors");
    assert!(!ctx.memory(|memory| memory.any_popup_open()));
    frame(&ctx, &mut app, vec![escape()]);
    assert_cancelled(&ctx, &mut app, &before);
}

#[test]
fn pdf_inclusion_and_preview_identify_the_source_even_for_omissions_and_matching_names() {
    let (ctx, mut app) = studio();
    let before = app.doc.clone();
    let initial = frame(&ctx, &mut app, Vec::new());
    let output = initial
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == Role::CheckBox
                && !node.is_disabled()
                && node
                    .label()
                    .is_some_and(|label| label.starts_with("Processing output ·"))
        })
        .expect("enabled output control before opening the dialog")
        .0;
    let mut artwork = before.clone();
    artwork.add("Vector", Geometry::Rectangle, [0., 0.], [5., 4.]);
    for x in [10., 20.] {
        artwork.add(
            "Image",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::new(vec![0, 0, 0, 255]),
            },
            [x, 0.],
            [1., 1.],
        );
    }
    let artwork = &artwork.objects[before.objects.len()..];
    let files = || {
        [None, Some("Unsupported clipping path")].map(|issue| PdfFile {
            landing: Landing::Standard,
            name: "same.pdf".into(),
            proposal: crate::pdf_io::Proposal {
                source_sha256: "0".repeat(64),
                pixels: 0,
                pages: vec![crate::pdf_io::Page {
                    groups: Vec::new(),
                    index: 0,
                    size_mm: Some([40., 30.]),
                    objects: if issue.is_none() {
                        artwork.to_vec()
                    } else {
                        Vec::new()
                    },
                    text_glyphs: usize::from(issue.is_none()),
                    invisible_text_glyphs: usize::from(issue.is_none()),
                    issues: issue.into_iter().map(str::to_owned).collect(),
                    selected: issue.is_none(),
                    thumbnail: issue.is_none().then(|| vec![255; 192 * 192 * 4]),
                }],
            },
        })
    };
    review(
        &mut app,
        PreparedImport {
            document: before.clone(),
            selection: Vec::new(),
            notice: ImportNotice::Vectors(0),
            raster_count: 0,
            changes: Default::default(),
            fonts: Default::default(),
            pdfs: files().into(),
            svg_colors: Vec::new(),
            own_pages: Default::default(),
        },
    );

    frame(&ctx, &mut app, Vec::new());
    let tree = frame(&ctx, &mut app, Vec::new());
    assert!(tree
        .nodes
        .iter()
        .any(|(id, node)| *id == output && node.is_disabled()));
    frame(&ctx, &mut app, vec![click(output)]);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    let modal = dialog(&tree, "Import PDF pages");
    let (include_first, first) = control(
        &tree,
        modal,
        "Include page 1 of file 1, same.pdf",
        Role::CheckBox,
    );
    let (include_second, second) = control(
        &tree,
        modal,
        "Include page 1 of file 2, same.pdf",
        Role::CheckBox,
    );
    let first_name = "Page 1 · 40.00 × 30.00 mm · 1 vector · 2 images · 1 text glyph · preview of file 1, same.pdf";
    let second_name = "Page 1 · 40.00 × 30.00 mm · 0 vectors · 0 images · 0 text glyphs · preview of file 2, same.pdf";
    let (preview_first, _) = control(&tree, modal, first_name, Role::Button);
    let (_, thumbnail) = control(
        &tree,
        modal,
        "Preview of page 1 of file 1, same.pdf",
        Role::Image,
    );
    assert!(!thumbnail.supports_action(Action::Focus));
    let (preview_second, preview) = control(&tree, modal, second_name, Role::Button);
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.value()
            == Some("1 invisible text glyph is reported but does not create visible artwork.")
    }));
    assert!(!first.is_disabled() && second.is_disabled());
    assert!(preview
        .description()
        .unwrap()
        .contains("Clipping changes this page"));

    frame(&ctx, &mut app, vec![click(preview_second)]);
    assert_eq!(app.import_review.as_ref().unwrap().pdf_preview, (1, 0));
    let missing = frame(&ctx, &mut app, Vec::new());
    let modal = dialog(&missing, "Import PDF pages");
    assert!(missing
        .nodes
        .iter()
        .all(|(id, node)| { !modal.children().contains(id) || node.role() != Role::Image }));
    assert!(missing.nodes.iter().any(|(_, node)| {
        node.value() == Some("Preview unavailable for page 1 of file 2, same.pdf")
    }));
    frame(&ctx, &mut app, vec![click(include_second)]);
    let draft = &app.import_review.as_ref().unwrap().prepared.pdfs;
    assert!(draft[0].proposal.pages[0].selected && !draft[1].proposal.pages[0].selected);
    frame(&ctx, &mut app, vec![click(include_first)]);
    let draft = app.import_review.as_ref().unwrap();
    assert!(!draft.prepared.pdfs[0].proposal.pages[0].selected);
    assert_eq!(draft.pdf_preview, (1, 0));
    let tree = frame(&ctx, &mut app, Vec::new());
    let (_, apply) = control(
        &tree,
        dialog(&tree, "Import PDF pages"),
        "Import 0 selected pages",
        Role::Button,
    );
    assert!(apply.is_disabled());

    localization::set_locale(&ctx, localization::UiLocale::Italian);
    let tree = frame(&ctx, &mut app, Vec::new());
    control(
        &tree,
        dialog(&tree, "Importa pagine PDF"),
        "Pagina 1 · 40.00 × 30.00 mm · 1 vettore · 2 immagini · 1 carattere · anteprima del file 1, same.pdf",
        Role::Button,
    );
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.value() == Some("Anteprima non disponibile per la pagina 1 del file 2, same.pdf")
    }));
    frame(&ctx, &mut app, vec![click(preview_first)]);
    let restored = frame(&ctx, &mut app, Vec::new());
    control(
        &restored,
        dialog(&restored, "Importa pagine PDF"),
        "Anteprima della pagina 1 del file 1, same.pdf",
        Role::Image,
    );
    assert!(app
        .import_review
        .as_ref()
        .unwrap()
        .prepared
        .pdfs
        .iter()
        .all(|file| !file.proposal.pages[0].selected));

    frame(&ctx, &mut app, vec![escape()]);
    assert_cancelled(&ctx, &mut app, &before);

    review(
        &mut app,
        PreparedImport {
            document: before.clone(),
            selection: Vec::new(),
            notice: ImportNotice::Vectors(0),
            raster_count: 0,
            changes: Default::default(),
            fonts: Default::default(),
            pdfs: files().into(),
            svg_colors: Vec::new(),
            own_pages: Default::default(),
        },
    );
    app.preferences.display.language = crate::preferences::LanguagePreference::Italian;
    app.revision += 1;
    assert_cancelled(&ctx, &mut app, &before);
    assert_eq!(
        app.notice,
        "Il documento è cambiato. Importa di nuovo i file."
    );
}

#[test]
fn import_progress_and_omission_review_expose_only_the_active_dialog() {
    let (ctx, mut app) = studio();
    let before = app.doc.clone();
    let (tx, rx) = mpsc::channel();
    app.import_job = Some(FileImportJob {
        revision: app.revision,
        cancel: Arc::new(AtomicBool::new(false)),
        stage: Arc::new(AtomicU8::new(0)),
        progress: Arc::new(ImportProgress::new(&[(PathBuf::from("source.svg"), true)])),
        rx,
    });
    frame(&ctx, &mut app, Vec::new());
    let loading = frame(&ctx, &mut app, Vec::new());
    control(
        &loading,
        dialog(&loading, "Importing artwork"),
        "Cancel import",
        Role::Button,
    );
    tx.send(Ok(PreparedImport {
        document: before.clone(),
        selection: Vec::new(),
        notice: ImportNotice::Vectors(0),
        raster_count: 1,
        changes: Default::default(),
        fonts: Default::default(),
        pdfs: Vec::new(),
        svg_colors: Vec::new(),
        own_pages: Default::default(),
    }))
    .unwrap();
    frame(&ctx, &mut app, Vec::new());
    let omission = frame(&ctx, &mut app, Vec::new());
    let (cancel, _) = control(
        &omission,
        dialog(&omission, "Review what will be imported"),
        "Cancel",
        Role::Button,
    );
    frame(&ctx, &mut app, vec![click(cancel)]);
    assert_cancelled(&ctx, &mut app, &before);
}

#[test]
fn fluid842_svg_bulk_applies_only_to_checked_colors_across_pages() {
    let (ctx, mut app) = studio();
    app.doc.layers[0].name = "Batch target".into();
    let before = app.doc.clone();
    let temp = tempfile::tempdir().unwrap();
    let files=["one.svg","two.svg"].map(|name|{
        let file=temp.path().join(name);
        std::fs::write(&file,br##"<svg xmlns="http://www.w3.org/2000/svg" width="40mm" height="20mm" viewBox="0 0 40 20"><rect width="10" height="10" fill="#2266AA"/><rect x="20" width="10" height="10" fill="#CC4422"/></svg>"##).unwrap();
        (file,true)
    });
    let prepared = prepare_import_batch(
        before.clone(),
        &files,
        &AtomicBool::new(false),
        &AtomicU8::new(0),
    )
    .unwrap();
    assert!(prepared
        .svg_colors
        .iter()
        .all(|row| row.pages.len() == 2 && !row.checked));
    review(&mut app, prepared);
    frame(&ctx, &mut app, vec![]);
    let mut activate = |name: &str, role: Role| {
        let tree = frame(&ctx, &mut app, vec![]);
        let (id, _) = control(&tree, dialog(&tree, "Assign SVG colors"), name, role);
        frame(&ctx, &mut app, vec![click(id)]);
    };
    activate("All colors", Role::CheckBox);
    activate("Assign to selected", Role::ComboBox);
    activate("Batch target", Role::Button);
    activate("#2266AA (2)", Role::CheckBox);
    activate("Assign to selected", Role::ComboBox);
    activate("Unassigned", Role::Button);
    let rows = &app.import_review.as_ref().unwrap().prepared.svg_colors;
    assert_eq!(
        rows[0].destination,
        Some(svg_colors::Destination::Existing(before.layers[0].id))
    );
    assert_eq!(rows[1].destination, None);
    assert_eq!(app.doc, before);
    frame(&ctx, &mut app, vec![escape()]);
    assert_cancelled(&ctx, &mut app, &before);
}
