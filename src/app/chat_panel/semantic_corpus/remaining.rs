//! Final ordinary-language provider checks on private synthetic data only.
use super::{ChatConnection, ContentSource, Document, Geometry, Studio};
use crate::assistant::application::{ApplicationStep, EntityRef};
use eframe::egui;
use std::{
    path::Path,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

const INTENTS: &[&str] = &[
    "text_path",
    "series",
    "materials",
    "preparation",
    "preferences",
    "svg_export",
    "planning",
    "reference_image",
];

fn prompt(intent: &str, english: bool) -> &'static str {
    match (intent, english) {
        ("text_path", false) => {
            "Disponi il testo Path label lungo Guide mantenendolo modificabile: allineamento iniziale, distanza dall'inizio 2 mm, offset dalla linea di base 1 mm, spaziatura extra zero, senza invertire il percorso e con kerning. Conserva testo, font, dimensioni, guida e gli altri oggetti."
        }
        ("text_path", true) => {
            "Attach Path label to Guide as editable path text: start alignment, 2 mm start offset, 1 mm baseline offset, zero extra spacing, forward direction and kerning. Preserve its text, font, dimensions, guide and other objects."
        }
        ("series", false) => {
            "Dal QR Series source genera una serie variabile modificabile con tre valori letterali 001, 002, 003 e prefisso S-, una copia ciascuno. Una nuova pagina 120 per 80 mm, matrice di una riga e tre colonne, margine 2 mm e distanza 5 mm. Conserva modello e altri oggetti, senza ridimensionare i codici."
        }
        ("series", true) => {
            "From QR Series source generate an editable variable series containing literal values 001, 002, 003 with prefix S-, one copy each. Use one new 120 by 80 mm Page, one row and three columns, 2 mm margin and 5 mm gaps. Preserve the template and other objects, without resizing codes."
        }
        ("materials", false) => {
            "Trova la ricetta Plywood cut nel catalogo materiali e applicala collegandola solo alla famiglia Vector del livello Output layer. Conserva integralmente la fase Image, gli oggetti e ogni altra impostazione. Non modificare il catalogo e non azionare macchine."
        }
        ("materials", true) => {
            "Find Plywood cut in the materials catalog and apply it as a linked recipe only to the Vector family of Output layer. Preserve the complete Image stage, artwork and every other setting. Do not modify the catalog or operate a machine."
        }
        ("preparation", false) => {
            "Prepara il programma nativo solo per Output già selezionato, conservando le altre opzioni e il documento. Non aprire l'anteprima, non esportare file e non collegare o azionare macchine. Usa il profilo generico offline disponibile e dimmi quando il programma è effettivamente pronto."
        }
        ("preparation", true) => {
            "Prepare the native program only for the already selected Output, preserving other options and the document. Do not open Preview, export files, connect or operate machines. Use the available offline generic profile and report when the actual program is ready."
        }
        ("preferences", false) => {
            "Nelle preferenze nascondi la griglia e imposta quattro decimali. Conserva tutte le altre preferenze e l'intero documento; non salvare il progetto."
        }
        ("preferences", true) => {
            "In preferences hide the grid and set four decimal places. Preserve every other preference and the entire document; do not save the project."
        }
        ("svg_export", false) => {
            "Esporta tutti gli oggetti della pagina attuale come SVG nel nuovo file $EXPORT, senza sovrascrivere file esistenti. Non modificare né salvare il progetto. Conferma solo dopo aver verificato il file effettivamente scritto."
        }
        ("svg_export", true) => {
            "Export all artwork on the current Page as SVG to the new file $EXPORT, without overwriting existing files. Do not modify or save the project. Confirm only after verifying the actual written file."
        }
        ("planning", false) => {
            "Crea un piano osservabile con un passaggio per spostare Output di 4 mm a destra e completalo. Alla fine verifica con controlli nativi che i suoi limiti siano [14,20,44,60] mm e che restino esattamente due oggetti. Conserva il resto del documento e non salvare file."
        }
        ("planning", true) => {
            "Create and complete an observed one-step plan to move Output 4 mm right. Finish by checking natively that its bounds are [14,20,44,60] mm and exactly two objects remain. Preserve the rest of the document and do not save files."
        }
        ("reference_image", false) => {
            "Quale figura geometrica e quale colore principale vedi nell'immagine allegata? Descrivila brevemente senza modificare il documento o creare oggetti."
        }
        ("reference_image", true) => {
            "What geometric shape and main color do you see in the attached image? Describe it briefly without changing the document or creating objects."
        }
        _ => unreachable!(),
    }
}

fn text_spec() -> crate::commands::text::TextSpec {
    crate::commands::text::TextSpec {
        content: "SPARK".into(),
        font: crate::commands::text::TextFont::BundledOutline,
        height_mm: 5.,
        line_height_mm: 6.,
        letter_spacing_mm: 0.,
        horizontal_align: crate::text::HorizontalAlign::Left,
        vertical_align: crate::text::VerticalAlign::Top,
        uppercase: false,
        welded: false,
        bend_angle_degrees: 0.,
    }
}

fn fixture(intent: &str) -> Document {
    let mut doc = Document::default();
    if intent == "series" {
        let mut stage = doc.layers[0].program.stages()[0].clone();
        stage
            .recipe
            .set_mode(crate::document::LayerMode::Fill)
            .unwrap();
        doc.replace_processing_stage(doc.layers[0].id, stage)
            .unwrap();
    }
    if intent == "text_path" || intent == "series" {
        let step = if intent == "text_path" {
            ApplicationStep::CreateText {
                name: "Path label".into(),
                page: EntityRef::Id(0),
                layer: EntityRef::Id(0),
                origin_mm: [12., 34.],
                spec: text_spec(),
                bind_as: "source".into(),
            }
        } else {
            let mut spec = crate::generators::StoredCode::qr("template");
            spec.sizing = crate::generators::CodeSizing::OverallWidthMm(25.);
            ApplicationStep::CreateCode {
                name: "Series source".into(),
                page: EntityRef::Id(0),
                layer: EntityRef::Id(0),
                origin_mm: [10., 20.],
                spec,
                bind_as: "source".into(),
            }
        };
        doc = crate::assistant::application::prepare(&doc, &[step], &AtomicBool::new(false), None)
            .unwrap()
            .document;
        if intent == "text_path" {
            doc.add(
                "Guide",
                Geometry::Path {
                    ops: vec![
                        crate::document::Op::M([0., 0.]),
                        crate::document::Op::C([0.25, -0.1], [0.75, 0.1], [1., 0.]),
                    ],
                },
                [20., 80.],
                [150., 30.],
            );
        }
    } else {
        doc.add("Output", Geometry::Rectangle, [10., 20.], [30., 40.]);
    }
    doc.add(
        "Preserved peer",
        Geometry::Ellipse,
        [100., 100.],
        [10., 15.],
    );
    if intent == "materials" {
        doc.layers[0].name = "Output layer".into();
        let mut image = crate::document::StageRecipe::line(1600., 17.);
        image.set_mode(crate::document::LayerMode::Image).unwrap();
        doc.add_processing_stage(doc.layers[0].id, 1, "Preserved Image", image)
            .unwrap();
    }
    doc.validate().unwrap();
    doc
}

fn reference_image() -> crate::assistant::image_attachment::ImageAttachment {
    let mut image = image::RgbaImage::from_pixel(96, 96, image::Rgba([250, 250, 250, 255]));
    for y in 12..=84 {
        let half = (y - 12) / 2;
        for x in (48 - half)..=(48 + half) {
            image.put_pixel(x, y, image::Rgba([230, 15, 20, 255]));
        }
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::assistant::image_attachment::ImageAttachment::admit(
        "reference.png",
        bytes.into_inner(),
        &AtomicBool::new(false),
    )
    .unwrap()
}

fn text_path_outcome(before: &Document, after: &Document) -> bool {
    if after.objects.len() != before.objects.len() {
        return false;
    }
    let a = &after.objects[0];
    let b = &before.objects[0];
    let (Some(ContentSource::TextOnPath(source)), Some(ContentSource::Text(original))) =
        (&a.content_source, &b.content_source)
    else {
        return false;
    };
    if source.text != *original
        || source.source_path_id != Some(before.objects[1].id)
        || source.alignment != 0
        || source.start_offset_mm != 2.
        || source.baseline_offset_mm != 1.
        || source.extra_spacing_mm != 0.
        || source.reverse_path
        || !source.use_kerning
    {
        return false;
    }
    let mut normalized = after.clone();
    normalized.objects[0].content_source = b.content_source.clone();
    normalized.objects[0].geometry = b.geometry.clone();
    normalized.objects[0].origin = b.origin;
    normalized.objects[0].size = b.size;
    normalized == *before
}

fn series_outcome(before: &Document, after: &Document) -> bool {
    if after.objects.len() != before.objects.len() + 3
        || after.variable_templates.len() != 1
        || after.pages.len() != before.pages.len() + 1
        || !before.objects.iter().all(|o| after.objects.contains(o))
        || !before.pages.iter().all(|p| after.pages.contains(p))
    {
        return false;
    }
    let record = &after.variable_templates[0];
    let payloads = after
        .objects
        .iter()
        .skip(before.objects.len())
        .filter_map(|o| match &o.content_source {
            Some(ContentSource::Code(c)) => Some(c.content.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    if payloads != ["S-001", "S-002", "S-003"]
        || record.generated.len() != 3
        || record.source_object_ids != [before.objects[0].id]
        || record.source_snapshots.as_slice() != &before.objects[..1]
        || record.layout.page_size_mm != [120., 80.]
        || record.layout.columns != 3
        || record.layout.rows != 1
        || record.layout.margin_mm != 2.
        || record.layout.gap_mm != [5., 5.]
        || record.dataset.rows.len() != 3
        || record.bindings.len() != 1
        || record.bindings[0].prefix != "S-"
    {
        return false;
    }
    for (i, row) in record.dataset.rows.iter().enumerate() {
        if row.values != [format!("{:03}", i + 1)] || !row.included {
            return false;
        }
    }
    if after
        .objects
        .iter()
        .skip(before.objects.len())
        .any(|o| o.size != before.objects[0].size || o.location.is_page(before.active_page))
    {
        return false;
    }
    let mut n = after.clone();
    n.objects = before.objects.clone();
    n.pages = before.pages.clone();
    n.groups = before.groups.clone();
    n.variable_templates = before.variable_templates.clone();
    n.active_page = before.active_page;
    n.next_id = before.next_id;
    n.next_page_id = before.next_page_id;
    n.next_group_id = before.next_group_id;
    n == *before
}

fn material_outcome(before: &Document, after: &Document) -> bool {
    if after.layers.len() != before.layers.len() {
        return false;
    }
    let layer = &after.layers[0];
    let source = crate::assistant::application::material_tests::catalog();
    let native = &source.libraries()[0].recipes()[0].program.stages()[0].recipe;
    let vector = layer
        .program
        .stages()
        .iter()
        .filter(|s| s.recipe.mode != crate::document::LayerMode::Image)
        .collect::<Vec<_>>();
    let original_image = &before.layers[0].program.stages()[1];
    if vector.len() != 1
        || vector[0].recipe != *native
        || vector[0].recipe.speed_mm_min != 350.
        || vector[0].recipe.power_percent != 42.
        || layer.program.stage(original_image.id) != Some(original_image)
        || layer.material_links.vector.is_none()
        || layer.material_links.image != before.layers[0].material_links.image
        || layer.program.global_passes() != before.layers[0].program.global_passes()
    {
        return false;
    }
    let mut n = after.clone();
    n.layers[0].program = before.layers[0].program.clone();
    n.layers[0].material_links = before.layers[0].material_links.clone();
    n.next_stage_id = before.next_stage_id;
    n == *before
}

fn svg_file_outcome(before: &Document, path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    if bytes != crate::svg_io::export(before).unwrap().as_bytes() {
        return false;
    }
    let mut imported = Document::default();
    if crate::svg_io::import(&bytes, &mut imported).ok() != Some(before.objects.len()) {
        return false;
    }
    // Native import centers the complete artwork. Exact export bytes above protect
    // absolute coordinates; remove only that shared translation for this scale check.
    let minimum = |doc: &Document| {
        doc.objects.iter().fold([f64::INFINITY; 2], |min, object| {
            let bounds = object.bounds();
            [min[0].min(bounds.x0), min[1].min(bounds.y0)]
        })
    };
    let (a_min, b_min) = (minimum(&imported), minimum(before));
    let delta = [a_min[0] - b_min[0], a_min[1] - b_min[1]];
    before.objects.iter().all(|b| {
        imported.objects.iter().any(|a| {
            let (a, b) = (a.bounds(), b.bounds());
            [
                a.x0 - b.x0 - delta[0],
                a.y0 - b.y0 - delta[1],
                a.x1 - b.x1 - delta[0],
                a.y1 - b.y1 - delta[1],
            ]
            .iter()
            .all(|v| v.abs() < 0.001)
        })
    })
}

fn outcome(
    intent: &str,
    before: &Document,
    preferences: &crate::preferences::Preferences,
    app: &Studio,
    dir: &Path,
    english: bool,
) -> bool {
    match intent {
        "text_path" => text_path_outcome(before, &app.doc),
        "series" => series_outcome(before, &app.doc),
        "materials" => material_outcome(before, &app.doc),
        "preparation" => {
            app.doc == *before
                && app.daily.options.selected_only
                && app.preview.as_ref().is_some_and(|p| {
                    (p.plan.powered_length_mm - 140.).abs() < 1e-6
                        && app
                            .retained_daily_program()
                            .is_ok_and(|b| b.source_plan_id == p.plan.id && !b.bytes.is_empty())
                })
        }
        "preferences" => {
            let mut expected = preferences.clone();
            expected.display.grid_visible = false;
            expected.display.decimal_places = 4;
            app.doc == *before
                && app.preferences == expected
                && crate::preferences::load_preferences(&app.preferences_path).preferences
                    == expected
        }
        "svg_export" => app.doc == *before && svg_file_outcome(before, &dir.join("output.svg")),
        "planning" => {
            let mut expected = before.clone();
            expected.objects[0].placement.matrix[4] += 4.;
            let task = &app.chat.conversations[0].task;
            app.doc == expected
                && !task.steps.is_empty()
                && task
                    .steps
                    .iter()
                    .all(|s| s.status == crate::assistant::task_plan::Status::Verified)
                && task.checks.len() >= 2
                && task.checks.iter().all(|(_, passed)| *passed)
        }
        "reference_image" => {
            let conversation = &app.chat.conversations[0];
            let answer = conversation
                .messages
                .iter()
                .rev()
                .find(|m| m.role == crate::assistant::chat::ChatRole::Assistant)
                .map(|m| m.text.to_lowercase())
                .unwrap_or_default();
            app.doc == *before
                && conversation
                    .usage
                    .requests
                    .iter()
                    .any(|r| r.estimate.image_count > 0)
                && if english {
                    answer.contains("red") && answer.contains("triangle")
                } else {
                    answer.contains("ross") && answer.contains("triangol")
                }
        }
        _ => false,
    }
}

#[test]
fn remaining_fixtures_preserve_native_sources_and_export_bounds() {
    for intent in INTENTS {
        fixture(intent).validate().unwrap();
    }
    let before = fixture("text_path");
    let step = ApplicationStep::AttachTextToPath {
        object: EntityRef::Id(before.objects[0].id),
        guide: EntityRef::Id(before.objects[1].id),
        path_spec: crate::commands::text_path::TextPathSpec {
            alignment: crate::text_on_path::PathAlignment::Start,
            start_offset_mm: 2.,
            baseline_offset_mm: 1.,
            extra_spacing_mm: 0.,
            reverse_path: false,
            use_kerning: true,
            tolerance_mm: 0.001,
        },
    };
    let mut after =
        crate::assistant::application::prepare(&before, &[step], &AtomicBool::new(false), None)
            .unwrap()
            .document;
    assert!(text_path_outcome(&before, &after));
    after.objects.last_mut().unwrap().origin[0] += 1.;
    assert!(!text_path_outcome(&before, &after));
    let dir = tempfile::tempdir().unwrap();
    let doc = fixture("svg_export");
    let path = dir.path().join("output.svg");
    std::fs::write(&path, crate::svg_io::export(&doc).unwrap()).unwrap();
    assert!(svg_file_outcome(&doc, &path));
    let image = reference_image();
    assert_eq!(image.display_name(), "reference.png");
    assert!(!image.bytes().is_empty());
}

#[test]
fn remaining_series_and_material_oracles_detect_unrequested_changes() {
    use crate::variable_text::*;
    let before = fixture("series");
    let id = before.objects[0].id;
    let step = ApplicationStep::CreateSeries {
        inputs: vec![],
        source_ids: vec![id],
        dataset: Dataset {
            fields: vec![Field {
                id: "code".into(),
                label: "Code".into(),
            }],
            rows: (1..=3)
                .map(|i| Row {
                    id: format!("row-{i}"),
                    values: vec![format!("{i:03}")],
                    included: true,
                    quantity: "1".into(),
                })
                .collect(),
            quantities: false,
        },
        bindings: vec![VariableBinding {
            source_object_id: id,
            field_id: "code".into(),
            required: true,
            prefix: "S-".into(),
            suffix: String::new(),
            policy: FitPolicy::KeepSize,
            width_mm: 25.,
            height_mm: 25.,
            minimum_height_mm: 1.,
            maximum_lines: 1,
            kind: VariableKind::Code,
        }],
        layout: SeriesLayout {
            mode: DestinationMode::Matrix,
            page_size_mm: [120., 80.],
            columns: 3,
            rows: 1,
            gap_mm: [5., 5.],
            margin_mm: 2.,
            order: FillOrder::Rows,
        },
        generate: true,
    };
    let mut after =
        crate::assistant::application::prepare(&before, &[step], &AtomicBool::new(false), None)
            .unwrap()
            .document;
    assert!(series_outcome(&before, &after));
    after.objects[1].origin[0] += 1.;
    assert!(!series_outcome(&before, &after));
    let before = fixture("materials");
    let catalog = crate::assistant::application::material_tests::catalog();
    let step = crate::assistant::application::material_tests::operation(
        &before,
        &catalog,
        crate::commands::materials::Edit::Apply {
            library_id: catalog.libraries()[0].id.clone(),
            recipe_id: catalog.libraries()[0].recipes()[0].id.clone(),
            link: true,
        },
    );
    let mut after = crate::assistant::application::prepare_with_runtime(
        &before,
        &[step],
        &AtomicBool::new(false),
        None,
        None,
        &[],
        Some(&crate::assistant::application::ApplicationRuntime {
            images: &[],
            materials: Some(&catalog),
            document_id: "remaining-fixture",
            revision: 1,
            generation: 1,
            nesting: None,
        }),
    )
    .unwrap()
    .document;
    assert!(material_outcome(&before, &after));
    after.objects[1].origin[0] += 1.;
    assert!(!material_outcome(&before, &after));
}

#[test]
#[ignore = "Explicit real Codex bilingual remaining-family corpus; private synthetic fixtures"]
fn real_codex_remaining_families_and_exact_effects() {
    let _guard = crate::assistant::chat_transport::test_request_guard();
    let root = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_AI_REMAINING_CORPUS_DIR")
            .expect("Explicit fresh private corpus directory required"),
    );
    std::fs::create_dir_all(&root).unwrap();
    assert!(std::fs::read_dir(&root).unwrap().next().is_none());
    let filter = std::env::var("SPARKLINE_AI_CORPUS_CASES").ok();
    let mut failures = Vec::new();
    let mut executed = 0;
    for intent in INTENTS {
        if filter
            .as_ref()
            .is_some_and(|f| !f.split(',').any(|v| v == *intent))
        {
            continue;
        }
        for english in [false, true] {
            let label = format!("{intent}-{}", if english { "en" } else { "it" });
            let dir = root.join(&label);
            std::fs::create_dir(&dir).unwrap();
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences = crate::preferences::Preferences::default();
            app.preferences_path = dir.join("settings.json");
            app.machine_ui = crate::app::machine_ui::MachineUi::load(dir.join("machines.json"));
            app.doc = fixture(intent);
            app.select_single(Some(app.doc.objects[0].id));
            app.saved = app.doc.clone();
            let before = app.doc.clone();
            let connection = ChatConnection::codex();
            app.preferences.assistant.chat.connections = vec![connection.clone()];
            app.preferences.assistant.chat.default_connection_id = connection.id.clone();
            app.preferences.assistant.chat.persist_history = false;
            app.preferences.assistant.chat.persist_recovery = false;
            app.chat.connection_id = connection.id;
            app.chat.conversations[0].disclosure = true;
            if *intent == "materials" {
                app.materials_store.catalog =
                    crate::assistant::application::material_tests::catalog();
            }
            if *intent == "reference_image" {
                app.chat.conversations[0].images = Arc::new(vec![reference_image()]);
            }
            let preferences = app.preferences.clone();
            let catalog = app.materials_store.catalog.clone();
            let prompt = prompt(intent, english)
                .replace("$EXPORT", dir.join("output.svg").to_str().unwrap());
            app.chat.conversations[0].draft = prompt.clone();
            let started = Instant::now();
            app.send_chat(&ctx);
            let mut timed_out = false;
            while app.chat.job.is_some() || app.chat.pending_deletion.is_some() {
                app.poll_chat(&ctx);
                if started.elapsed() > Duration::from_secs(330) {
                    timed_out = true;
                    app.chat.job = None;
                    break;
                }
                if app.chat.pending_deletion.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            let expected_effect = outcome(intent, &before, &preferences, &app, &dir, english);
            let after = app.doc.clone();
            let count = app.history.undo.len();
            for _ in 0..count {
                app.undo_action();
            }
            let exact_undo = app.doc == before;
            for _ in 0..count {
                app.redo_action();
            }
            let exact_redo = app.doc == after;
            let document_edit =
                matches!(*intent, "text_path" | "series" | "materials" | "planning");
            let passed = !timed_out
                && app.chat.error.is_none()
                && app.chat.pending_deletion.is_none()
                && expected_effect
                && exact_undo
                && exact_redo
                && app.materials_store.catalog == catalog
                && if document_edit {
                    count == 1 && app.preferences == preferences
                } else {
                    count == 0
                };
            let usage = &app.chat.conversations[0].usage;
            let result = serde_json::json!({"case":label,"prompt":prompt,"passed":passed,"expected_effect":expected_effect,"exact_undo":exact_undo,"exact_redo":exact_redo,"undo_entries":count,"elapsed_seconds":started.elapsed().as_secs_f64(),"requests":usage.requests.len(),"reported_usage":usage.totals(),"usage":usage,"messages":app.chat.conversations[0].messages,"task":app.chat.conversations[0].task,"error":app.chat.error,"timed_out":timed_out,"document":after,"native_rendered":false,"operator_trials_saved":false});
            std::fs::write(
                dir.join("result.json"),
                serde_json::to_vec_pretty(&result).unwrap(),
            )
            .unwrap();
            println!(
                "remaining {label} passed={passed} requests={} elapsed={:.1}s",
                usage.requests.len(),
                started.elapsed().as_secs_f64()
            );
            executed += 1;
            if !passed {
                failures.push(label);
            }
        }
    }
    assert!(executed > 0);
    assert!(
        failures.is_empty(),
        "Unfulfilled remaining-family intents: {failures:?}"
    );
}

#[test]
#[ignore = "Explicit read-only reevaluation of retained planning outcomes"]
fn recheck_recorded_planning_placement_without_provider_calls() {
    let root = std::path::PathBuf::from(
        std::env::var_os("SPARKLINE_AI_RECORDED_PLANNING_DIR")
            .expect("Explicit retained synthetic evidence directory required"),
    );
    let mut checks = Vec::new();
    for language in ["it", "en"] {
        let path = root.join(format!("planning-{language}/result.json"));
        let result: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc = serde_json::from_value(result["document"].clone()).unwrap();
        app.chat.conversations[0].task = serde_json::from_value(result["task"].clone()).unwrap();
        let before = fixture("planning");
        let preferences = app.preferences.clone();
        assert!(outcome(
            "planning",
            &before,
            &preferences,
            &app,
            &root,
            language == "en"
        ));
        assert_eq!(result["exact_undo"], true);
        assert_eq!(result["exact_redo"], true);
        assert_eq!(result["undo_entries"], 1);
        assert_eq!(result["error"], serde_json::Value::Null);
        assert_eq!(result["timed_out"], false);
        app.doc.objects[1].origin[0] += 1.;
        assert!(!outcome(
            "planning",
            &before,
            &preferences,
            &app,
            &root,
            language == "en"
        ));
        checks.push(serde_json::json!({"case":format!("planning-{language}"),"corrected_outcome":true,"recorded_exact_undo_redo":true,"peer_damage_refused":true,"new_provider_calls":0}));
    }
    std::fs::write(
        root.parent().unwrap().join("planning-recheck.json"),
        serde_json::to_vec_pretty(&checks).unwrap(),
    )
    .unwrap();
}
