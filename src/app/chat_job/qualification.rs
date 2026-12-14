//! Real-provider qualification uses synthetic documents, never the operator session.
use super::*;

#[test]
#[ignore = "Explicit real Codex qualification of Job/Page/symbol integration and usage"]
fn real_codex_creates_three_pages_inserts_catalog_symbol_and_undoes_exactly() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let original_id = app.doc.add(
        "Preserved rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut commits = 0usize;
    let turn = ChatTurn {
        task: Default::default(),
        usage: usage.clone(),
        prompt: "Create a new Job named AI Foundation with exactly three Pages named Front, Back and Spare, each 300 x 200 mm. create_job already creates the first Page: use it as Front, do not create an extra Page. Arrange the workspace with its native operation. Then search the installed catalog for tag and insert exactly one sparkline:tag symbol on Front, exactly 30 mm HIGH, centered at [80,80] mm in that Page, rotation 0 degrees, using an existing Line layer of that new Job. Preserve the original Job/Page and rectangle exactly. Use real IDs/hash returned by the host; discover capability families as needed. Do not delete anything, save files, run code, or operate a machine. Complete all these explicit steps and answer when actual host receipts prove completion.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(), document: before.clone(), revision: app.revision, selected: vec![], epoch: 1, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err(
                "Synthetic qualification refused an unrequested destructive operation".into(),
            );
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected a prepared application document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    let job = app
        .doc
        .jobs
        .iter()
        .find(|j| j.name == "AI Foundation")
        .expect("Requested Job missing");
    let pages: Vec<_> = app
        .doc
        .pages
        .iter()
        .filter(|p| p.job_id == job.id)
        .collect();
    assert_eq!(pages.len(), 3);
    for name in ["Front", "Back", "Spare"] {
        assert!(pages
            .iter()
            .any(|p| p.name == name && p.size == [300., 200.]));
    }
    let front = pages.iter().find(|p| p.name == "Front").unwrap().id;
    assert_eq!(
        app.doc.objects.iter().find(|o| o.id == original_id),
        before.objects.first()
    );
    assert_eq!(app.doc.objects.len(), 2);
    let symbol = app
        .doc
        .objects
        .iter()
        .find(|o| o.id != original_id)
        .unwrap();
    assert!(symbol.location.is_page(front));
    assert!((symbol.bounds().height() - 30.).abs() < 1e-8);
    let catalog = crate::symbols::SymbolCatalog::builtins();
    assert_eq!(
        symbol.content_source,
        Some(crate::document::ContentSource::Symbol(Box::new(
            catalog.get("sparkline:tag").unwrap().stored.clone()
        )))
    );
    assert_eq!(app.history.undo.len(), commits);
    let after = app.doc.clone();
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex editable QR/Code128 qualification and token monitoring"]
fn real_codex_creates_and_updates_editable_codes_with_canonical_history() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.add(
        "Preserved rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let turn = ChatTurn {
        task: Default::default(),
        usage: Arc::clone(&usage),
        prompt: "Use the content capability to create editable QR and Code128 artwork, not a polyline imitation. Discover the required capabilities. Create an enabled Fill layer named Codes in the current Job with speed1000mm/min, power20percent and RGB color[21,70,90], for this synthetic non-machine test. On the current Page create a QR named QR label with exact content Caffè 0001, overall width30mm including quiet zone, origin[70,30]mm, Medium correction, automatic version, four quiet modules, no caption. Also create a Code128 named Barcode label with exact content 001234, overall width60mm, origin[70,90]mm, bar height15mm, ten quiet modules and a Roboto3mm caption using its payload. Commit these creations and wait for the actual host receipt. Then UPDATE the same QR object to exact content Caffè 0002 using update_code, retaining its identity, owner, origin and width; do not delete or recreate it. Preserve the original rectangle exactly. No file saving, code execution or machine operation. Finish only after actual host receipts prove the final update.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(), document: before.clone(), revision: app.revision, selected: vec![], epoch: 2, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commits = 0;
    let mut original_qr_id = None;
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err("Unrequested destructive operation in code qualification".into());
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected application document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        if let Some(object) = app.doc.objects.iter().find(|o| o.name == "QR label") {
            if let Some(crate::document::ContentSource::Code(spec)) = &object.content_source {
                if spec.content == "Caffè 0001" {
                    original_qr_id = Some(object.id);
                }
            }
        }
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 2,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "code_exchange read={:?} operations={} actions={} families={:?}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.actions.len(),
                scope.names()
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert_eq!(
        app.doc.objects.len(),
        3,
        "Final provider message: {}",
        result.reply.message
    );
    assert_eq!(app.doc.objects[0], before.objects[0]);
    let qr = app
        .doc
        .objects
        .iter()
        .find(|o| o.name == "QR label")
        .unwrap();
    assert_eq!(Some(qr.id), original_qr_id);
    assert_eq!(qr.origin, [70., 30.]);
    assert!((qr.size[0] - 30.).abs() < 1e-9);
    let Some(crate::document::ContentSource::Code(spec)) = &qr.content_source else {
        panic!("QR source missing")
    };
    assert_eq!(spec.content, "Caffè 0002");
    let barcode = app
        .doc
        .objects
        .iter()
        .find(|o| o.name == "Barcode label")
        .unwrap();
    assert!((barcode.size[0] - 60.).abs() < 1e-9);
    let Some(crate::document::ContentSource::Code(spec)) = &barcode.content_source else {
        panic!("Barcode source missing")
    };
    assert_eq!(spec.content, "001234");
    assert!(spec.caption.enabled && spec.caption.use_payload);
    let after = app.doc.clone();
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("code_workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex system-font text qualification and token monitoring"]
fn real_codex_creates_system_font_text_and_updates_with_exact_history() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let cancel = Arc::new(AtomicBool::new(false));
    let catalog = crate::font_catalog::FontCatalog::scan_system_report_cancellable(&cancel)
        .unwrap()
        .catalog;
    let face = catalog
        .entries()
        .iter()
        .find(|f| {
            f.family == "Arial"
                && f.style == crate::font_catalog::FontStyle::Normal
                && f.weight == 400
        })
        .expect("Explicit qualification requires an installed regular Arial face");
    let expected_hash = face.id.content_sha256();
    let expected_face = face.face_index;
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.add(
        "Preserved rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn = ChatTurn {
        task: Default::default(),
        usage: Arc::clone(&usage),
        prompt: "Discover the text capability and read system fonts filtered by Arial. Create exactly one editable Text artwork named Font qualification on the current Page and existing layer, at ink top-left [70,30]mm. Use the installed regular Arial weight400 SYSTEM face, not a bundled/document font. Content M, capital height10mm, line height12mm, letter spacing0mm, left/top alignment, uppercase false, welded false, bend0degrees. Use the exact host-returned full hash and face index. Commit and wait for the actual host receipt. Then update that SAME Text object to content Caffè 0002 with Current font and height12mm, line height14mm; retain all other options, name, position, identity and ownership. Preserve the rectangle exactly. No file saves, machine operation, font downloads or code execution. Finish only after actual receipts confirm both stages.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document: before.clone(), revision: app.revision, selected: vec![], epoch: 3, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commits = 0;
    let mut text_id = None;
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err("Unrequested destructive text operation".into());
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected prepared text document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        let text = app
            .doc
            .objects
            .iter()
            .find(|o| o.name == "Font qualification")
            .ok_or("Missing text")?;
        let Some(crate::document::ContentSource::Text(source)) = &text.content_source else {
            return Err("Missing native Text source".into());
        };
        if let Some(id) = text_id {
            assert_eq!(id, text.id);
        } else {
            assert_eq!(source.content, "M");
            assert!((text.size[1] - 10.).abs() < 1e-8);
            text_id = Some(text.id);
        }
        assert_eq!(
            crate::commands::text::font_digest(&source.font_data, &cancel)?,
            expected_hash
        );
        assert_eq!(source.face_index, expected_face);
        assert_eq!(text.origin, [70., 30.]);
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 3,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "text_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert!(
        commits >= 2,
        "Both creation and source update require host receipts: {}",
        result.reply.message
    );
    assert_eq!(app.doc.objects.len(), 2, "{}", result.reply.message);
    assert_eq!(app.doc.objects[0], before.objects[0]);
    let text = app
        .doc
        .objects
        .iter()
        .find(|o| Some(o.id) == text_id)
        .unwrap();
    let Some(crate::document::ContentSource::Text(source)) = &text.content_source else {
        panic!("Expected editable text")
    };
    assert_eq!(source.content, "Caffè 0002");
    assert_eq!(source.height_mm, 12.);
    assert_eq!(source.line_height_mm, 14.);
    let after = app.doc.clone();
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("text_workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex editable text-path qualification and token monitoring"]
fn real_codex_attaches_updates_and_detaches_text_with_exact_history() {
    use crate::commands::text::{TextFont, TextSpec};
    use crate::document::{ContentSource, Geometry, Op};
    use crate::text::{HorizontalAlign, VerticalAlign};
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let cancel = Arc::new(AtomicBool::new(false));
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    let source = TextSpec {
        content: "AB".into(),
        font: TextFont::BundledOutline,
        height_mm: 5.,
        line_height_mm: 6.,
        letter_spacing_mm: 0.,
        horizontal_align: HorizontalAlign::Left,
        vertical_align: VerticalAlign::Top,
        uppercase: false,
        welded: false,
        bend_angle_degrees: 0.,
    };
    app.doc = crate::assistant::application::prepare(
        &Document::default(),
        &[crate::assistant::application::ApplicationStep::CreateText {
            name: "Path label".into(),
            page: crate::assistant::application::EntityRef::Id(0),
            layer: crate::assistant::application::EntityRef::Id(0),
            origin_mm: [12., 34.],
            spec: source,
            bind_as: "text".into(),
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let text_id = app.doc.objects[0].id;
    let guide_id = app.doc.add(
        "Guide",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::C([0.25, -0.1], [0.75, 0.1], [1., 0.])],
        },
        [20., 80.],
        [150., 30.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn=ChatTurn{task:Default::default(),usage:Arc::clone(&usage),prompt:format!("Discover the text_path capability and read editable source for Path label ID{text_id} and Guide ID{guide_id}. First attach the existing Path label text to Guide, using center alignment, start offset2mm, baseline offset1mm, extra spacing0mm, reverse false, kerning true, tolerance0.001mm. Preserve the guide. Commit and wait for the actual receipt. Second use update_text_on_path to change that SAME attached text to CD, height6mm and line height7mm, font current; retain left/top ordinary alignment, letter spacing0, uppercase false, welded false, bend0 and all path options. Commit and wait for receipt. Third detach the SAME text from the path into ordinary editable Text at its saved original ink anchor [12,34]mm. Preserve its identity, custom name, font, layer, owner and final CD/6mm options. Finish after all three actual host receipts. Do not delete or modify the guide, save files, execute code or operate a machine."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:4,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut commits = 0;
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err("Unexpected destructive operation in path-text qualification".into());
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected prepared path-text document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        assert_eq!(app.doc.objects.len(), 2);
        assert_eq!(app.doc.objects[1], before.objects[1]);
        let text = app.doc.objects.iter().find(|o| o.id == text_id).unwrap();
        assert_eq!(text.name, "Path label");
        match commits {
            1 | 2 => {
                let Some(ContentSource::TextOnPath(source)) = &text.content_source else {
                    panic!("Expected attachment before detach")
                };
                assert_eq!(source.text_anchor, Some([12., 34.]));
                assert_eq!(source.text.content, if commits == 1 { "AB" } else { "CD" });
                assert_eq!(source.alignment, 1);
                assert!(source.use_kerning);
            }
            3 => {
                let Some(ContentSource::Text(source)) = &text.content_source else {
                    panic!("Expected straight editable text")
                };
                assert_eq!(source.content, "CD");
                assert_eq!(source.height_mm, 6.);
                assert_eq!(text.origin, [12., 34.]);
            }
            _ => panic!("Unexpected extra committed transaction"),
        }
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 4,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "path_text_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert_eq!(commits, 3, "{}", result.reply.message);
    let after = app.doc.clone();
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("path_text_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex native image adjustment/reuse qualification and usage"]
fn real_codex_adjusts_reuses_and_resets_images_with_exact_history() {
    use crate::document::{ContentSource, Geometry};
    use crate::image_tools::{CropRect, QuarterTurn};
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.add(
        "Preserved rectangle",
        Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let mut pixels = Vec::new();
    for i in 0..12 {
        pixels.extend_from_slice(&[i, 20, 30, 255]);
    }
    let image_id = app.doc.add(
        "Source image",
        Geometry::Image {
            width: 4,
            height: 3,
            rgba: Arc::new(pixels),
        },
        [70., 30.],
        [80., 30.],
    );
    let before = app.doc.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn=ChatTurn{task:Default::default(),usage:Arc::clone(&usage),prompt:format!("Discover images and read image_assets for Source image ID{image_id}. First update Source image nondestructively: original-pixel crop x1,y0,width2,height3, horizontal flip true, vertical flip false, quarter_turn Clockwise90. Tone invert true, brightness0,contrast0,gamma1,threshold0.5,dither None. Keep origin, pose, identity and original bytes. Commit and wait for receipt. Second use its host-returned original asset reference to create exactly one editable image named Image copy on the current Page and existing layer, origin[170,30]mm, FINAL size[60,80]mm, using the SAME crop/flips/quarter-turn/tone as the updated source. Preserve that source and the rectangle. Commit and wait for receipt. Third reset ONLY the ORIGINAL Source image adjustments to crop null, flips false, quarter_turn None and default tone invert false/brightness0/contrast0/gamma1/threshold0.5/dither None. Its native calibrated size must restore to80x30mm. Do not reset or change Image copy. Finish after all3 actual receipts. No downloads, file saves, pixel uploads, code execution or machines."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:5,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut commits = 0;
    let mut adjusted_source = None;
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err("Unrequested destructive image operation".into());
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected image proposal".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        assert_eq!(app.doc.objects[0], before.objects[0]);
        let image = app.doc.objects.iter().find(|o| o.id == image_id).unwrap();
        assert_eq!(image.origin, [70., 30.]);
        let Some(ContentSource::Image(source)) = &image.content_source else {
            panic!("Original source not retained")
        };
        let Geometry::Image { rgba, .. } = &before.objects[1].geometry else {
            unreachable!()
        };
        assert_eq!(&source.original.rgba, rgba);
        match commits {
            1 => {
                assert_eq!(
                    source.crop,
                    Some(CropRect {
                        x: 1,
                        y: 0,
                        width: 2,
                        height: 3
                    })
                );
                assert!(source.flip_horizontal && source.tone.invert);
                assert_eq!(source.quarter_turn, QuarterTurn::Clockwise90);
                assert_eq!(image.size, [30., 40.]);
                adjusted_source = Some(image.clone());
            }
            2 => {
                assert_eq!(Some(image), adjusted_source.as_ref());
                let copy = app
                    .doc
                    .objects
                    .iter()
                    .find(|o| o.name == "Image copy")
                    .unwrap();
                assert_eq!(copy.size, [60., 80.]);
                assert_eq!(copy.origin, [170., 30.]);
                let Some(ContentSource::Image(copy_source)) = &copy.content_source else {
                    panic!("Copy source missing")
                };
                assert_eq!(copy_source.as_ref(), source.as_ref());
            }
            3 => {
                assert_eq!(image.geometry, before.objects[1].geometry);
                assert_eq!(image.size, [80., 30.]);
                assert!(source.crop.is_none());
                assert!(!source.flip_horizontal && !source.tone.invert);
                assert_eq!(source.quarter_turn, QuarterTurn::None);
                let copy = app
                    .doc
                    .objects
                    .iter()
                    .find(|o| o.name == "Image copy")
                    .unwrap();
                assert_eq!(copy.size, [60., 80.]);
            }
            _ => panic!("Unexpected image transaction"),
        }
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 5,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "image_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(commits, 3, "{}", result.reply.message);
    assert!(result.prepared.is_none());
    assert_eq!(app.doc.objects.len(), 3);
    let after = app.doc.clone();
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("image_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex linked array/source-update/unlink qualification and usage"]
fn real_codex_creates_updates_and_unlinks_native_array_with_exact_history() {
    use crate::assistant::application::{ApplicationStep, EntityRef};
    use crate::document::Geometry;
    use crate::drawing::{DrawingKind, DrawingSource};
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.add(
        "Preserved rectangle",
        Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    app.doc = crate::assistant::application::prepare(
        &app.doc,
        &[ApplicationStep::CreateDrawing {
            name: "Array source".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(0),
            source: DrawingSource {
                kind: DrawingKind::Line,
                points: vec![[10., 20.], [20., 25.]],
                handles: vec![],
                closed: false,
            },
            bind_as: "source".into(),
        }],
        &AtomicBool::new(false),
        None,
    )
    .unwrap()
    .document;
    let source_id = app.doc.objects[1].id;
    let before = app.doc.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn=ChatTurn{task:Default::default(),usage:Arc::clone(&usage),prompt:format!("Discover copies and drawing capabilities and read Array source ID{source_id}. First create a native linked linear array named Grid from Array source alone, columns3,rows2,signed origin pitch[20,10]mm, guide null, world offset[60,20]mm. Source remains separate and unchanged; the compound has6 instances. Commit and wait for actual receipt. Second, in ONE atomic transaction update that SAME editable Line source endpoint from[20,25] to[22,25], keeping start[10,20],handles empty,closed false, and update Grid to columns4,rows2 with same pitch and guide null. Do not delete/recreate either. The fresh compound should have8 line instances and72x15mm bounds; commit and wait for receipt. Third explicitly UNLINK Grid as one independent compound, preserving its output ID, name, geometry and placement; do NOT explode it. Retain both originals and finish only after all3 receipts. Do not save, run code or operate a machine."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:6,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut commits = 0;
    let mut output_id = None;
    let mut fresh_output = None;
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err("Unrequested destructive copies operation".into());
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected copies document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        assert_eq!(app.doc.objects[0], before.objects[0]);
        assert_eq!(app.doc.objects.len(), 3);
        let output = app.doc.objects.iter().find(|o| o.name == "Grid").unwrap();
        if let Some(id) = output_id {
            assert_eq!(output.id, id);
        } else {
            output_id = Some(output.id);
        }
        match commits {
            1 => {
                assert_eq!(app.doc.objects[1], before.objects[1]);
                assert_eq!(app.doc.linked_artwork.len(), 1);
                assert!((output.bounds().width() - 50.).abs() < 1e-10);
            }
            2 => {
                crate::linked_artwork::require_document_fresh(&app.doc).unwrap();
                assert_eq!(app.doc.objects[1].id, source_id);
                assert!((output.bounds().width() - 72.).abs() < 1e-10);
                assert!((output.bounds().height() - 15.).abs() < 1e-10);
                assert_eq!(
                    output
                        .local_path()
                        .elements()
                        .iter()
                        .filter(|e| matches!(e, kurbo::PathEl::LineTo(_)))
                        .count(),
                    8
                );
                fresh_output = Some(output.clone());
            }
            3 => {
                assert!(app.doc.linked_artwork.is_empty());
                assert_eq!(Some(output), fresh_output.as_ref());
            }
            _ => panic!("Unexpected copies transaction"),
        }
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 6,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "copies_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(commits, 3, "{}", result.reply.message);
    assert!(result.prepared.is_none());
    let after = app.doc.clone();
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("copies_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex qualification of native variable-series lifecycle"]
fn real_codex_creates_regenerates_and_detaches_variable_series_with_exact_history() {
    use crate::document::{ContentSource, Geometry};
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.add(
        "Preserved rectangle",
        Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    let source = app
        .doc
        .add("Series source", Geometry::Rectangle, [10., 20.], [20., 20.]);
    app.doc.objects[1].content_source = Some(ContentSource::Code(Box::new(
        crate::generators::StoredCode::qr("template"),
    )));
    let before = app.doc.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn=ChatTurn {task: Default::default(),usage:usage.clone(),prompt:format!("Use native series capability for Series source code ID{source}. Perform exactly3 transactions, waiting for actual receipt after each. First create_series, source_ids[{source}], generate true. Dataset has exactly one field id code,label Code; rows: id row-a,values[001],included true,quantity2; id row-b,values[002],included false,quantity1. quantities true. One native CODE binding to source_object_id{source},field_id code,required true,prefix S-,suffix empty,policy keep_size,width_mm50,height_mm50,minimum_height_mm1,maximum_lines1,kind code. Layout matrix,page_size_mm[120,100],columns2,rows1,gap_mm[5,5],margin_mm2,order rows. This generates exactly2 editable codes S-001 while preserving both originals. Next read family series with empty query to obtain the ACTUAL saved series ID; update_series that SAME series with generate true,relayout false,decisions empty, preserving all fields/bindings/layout/row IDs except row-a value becomes007 and quantity3. The explicit requested regeneration may be accepted by this synthetic host review; do not delete original sources. This should yield3 editable S-007 outputs, excluding row-b. Third detach_series for that saved ID, retaining every generated object and Page exactly. Finish only after3 receipts. Do not save files, run code or operate a machine."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:7,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut stages = vec![before.clone()];
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.actions.is_empty());
        assert!(outcome.reply.operations.iter().all(|operation| matches!(
            operation,
            crate::assistant::application::ApplicationStep::CreateSeries { .. }
                | crate::assistant::application::ApplicationStep::UpdateSeries { .. }
                | crate::assistant::application::ApplicationStep::DetachSeries { .. }
        )));
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected series proposal".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        assert!(changed);
        assert_eq!(&app.doc.objects[..2], &before.objects[..]);
        match stages.len() {
            1 | 2 => {
                let count = if stages.len() == 1 { 2 } else { 3 };
                let value = if stages.len() == 1 { "S-001" } else { "S-007" };
                assert_eq!(app.doc.objects.len(), 2 + count);
                assert_eq!(app.doc.variable_templates.len(), 1);
                assert_eq!(app.doc.variable_templates[0].generated.len(), count);
                assert!(app.doc.objects.iter().skip(2).all(
                    |o| matches!(&o.content_source,Some(ContentSource::Code(s)) if s.content==value)
                ));
                if stages.len() == 2 {
                    assert_eq!(
                        app.doc.variable_templates[0].id,
                        stages[1].variable_templates[0].id
                    );
                }
            }
            3 => {
                assert!(app.doc.variable_templates.is_empty());
                assert_eq!(app.doc.objects, stages[2].objects);
                assert_eq!(app.doc.pages, stages[2].pages);
            }
            _ => panic!("Unexpected series transaction"),
        }
        stages.push(app.doc.clone());
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 7,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "series_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(stages.len(), 4, "{}", result.reply.message);
    assert!(result.prepared.is_none());
    for expected in stages[..3].iter().rev() {
        app.history.undo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    for expected in &stages[1..] {
        app.history.redo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    let counts = usage.lock().unwrap();
    let (input, output, cached, reported) = counts.totals();
    println!("series_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions=3",counts.requests.len());
}

#[test]
#[ignore = "Explicit real Codex qualification of compact500-row series data inputs"]
fn real_codex_builds_500_serial_rows_and_edits_only_the_requested_prefix() {
    use crate::{
        assistant::application::ApplicationStep,
        document::{ContentSource, Geometry},
        variable_text::data_input::Values,
    };
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let source = app
        .doc
        .add("Serial source", Geometry::Rectangle, [10., 20.], [20., 20.]);
    app.doc.objects[0].content_source = Some(ContentSource::Code(Box::new(
        crate::generators::StoredCode::qr("template"),
    )));
    let before = app.doc.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn=ChatTurn {task: Default::default(),usage:usage.clone(),prompt:format!("Use compact native series inputs, not literal numbered row arrays. Exactly2 transactions, wait for receipt after each. First create_series saved model from Serial source Code ID{source}, generate false. Dataset fields:[id code,label Code], rows:[], quantities:false. inputs:[field_id code, values kind sequence, settings start1,step1,count500,digits4,prefix empty,suffix empty]. Binding Code source_object_id{source},field_id code,required true,prefix empty,suffix empty,policy keep_size,width_mm50,height_mm50,minimum_height_mm1,maximum_lines1,kind code. Layout matrix,page_size_mm[120,100],columns2,rows1,gap_mm[5,5],margin_mm2,order rows. This must save exactly500 rows0001 through0500, without generating artwork. Obtain the actual saved series ID from family series, then use edit_series_data on that same saved model, generate false,relayout false,decisions[],inputs one sequence on field code start1001,step1,count2,digits4,prefix/suffix empty. Retain all500 row IDs/flags/quantities; only first2 values change to1001/1002; values0003..0500 stay identical. Do not regenerate, detach, edit source, save files, run code or operate a machine. Finish after both actual receipts."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:8,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut stages = vec![before.clone()];
    let mut commit = |outcome: ChatOutcome| {
        assert!(!outcome.reply.requires_review());
        assert!(outcome.reply.actions.is_empty());
        assert_eq!(outcome.reply.operations.len(), 1);
        match (&outcome.reply.operations[0], stages.len()) {
            (
                ApplicationStep::CreateSeries {
                    dataset,
                    inputs,
                    generate: false,
                    ..
                },
                1,
            ) => {
                assert!(dataset.rows.is_empty());
                assert_eq!(inputs.len(), 1);
                assert!(matches!(
                    inputs[0].values,
                    Values::Sequence { count: 500, .. }
                ));
            }
            (
                ApplicationStep::EditSeriesData {
                    inputs,
                    generate: false,
                    ..
                },
                2,
            ) => {
                assert_eq!(inputs.len(), 1);
                assert!(matches!(
                    inputs[0].values,
                    Values::Sequence { count: 2, .. }
                ));
            }
            _ => panic!("Expected compact saved-data operations only"),
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected compact data proposal".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        assert!(changed);
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(app.doc.pages, before.pages);
        assert_eq!(app.doc.variable_templates.len(), 1);
        let record = &app.doc.variable_templates[0];
        assert!(record.generated.is_empty());
        assert_eq!(record.dataset.rows.len(), 500);
        assert_eq!(record.dataset.rows[499].values[0], "0500");
        if stages.len() == 1 {
            assert_eq!(record.dataset.rows[0].values[0], "0001");
        } else {
            let old = &stages[1].variable_templates[0];
            assert_eq!(record.id, old.id);
            assert_eq!(record.dataset.rows[0].values[0], "1001");
            assert_eq!(record.dataset.rows[1].values[0], "1002");
            assert_eq!(record.dataset.rows[2..], old.dataset.rows[2..]);
            for (a, b) in record.dataset.rows.iter().zip(&old.dataset.rows) {
                assert_eq!(a.id, b.id);
                assert_eq!(a.included, b.included);
                assert_eq!(a.quantity, b.quantity);
            }
        }
        stages.push(app.doc.clone());
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 8,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "compact_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(stages.len(), 3, "{}", result.reply.message);
    for expected in stages[..2].iter().rev() {
        app.history.undo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    for expected in &stages[1..] {
        app.history.redo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    let counts = usage.lock().unwrap();
    let (input, output, cached, reported) = counts.totals();
    println!("compact_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions=2 stored_rows=500",counts.requests.len());
}

#[test]
#[ignore = "Explicit real Codex qualification of source refresh followed by compact regeneration"]
fn real_codex_refreshes_sources_without_output_changes_then_regenerates_compact_data() {
    use crate::{
        assistant::application::{self, ApplicationStep, EntityRef},
        document::{Geometry, LayerMode},
        generators::{CodeSizing, StoredCode},
        variable_text::*,
    };
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.add(
        "Preserved rectangle",
        Geometry::Rectangle,
        [1., 2.],
        [3., 4.],
    );
    let fill = app
        .doc
        .add_layer("Codes", [0, 128, 160], LayerMode::Fill, 1000., 20.)
        .unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut code = StoredCode::qr("template");
    code.sizing = CodeSizing::OverallWidthMm(30.);
    app.doc = application::prepare(
        &app.doc,
        &[ApplicationStep::CreateCode {
            name: "Series source".into(),
            page: EntityRef::Id(0),
            layer: EntityRef::Id(fill),
            origin_mm: [10., 20.],
            spec: code.clone(),
            bind_as: "source".into(),
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let source = app.doc.objects[1].id;
    let data = Dataset {
        fields: vec![Field {
            id: "code".into(),
            label: "Code".into(),
        }],
        rows: vec![
            Row {
                id: "row-a".into(),
                values: vec!["001".into()],
                included: true,
                quantity: "2".into(),
            },
            Row {
                id: "row-b".into(),
                values: vec!["002".into()],
                included: false,
                quantity: "1".into(),
            },
        ],
        quantities: true,
    };
    let fields = vec![VariableBinding {
        source_object_id: source,
        field_id: "code".into(),
        required: true,
        prefix: "S-".into(),
        suffix: String::new(),
        policy: FitPolicy::KeepSize,
        width_mm: 50.,
        height_mm: 50.,
        minimum_height_mm: 1.,
        maximum_lines: 1,
        kind: VariableKind::Code,
    }];
    let layout = SeriesLayout {
        mode: DestinationMode::Matrix,
        page_size_mm: [120., 100.],
        columns: 2,
        rows: 1,
        gap_mm: [5., 5.],
        margin_mm: 2.,
        order: FillOrder::Rows,
    };
    app.doc = application::prepare(
        &app.doc,
        &[ApplicationStep::CreateSeries {
            source_ids: vec![source],
            inputs: vec![],
            dataset: data,
            bindings: fields,
            layout,
            generate: true,
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    code.sizing = CodeSizing::OverallWidthMm(40.);
    app.doc = application::prepare(
        &app.doc,
        &[ApplicationStep::UpdateCode {
            object: EntityRef::Id(source),
            spec: code,
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let turn=ChatTurn{task:Default::default(),usage:usage.clone(),prompt:format!("There is exactly one saved native series, currently using an immutable30mm QR template, while its original Series source ID{source} has explicitly been changed to40mm in the drawing. Perform exactly2 transactions and wait for actual receipt after each. First use refresh_series_sources for the ACTUAL saved series ID, generate false,relayout false,decisions[]. This explicitly updates the stored model from drawing but MUST retain every generated object and all output baselines unchanged. Do not regenerate yet or change the original objects. Then use edit_series_data on field code, inputs one sequence start7,step1,count1,digits3,prefix empty,suffix empty, generate true,relayout true,decisions[]. Explicitly reflow on new Pages because40mm outputs would overlap the old35mm slot pitch; removal of old empty generated Pages is permitted. Retain row-a quantity2 and row-b excluded with value002. This should regenerate exactly2 S-007 QR outputs40mm wide using the refreshed template, preserving both original objects. Synthetic host review accepts this requested regeneration. Do not replace the saved series, refresh implicitly during ordinary edits, save files, run code or operate a machine. Finish only after both receipts."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:9,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut stages = vec![before.clone()];
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.actions.is_empty());
        assert_eq!(outcome.reply.operations.len(), 1);
        match (&outcome.reply.operations[0], stages.len()) {
            (
                ApplicationStep::RefreshSeriesSources {
                    generate: false, ..
                },
                1,
            ) => assert!(!outcome.reply.requires_review()),
            (ApplicationStep::EditSeriesData { generate: true, .. }, 2) => {
                assert!(outcome.reply.requires_review())
            }
            _ => panic!("Expected explicit refresh followed by compact regeneration"),
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected refresh proposal".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        assert!(changed);
        assert_eq!(&app.doc.objects[..2], &before.objects[..2]);
        let old = &before.variable_templates[0];
        let next = &app.doc.variable_templates[0];
        assert_eq!(next.id, old.id);
        assert_eq!(next.bindings, old.bindings);
        assert_eq!(next.layout, old.layout);
        assert_ne!(next.template_fingerprint, old.template_fingerprint);
        if stages.len() == 1 {
            assert_eq!(app.doc.objects, before.objects);
            assert_eq!(next.dataset, old.dataset);
            assert_eq!(next.generated, old.generated);
            assert_eq!(
                next.generated_definition_fingerprint,
                old.generated_definition_fingerprint
            );
        } else {
            assert_eq!(next.generated.len(), 2);
            assert_eq!(next.dataset.rows[1], old.dataset.rows[1]);
            assert_eq!(next.dataset.rows[0].quantity, "2");
            for object in app.doc.objects.iter().skip(2) {
                assert!((object.bounds().width() - 40.).abs() < 1e-9);
                assert!(
                    matches!(&object.content_source,Some(crate::document::ContentSource::Code(code)) if code.content=="S-007")
                );
            }
        }
        stages.push(app.doc.clone());
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 9,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            let reply = crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )?;
            println!(
                "refresh_exchange read={:?} operations={} message={}",
                reply.read.as_ref().map(|r| (&r.family, &r.query)),
                reply.operations.len(),
                reply.message
            );
            Ok(reply)
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(stages.len(), 3, "{}", result.reply.message);
    for expected in stages[..2].iter().rev() {
        app.history.undo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    for expected in &stages[1..] {
        app.history.redo(&mut app.doc);
        assert_eq!(&app.doc, expected);
    }
    let counts = usage.lock().unwrap();
    let (input, output, cached, reported) = counts.totals();
    println!("refresh_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions=2",counts.requests.len());
}

#[test]
#[ignore = "Explicit real Codex qualification of reviewed pasted CSV series replacement"]
fn real_codex_imports_literal_csv_with_explicit_mapping_quantities_and_exact_history() {
    use crate::{
        assistant::application::{self, ApplicationStep},
        document::{ContentSource, Geometry},
        variable_text::*,
    };
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let source = app
        .doc
        .add("Serial source", Geometry::Rectangle, [10., 20.], [20., 20.]);
    app.doc.objects[0].content_source = Some(ContentSource::Code(Box::new(
        crate::generators::StoredCode::qr("template"),
    )));
    let cancel = Arc::new(AtomicBool::new(false));
    app.doc = application::prepare(
        &app.doc,
        &[ApplicationStep::CreateSeries {
            source_ids: vec![source],
            inputs: vec![],
            dataset: Dataset {
                fields: vec![Field {
                    id: "code".into(),
                    label: "Code".into(),
                }],
                rows: vec![Row {
                    id: "old-row".into(),
                    values: vec!["old".into()],
                    included: true,
                    quantity: "1".into(),
                }],
                quantities: false,
            },
            bindings: vec![VariableBinding {
                source_object_id: source,
                field_id: "code".into(),
                required: true,
                prefix: "S-".into(),
                suffix: String::new(),
                policy: FitPolicy::KeepSize,
                width_mm: 50.,
                height_mm: 50.,
                minimum_height_mm: 1.,
                maximum_lines: 1,
                kind: VariableKind::Code,
            }],
            layout: SeriesLayout {
                mode: DestinationMode::Matrix,
                page_size_mm: [120., 100.],
                columns: 2,
                rows: 2,
                gap_mm: [5., 5.],
                margin_mm: 2.,
                order: FillOrder::Rows,
            },
            generate: true,
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let csv = "Name;Code;Quantity\nCaffè;0007;002\n\"Two\nlines\";0008;1\n";
    let turn = ChatTurn {task: Default::default(),usage:usage.clone(),prompt:format!("Replace the existing saved series dataset using import_series_data exactly once. Discover series family and read its ACTUAL ID and bound field IDs first. Exact semicolon-separated literal input follows; do not normalize accents, leading zeros or quoted multiline cells: {csv:?}. delimiter semicolon; map existing field ID code to imported column index1 (zero-based); quantity_column2. This explicit full replacement resets row inclusion and allocates fresh row IDs. generate true,relayout true,decisions[]. Reflow to new Pages and removal of old empty generated Pages is explicitly permitted. Preserve the original source, stored sources/bindings/layout. Expected exactly3 editable outputs: two S-0007 and one S-0008. Synthetic host review accepts only this requested replacement and regeneration. Do not use update_series or manually copy rows. Do not save files, run code or operate machines. Finish after one actual host receipt."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:10,invocation:1,symbol_cache: None, images: Default::default(), attachments: Default::default(),},completed:vec![]};
    let mut commits = 0;
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.requires_review());
        assert!(outcome.reply.actions.is_empty());
        assert_eq!(outcome.reply.operations.len(), 1);
        let ApplicationStep::ImportSeriesData {
            text,
            delimiter,
            generate,
            relayout,
            quantity_column,
            ..
        } = &outcome.reply.operations[0]
        else {
            panic!("Expected typed literal import")
        };
        assert_eq!(text, csv);
        assert_eq!(*delimiter, ';');
        assert!(*generate && *relayout);
        assert_eq!(*quantity_column, Some(2));
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected import document proposal".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        assert!(changed);
        commits += 1;
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 10,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(commits, 1, "{}", result.reply.message);
    let record = &app.doc.variable_templates[0];
    assert_eq!(record.id, before.variable_templates[0].id);
    assert_eq!(
        record.source_snapshots,
        before.variable_templates[0].source_snapshots
    );
    assert_eq!(record.bindings, before.variable_templates[0].bindings);
    assert_eq!(record.layout, before.variable_templates[0].layout);
    assert_eq!(record.dataset.rows[0].values, ["Caffè", "0007", "002"]);
    assert_eq!(record.dataset.rows[1].values, ["Two\nlines", "0008", "1"]);
    assert_eq!(record.dataset.rows[0].quantity, "002");
    assert!(record
        .dataset
        .rows
        .iter()
        .all(|row| row.included && row.id != "old-row"));
    assert_eq!(record.generated.len(), 3);
    assert_eq!(app.doc.objects[0], before.objects[0]);
    let mut contents = record
        .generated
        .iter()
        .map(|part| {
            let object = app
                .doc
                .objects
                .iter()
                .find(|o| o.id == part.object_id)
                .unwrap();
            let Some(ContentSource::Code(code)) = &object.content_source else {
                panic!("Editable code lost")
            };
            code.content.clone()
        })
        .collect::<Vec<_>>();
    contents.sort();
    assert_eq!(contents, ["S-0007", "S-0007", "S-0008"]);
    let after = app.doc.clone();
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
    app.history.redo(&mut app.doc);
    assert_eq!(app.doc, after);
    let counts = usage.lock().unwrap();
    let (input, output, cached, reported) = counts.totals();
    println!("csv_import_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions=1 exact_history=true",counts.requests.len());
}

#[test]
#[ignore = "Explicit real Codex qualification of admitted dataset reference import"]
fn real_codex_imports_admitted_dataset_without_reemitting_file_contents() {
    use crate::{
        assistant::application::{self, ApplicationStep},
        document::{ContentSource, Geometry},
        variable_text::*,
    };
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let source = app
        .doc
        .add("Serial source", Geometry::Rectangle, [10., 20.], [20., 20.]);
    app.doc.objects[0].content_source = Some(ContentSource::Code(Box::new(
        crate::generators::StoredCode::qr("template"),
    )));
    let cancel = Arc::new(AtomicBool::new(false));
    app.doc = application::prepare(
        &app.doc,
        &[ApplicationStep::CreateSeries {
            source_ids: vec![source],
            inputs: vec![],
            dataset: Dataset {
                fields: vec![Field {
                    id: "code".into(),
                    label: "Code".into(),
                }],
                rows: vec![Row {
                    id: "old-row".into(),
                    values: vec!["old".into()],
                    included: true,
                    quantity: "1".into(),
                }],
                quantities: false,
            },
            bindings: vec![VariableBinding {
                source_object_id: source,
                field_id: "code".into(),
                required: true,
                prefix: "S-".into(),
                suffix: String::new(),
                policy: FitPolicy::KeepSize,
                width_mm: 50.,
                height_mm: 50.,
                minimum_height_mm: 1.,
                maximum_lines: 1,
                kind: VariableKind::Code,
            }],
            layout: SeriesLayout {
                mode: DestinationMode::Matrix,
                page_size_mm: [120., 100.],
                columns: 2,
                rows: 2,
                gap_mm: [5., 5.],
                margin_mm: 2.,
                order: FillOrder::Rows,
            },
            generate: true,
        }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let csv = "Name;Code;Quantity\nCaffè;0007;002\n\"Two\nlines\";0008;1\n";
    let attachment = crate::assistant::dataset_attachment::DatasetAttachment::admit(
        "selected.csv",
        csv.as_bytes(),
        crate::assistant::dataset_attachment::DatasetEncoding::Utf8,
        ';',
        &cancel,
    )
    .unwrap();
    let attachments = Arc::new(vec![attachment]);
    let turn=ChatTurn{task:Default::default(),usage:usage.clone(),prompt:"Use the operator-admitted selected.csv dataset to replace the existing saved series data exactly once through import_series_attachment. Discover dataset_attachments metadata and explicitly read fields AND rows to obtain the actual ID, column indices and exact literal values. Discover the saved series ID and its bound fields. Map its existing code field to the attached Code column, and choose the attached Quantity column explicitly. Preserve literal accents, leading zeros and multiline cells. This full replacement resets inclusion and fresh row IDs. generate true,relayout true,decisions[]. Reflow to new Pages and removal of old empty generated Pages is authorized. Preserve original source and stored bindings/layout/sources. Synthetic host review accepts this requested replacement. Do not copy file contents into the command; use only the admitted attachment_id and mapping. Do not use import_series_data or update_series. Do not save files, run code or operate machines. Finish after one actual receipt.".into(),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:11,invocation:1,symbol_cache:None,images:Default::default(),attachments:attachments.clone()},completed:vec![]};
    let mut commits = 0;
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.requires_review());
        assert!(outcome.reply.actions.is_empty());
        assert_eq!(outcome.reply.operations.len(), 1);
        let ApplicationStep::ImportSeriesAttachment {
            attachment_id,
            generate,
            relayout,
            quantity_column,
            mappings,
            ..
        } = &outcome.reply.operations[0]
        else {
            panic!("Expected admitted dataset reference")
        };
        assert_eq!(attachment_id, attachments[0].id());
        assert!(*generate && *relayout);
        assert_eq!(*quantity_column, Some(2));
        assert_eq!(mappings.len(), 1);
        assert_eq!(mappings[0].field_id, "code");
        assert_eq!(mappings[0].column, 1);
        // The random hexadecimal attachment id may itself spell a cell value.
        let wire = serde_json::to_string(&outcome.reply.operations)
            .unwrap()
            .replace(attachments[0].id(), "");
        assert!(!wire.contains("Caffè"));
        assert!(!wire.contains("0007"));
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected import document proposal".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        assert!(changed);
        commits += 1;
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 11,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: attachments.clone(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert_eq!(commits, 1, "{}", result.reply.message);
    let record = &app.doc.variable_templates[0];
    assert_eq!(record.id, before.variable_templates[0].id);
    assert_eq!(
        record.source_snapshots,
        before.variable_templates[0].source_snapshots
    );
    assert_eq!(record.bindings, before.variable_templates[0].bindings);
    assert_eq!(record.layout, before.variable_templates[0].layout);
    assert_eq!(record.dataset.rows[0].values, ["Caffè", "0007", "002"]);
    assert_eq!(record.dataset.rows[1].values, ["Two\nlines", "0008", "1"]);
    assert_eq!(record.dataset.rows[0].quantity, "002");
    assert!(record
        .dataset
        .rows
        .iter()
        .all(|row| row.included && row.id != "old-row"));
    assert_eq!(record.generated.len(), 3);
    assert_eq!(app.doc.objects[0], before.objects[0]);
    let mut contents = record
        .generated
        .iter()
        .map(|part| {
            let object = app
                .doc
                .objects
                .iter()
                .find(|o| o.id == part.object_id)
                .unwrap();
            let Some(ContentSource::Code(code)) = &object.content_source else {
                panic!("Editable code lost")
            };
            code.content.clone()
        })
        .collect::<Vec<_>>();
    contents.sort();
    assert_eq!(contents, ["S-0007", "S-0007", "S-0008"]);
    let after = app.doc.clone();
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
    app.history.redo(&mut app.doc);
    assert_eq!(app.doc, after);
    let counts = usage.lock().unwrap();
    let (input, output, cached, reported) = counts.totals();
    println!("attachment_import_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions=1 exact_history=true",counts.requests.len());
}

#[test]
#[ignore = "Explicit real Codex exact source-node qualification and token monitoring"]
fn real_codex_edits_exact_node_without_moving_other_anchors() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let original_id = app.doc.add(
        "Preserved rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut commits = 0usize;
    let turn = ChatTurn {
        task: Default::default(),
        usage: usage.clone(),
        prompt: "Nel rettangolo Preserved rectangle sposta solo il vertice in alto a sinistra di 4 mm verso destra, lasciando fermi tutti gli altri vertici. Non salvare file.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(), document: before.clone(), revision: app.revision, selected: vec![], epoch: 1, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        if outcome.reply.requires_review() {
            return Err(
                "Synthetic qualification refused an unrequested destructive operation".into(),
            );
        }
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected a prepared application document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert!(commits > 0);
    assert_eq!(app.doc.objects.len(), 1);
    let edited = app
        .doc
        .objects
        .iter()
        .find(|object| object.id == original_id)
        .unwrap();
    assert_eq!(edited.location, before.objects[0].location);
    assert_eq!(edited.layer_id, before.objects[0].layer_id);
    let model = crate::nodes::NodeModel::from_path(&edited.path()).unwrap();
    let original = crate::nodes::NodeModel::from_path(&before.objects[0].path()).unwrap();
    for (index, node) in model.subpaths()[0].nodes.iter().enumerate() {
        let expected = original.subpaths()[0].nodes[index].anchor
            + kurbo::Vec2::new(if index == 0 { 4. } else { 0. }, 0.);
        assert!(node.anchor.distance(expected) < 1e-9);
    }
    let after = app.doc.clone();
    assert_eq!(app.history.undo.len(), commits);
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex reviewed path split and token monitoring"]
fn real_codex_splits_line_at_quarter_with_exact_history() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let original_id = app.doc.add(
        "Preserved line",
        crate::document::Geometry::Path {
            ops: vec![
                crate::document::Op::M([0., 0.]),
                crate::document::Op::L([1., 0.]),
            ],
        },
        [10., 20.],
        [30., 40.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut commits = 0usize;
    let turn = ChatTurn {
        task: Default::default(),
        usage: usage.clone(),
        prompt: "Dividi la linea Preserved line in due oggetti al 25% della sua lunghezza, partendo dall’estremità sinistra. Conserva la geometria e le proprietà dei due pezzi. La revisione della divisione richiesta è accettata dal test sintetico. Non salvare file.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(), document: before.clone(), revision: app.revision, selected: vec![], epoch: 1, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.requires_review());
        assert_eq!(outcome.reply.operations.len(), 1);
        assert!(matches!(
            &outcome.reply.operations[0],
            crate::assistant::application::ApplicationStep::EditPath {
                edit: crate::commands::path_editing::Edit::Split { .. },
                ..
            }
        ));
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected a prepared application document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert!(commits > 0);
    assert_eq!(app.doc.objects.len(), 2);
    let first = app
        .doc
        .objects
        .iter()
        .find(|object| object.id == original_id)
        .unwrap();
    let second = app
        .doc
        .objects
        .iter()
        .find(|object| object.id != original_id)
        .unwrap();
    use kurbo::Shape;
    let first_bounds = first.path().bounding_box();
    let second_bounds = second.path().bounding_box();
    assert!((first_bounds.x0 - 10.).abs() < 1e-9 && (first_bounds.x1 - 17.5).abs() < 1e-9);
    assert!((second_bounds.x0 - 17.5).abs() < 1e-9 && (second_bounds.x1 - 40.).abs() < 1e-9);
    for object in &app.doc.objects {
        assert_eq!(object.location, before.objects[0].location);
        assert_eq!(object.layer_id, before.objects[0].layer_id);
    }
    let after = app.doc.clone();
    assert_eq!(app.history.undo.len(), commits);
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex reviewed trim and unchanged cutter qualification"]
fn real_codex_trims_middle_span_and_preserves_cutters_with_exact_history() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let original_id = app.doc.add(
        "Preserved line",
        crate::document::Geometry::Path {
            ops: vec![
                crate::document::Op::M([0., 0.]),
                crate::document::Op::L([1., 0.]),
            ],
        },
        [10., 20.],
        [30., 40.],
    );
    for (name, x) in [("Left cutter", 20.), ("Right cutter", 30.)] {
        app.doc.add(
            name,
            crate::document::Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0., 0.]),
                    crate::document::Op::L([0., 1.]),
                ],
            },
            [x, 10.],
            [1., 20.],
        );
    }
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut commits = 0usize;
    let turn = ChatTurn {
        task: Default::default(),
        usage: usage.clone(),
        prompt: "Nella linea Preserved line rimuovi il tratto centrale fra Left cutter e Right cutter, scegliendo il punto [25,20] mm. Mantieni entrambi i tratti esterni e lascia i due cutter esattamente invariati. Usa il taglio nativo con i due cutter, non ricreare la linea. La revisione del taglio richiesto è accettata dal test sintetico. Non salvare file.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(), document: before.clone(), revision: app.revision, selected: vec![], epoch: 1, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.requires_review());
        assert_eq!(outcome.reply.operations.len(), 1);
        assert!(matches!(
            &outcome.reply.operations[0],
            crate::assistant::application::ApplicationStep::EditPath {
                edit: crate::commands::path_editing::Edit::Trim { .. },
                clear_manual_bridges: false,
                ..
            }
        ));
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected a prepared application document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert!(commits > 0);
    assert_eq!(app.doc.objects.len(), 4);
    let first = app
        .doc
        .objects
        .iter()
        .find(|object| object.id == original_id)
        .unwrap();
    let second = app
        .doc
        .objects
        .iter()
        .find(|object| {
            !before
                .objects
                .iter()
                .any(|original| original.id == object.id)
        })
        .unwrap();
    use kurbo::Shape;
    let first_bounds = first.path().bounding_box();
    let second_bounds = second.path().bounding_box();
    assert!((first_bounds.x0 - 10.).abs() < 1e-9 && (first_bounds.x1 - 20.).abs() < 1e-9);
    assert!((second_bounds.x0 - 30.).abs() < 1e-9 && (second_bounds.x1 - 40.).abs() < 1e-9);
    for object in &app.doc.objects {
        assert_eq!(object.location, before.objects[0].location);
        assert_eq!(object.layer_id, before.objects[0].layer_id);
    }
    for cutter in before
        .objects
        .iter()
        .filter(|object| object.id != original_id)
    {
        assert_eq!(
            app.doc
                .objects
                .iter()
                .find(|object| object.id == cutter.id)
                .unwrap(),
            cutter
        );
    }
    let after = app.doc.clone();
    assert_eq!(app.history.undo.len(), commits);
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex immutable-source effects qualification and usage"]
fn real_codex_updates_editable_effect_from_original_without_accumulation() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let original_id = app.doc.add(
        "Preserved rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [30., 40.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut commits = 0usize;
    let turn = ChatTurn {
        task: Default::default(),
        usage: usage.clone(),
        prompt: "Applica alla sagoma Preserved rectangle un effetto affine modificabile che trasli la sorgente locale di4mm a destra, preservando il posizionamento esterno dell’oggetto e la sorgente originale. Usa la sequenza effetti nativa, non il normale comando di spostamento. Attendi la vera ricevuta dell’applicazione. Poi aggiorna quello stesso effetto a7mm a destra rispetto alla sorgente ORIGINALE, non aggiungere altri7mm al risultato precedente. Rileggi gli effetti aggiornati prima della seconda modifica. Mantieni identità, proprietario e livello. Non salvare file, eseguire codice o operare macchine.".into(),
        history: vec![],
        snapshot: ChatSnapshot { project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(), document: before.clone(), revision: app.revision, selected: vec![], epoch: 1, invocation: 1, symbol_cache: None, images: Default::default(), attachments: Default::default(),},
        completed: vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        assert!(!outcome.reply.requires_review());
        assert_eq!(outcome.reply.operations.len(), 1);
        assert!(matches!(
            &outcome.reply.operations[0],
            crate::assistant::application::ApplicationStep::UpdateEffects { .. }
        ));
        let Some(PreparedDirect::Document {
            document,
            selection,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected a prepared application document".into());
        };
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        assert!(commits <= 2);
        use kurbo::Shape;
        let expected = if commits == 1 { 14. } else { 17. };
        assert_eq!(app.doc.objects[0].local_path().bounding_box().x0, expected);
        let Some(crate::document::ContentSource::Effects(saved)) =
            &app.doc.objects[0].content_source
        else {
            panic!("Effect stack not retained")
        };
        assert_eq!(saved.source_geometry, before.objects[0].geometry);
        assert_eq!(saved.source_origin, before.objects[0].origin);

        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert_eq!(commits, 2);
    assert_eq!(app.doc.objects.len(), 1);
    let edited = &app.doc.objects[0];
    assert_eq!(edited.id, original_id);
    assert_eq!(edited.location, before.objects[0].location);
    assert_eq!(edited.layer_id, before.objects[0].layer_id);
    assert_eq!(edited.placement, before.objects[0].placement);
    let after = app.doc.clone();
    assert_eq!(app.history.undo.len(), commits);
    for _ in 0..commits {
        app.undo_action();
    }
    assert_eq!(app.doc, before);
    for _ in 0..commits {
        app.redo_action();
    }
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex full native box parameters and exact history qualification"]
fn real_codex_creates_and_revises_native_box_with_complete_parameters() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let peer = app.doc.add(
        "Preserved rectangle",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [5., 5.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let mut commits = 0usize;
    let mut notice_count = 0usize;
    let turn=ChatTurn {
        task: Default::default(),
        usage:usage.clone(),
        prompt:"Crea una scatola nativa modificabile con dimensioni INTERNE80x60x35mm e materiale3mm, senza scomparti (compartments false,columns1,rows1,divider_height25), coperchio flat, nessun riferimento di montaggio, pannelli raggruppati. Leggi prima i default nativi completi; preserva tutti gli altri valori. Attendi la vera ricevuta di generazione. Poi rileggi la definizione e la versione della stessa famiglia e cambia SOLO width a75mm, conservando ogni altro parametro, identità dei pannelli e posizione nativa. Usa generate_box, non disegnare rettangoli equivalenti. Non aggiornare copie. Non salvare file né eseguire codice o operare macchine. Conserva il rettangolo preesistente.".into(),
        history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:1,invocation:1,symbol_cache:None,images:Default::default(),attachments:Default::default()},completed:vec![],
    };
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.requires_review());
        assert_eq!(outcome.reply.operations.len(), 1);
        assert!(matches!(
            &outcome.reply.operations[0],
            crate::assistant::application::ApplicationStep::GenerateBox { .. }
        ));
        let Some(PreparedDirect::Document {
            document,
            selection,
            notices,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected native box proposal".into());
        };
        notice_count += notices.len();
        println!(
            "reviewed_native_notices={}",
            serde_json::to_string(&notices).unwrap()
        );
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        assert!(commits <= 2);
        assert_eq!(
            app.doc.objects.iter().find(|object| object.id == peer),
            before.objects.iter().find(|object| object.id == peer)
        );
        let definition = &app.doc.box_families[0].definition;
        assert_eq!(definition.width, if commits == 1 { 80. } else { 75. });
        assert_eq!(definition.depth, 60.);
        assert_eq!(definition.height, 35.);
        assert_eq!(definition.thickness, 3.);
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert_eq!(commits, 2);
    assert_eq!(app.doc.box_families.len(), 1);
    let after = app.doc.clone();
    assert_eq!(app.history.undo.len(), 2);
    app.undo_action();
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    app.redo_action();
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits} native_notices={notice_count}",usage.requests.len());
}

#[test]
#[ignore = "Explicit real Codex reviewed nesting copy/move and usage qualification"]
fn real_codex_nests_copies_then_rearranges_only_copies_with_exact_history() {
    let _request_guard = crate::assistant::chat_transport::test_request_guard();
    let ctx = eframe::egui::Context::default();
    let mut app = crate::app::Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    let a = app.doc.add(
        "Nest A",
        crate::document::Geometry::Rectangle,
        [10., 20.],
        [20., 10.],
    );
    let b = app.doc.add(
        "Nest B",
        crate::document::Geometry::Rectangle,
        [70., 60.],
        [15., 10.],
    );
    app.doc.add(
        "Preserved peer",
        crate::document::Geometry::Rectangle,
        [170., 170.],
        [5., 5.],
    );
    let before = app.doc.clone();
    let usage = Arc::new(std::sync::Mutex::new(TurnUsage::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let events = std::sync::Mutex::new(Vec::new());
    let progress = |event| events.lock().unwrap().push(event);
    let stop = AtomicBool::new(false);
    let mut commits = 0usize;
    let mut copy_ids = Vec::new();
    let turn=ChatTurn{task:Default::default(),usage:usage.clone(),prompt:format!("Leggi le impostazioni native di nesting. Esegui nesting SOLO dei rettangoli Nest A(id{a}) e Nest B(id{b}) come COPIE su una nuova pagina, conservando tutti gli originali e Preserved peer. Distanza2mm, margine3mm, rotazione off, quantità1, massimo1pagina, non usare fori e non accettare risultati incompleti; cerca2secondi con durata custom, conserva memoria/tolleranza native. Usa solo nest_artwork. Attendi la vera ricevuta, poi rileggi gli ID delle nuove copie e RIDISPONI SOLO QUELLE nella loro pagina attiva, come originali di quel secondo nesting (destination active_page), con margine10mm e ogni altra impostazione invariata, ancora ricerca2secondi. Non generare altre copie, non salvare file o eseguire codice o operare macchine."),history:vec![],snapshot:ChatSnapshot{ project_source: None,
preferences: Default::default(), references: Default::default(), preparation: Default::default(), materials: Default::default(),document:before.clone(),revision:app.revision,selected:vec![],epoch:1,invocation:1,symbol_cache:None,images:Default::default(),attachments:Default::default()},completed:vec![]};
    let mut commit = |outcome: ChatOutcome| {
        assert!(outcome.reply.requires_review());
        assert_eq!(outcome.reply.operations.len(), 1);
        let crate::assistant::application::ApplicationStep::NestArtwork { settings, .. } =
            &outcome.reply.operations[0]
        else {
            panic!("Expected native nesting")
        };
        assert_eq!(settings.spacing_mm, 2.);
        assert_eq!(settings.edge_margin_mm, if commits == 0 { 3. } else { 10. });
        assert_eq!(
            settings.destination,
            if commits == 0 {
                crate::assistant::application::NestingDestination::NewPages
            } else {
                crate::assistant::application::NestingDestination::ActivePage
            }
        );
        assert_eq!(settings.quantity, 1);
        assert!(!settings.allow_incomplete && !settings.allow_parts_in_holes);
        let Some(PreparedDirect::Document {
            document,
            selection,
            notices,
            ..
        }) = outcome.prepared
        else {
            return Err("Expected native nesting proposal".into());
        };
        assert!(notices
            .iter()
            .any(|notice| notice.code == "nesting.verified_result"));
        println!(
            "reviewed_native_notices={}",
            serde_json::to_string(&notices).unwrap()
        );
        let revision = app.revision;
        app.publish_assistant_document(*document, selection)?;
        let changed = app.revision != revision;
        commits += usize::from(changed);
        assert!(commits <= 2);
        assert_eq!(app.doc.objects.len(), 5);
        for original in &before.objects {
            assert_eq!(
                app.doc
                    .objects
                    .iter()
                    .find(|object| object.id == original.id),
                Some(original)
            );
        }
        let ids = app
            .doc
            .objects
            .iter()
            .filter(|object| {
                !before
                    .objects
                    .iter()
                    .any(|original| original.id == object.id)
            })
            .map(|object| object.id)
            .collect::<Vec<_>>();
        if commits == 1 {
            copy_ids = ids;
        } else {
            assert_eq!(ids, copy_ids);
        }
        Ok(ChatHostReceipt {
            file_result: None,
            snapshot: ChatSnapshot {
                project_source: None,
                preferences: Default::default(),
                references: Default::default(),
                preparation: Default::default(),
                materials: Default::default(),
                document: app.doc.clone(),
                revision: app.revision,
                selected: app.selected_ids(),
                epoch: 1,
                invocation: 1,
                symbol_cache: None,
                images: Default::default(),
                attachments: Default::default(),
            },
            changed,
        })
    };
    let result = run_exchange_with_hooks(
        ChatConnection::codex(),
        turn,
        &cancel,
        |connection, input, scope, _images, _reads| {
            crate::assistant::chat_transport::generate_scoped(
                connection, input, None, &cancel, scope,
            )
        },
        Some(&mut commit),
        Some(crate::assistant::application::NestingHooks {
            stop: Some(&stop),
            progress: Some(&progress),
        }),
        None,
    )
    .unwrap();
    assert!(result.prepared.is_none());
    assert_eq!(commits, 2);
    assert_eq!(app.history.undo.len(), 2);
    assert_eq!(
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(
                event,
                crate::assistant::application::NestingProgress::Publish
            ))
            .count(),
        2
    );
    let after = app.doc.clone();
    app.undo_action();
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    app.redo_action();
    assert_eq!(app.doc, after);
    let usage = usage.lock().unwrap();
    let (input, output, cached, reported) = usage.totals();
    println!("workflow_requests={} reported_requests={reported} provider_input_tokens={input} provider_output_tokens={output} provider_cached_input_tokens={cached} committed_transactions={commits}",usage.requests.len());
}
