use super::*;
use crate::app::localization::{set_locale, UiLocale};
use eframe::egui::Pos2;

fn preparation_tree(
    ctx: &egui::Context,
    app: &mut Studio,
    events: Vec<egui::Event>,
) -> egui::accesskit::TreeUpdate {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
            events,
            ..Default::default()
        },
        |ctx| app.inspector(ctx),
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

fn named_node<'a>(
    tree: &'a egui::accesskit::TreeUpdate,
    name: &str,
) -> (egui::accesskit::NodeId, &'a egui::accesskit::Node) {
    let mut matches = tree
        .nodes
        .iter()
        .filter(|(_, node)| node.label() == Some(name));
    let (id, node) = matches.next().unwrap_or_else(|| panic!("Missing {name}"));
    assert!(matches.next().is_none(), "Ambiguous control {name}");
    (*id, node)
}

#[test]
fn preparation805_layer_readout_distinguishes_fractional_power_from_zero() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    set_locale(&ctx, UiLocale::English);
    for (power, expected) in [
        (0.4, "0.4%"),
        (0., "0%"),
        (0.1, "0.1%"),
        (37.25, "37.25%"),
        (100., "100%"),
    ] {
        app.doc.layers[0]
            .update_primary_stage(|recipe| recipe.power_percent = power)
            .unwrap();
        let before = app.doc.clone();
        let tree = preparation_tree(&ctx, &mut app, vec![]);
        let prefix = format!("Power · {expected} · ");
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.value().is_some_and(|s| s.starts_with(&prefix))),
            "{prefix}"
        );
        assert_eq!(app.doc, before);
    }
}

#[test]
fn preparation805_two_decimal_power_fits_on_one_line() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    crate::app::typography::configure(&ctx);
    set_locale(&ctx, UiLocale::Italian);
    app.edit_layer_table(app.doc.active_layer_id(), Some(LayerMode::Fill), None);
    app.doc.layers[0]
        .update_primary_stage(|recipe| recipe.power_percent = 37.25)
        .unwrap();
    for scale in [1.8, 1., 1.25, 2.] {
        ctx.set_pixels_per_point(scale);
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1366., 768.))),
                ..Default::default()
            },
            |ctx| app.inspector(ctx),
        );
        for label in ["37.25%", "Riempimento"] {
            assert!(
                frame.shapes.iter().any(|shape| matches!(
                    &shape.shape, egui::Shape::Text(t) if t.galley.text() == label
                        && !t.galley.elided && t.galley.rows.len() == 1
                )),
                "{label} truncated at {scale} pixels per point"
            );
        }
    }
}

#[test]
fn preparation805_quick_power_remains_visible_with_zero_display_decimals() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("sparkline-decimal-places"), 0_usize));
    app.doc.layers[0]
        .update_primary_stage(|recipe| recipe.power_percent = 0.4)
        .unwrap();
    let before = app.doc.clone();
    let frame = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
            ..Default::default()
        },
        |ctx| app.inspector(ctx),
    );
    assert!(frame
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text() == "0.4 %")));
    assert_eq!(app.doc, before);
}

#[test]
fn layer_editor_blocks_preparation_clicks_until_closed() {
    use egui::accesskit::{Action, ActionRequest};

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    set_locale(&ctx, UiLocale::English);
    let layer = app.doc.active_layer_id();
    let identity = crate::app::layers::identity_description(&ctx, app.doc.layer(layer).unwrap());
    let name = format!("Show artwork · does not change processing output · {identity}");
    let initial = preparation_tree(&ctx, &mut app, vec![]);
    let (id, node) = named_node(&initial, &name);
    assert!(!node.is_disabled());
    let click = egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target: id,
        data: None,
    });
    let before = app.doc.clone();
    app.open_layer_editor(layer);
    let blocked = preparation_tree(&ctx, &mut app, vec![click.clone()]);
    let (blocked_id, node) = named_node(&blocked, &name);
    assert_eq!(blocked_id, id);
    assert!(node.is_disabled());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.layer_editor = None;
    preparation_tree(&ctx, &mut app, vec![click]);
    assert!(!app.doc.layer(layer).unwrap().view_enabled);
    assert_eq!(app.history.undo.len(), 1);
}

#[test]
fn preparation_exposes_named_layer_controls_and_binds_their_actions_after_reorder() {
    use egui::accesskit::{Action, ActionRequest, Role, Toggled};

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    set_locale(&ctx, UiLocale::English);
    let first = app.doc.active_layer_id();
    app.doc.layers[0].name = "First drawing".to_owned();
    let second = app
        .doc
        .add_layer("Second recipe", [20, 40, 120], LayerMode::Line, 800., 15.)
        .unwrap();
    app.doc
        .add_processing_stage(
            second,
            1,
            "Second",
            crate::document::StageRecipe::line(800., 15.),
        )
        .unwrap();
    let reference = app
        .doc
        .resolve_palette_layer(crate::palette::PaletteKey::Tool1)
        .unwrap();
    app.doc.set_active_layer(first).unwrap();
    let first_name = format!(
        "Palette {} · First drawing",
        app.doc.layer(first).unwrap().palette_label()
    );
    let second_name = format!(
        "Layer {} · Second recipe",
        app.doc.layer(second).unwrap().palette_label()
    );
    let reference_name =
        crate::app::layers::identity_description(&ctx, app.doc.layer(reference).unwrap());
    let initial = preparation_tree(&ctx, &mut app, vec![]);
    let (_, badge) = named_node(&initial, &format!("{first_name} · Active layer"));
    assert_eq!(badge.role(), Role::Button);
    let (mode_id, mode) = named_node(&initial, &format!("Mode · {first_name}"));
    assert_eq!(mode.role(), Role::ComboBox);
    assert_eq!(mode.value(), Some("Line"));
    let (_, stage_editor) = named_node(
        &initial,
        &format!("Edit layers… · {second_name} · 2 stages"),
    );
    assert_eq!(stage_editor.role(), Role::Button);
    assert!(stage_editor.supports_action(Action::Click));
    let (_, reference_toggle) =
        named_node(&initial, &format!("Processing output · {reference_name}"));
    assert!(reference_toggle.is_disabled());
    assert_eq!(reference_toggle.toggled(), Some(Toggled::False));
    let (_, visibility) = named_node(
        &initial,
        &format!("Show artwork · does not change processing output · {first_name}"),
    );
    assert_eq!(visibility.toggled(), Some(Toggled::True));
    assert_eq!(
        named_node(&initial, "Increase · Speed").1.role(),
        Role::Button
    );
    assert!(initial.nodes.iter().any(|(_, node)| {
        node.role() == Role::SpinButton
            && initial.nodes.iter().any(|(id, caption)| {
                node.labelled_by().contains(id)
                    && caption.role() == Role::Label
                    && caption.value() == Some("Speed")
            })
    }));

    app.doc.reorder_layer(second, -1).unwrap();
    let before = app.doc.clone();
    let reordered = preparation_tree(&ctx, &mut app, vec![]);
    assert_eq!(
        named_node(&reordered, &format!("Mode · {first_name}")).0,
        mode_id
    );
    let (output_id, output) = named_node(&reordered, &format!("Processing output · {first_name}"));
    assert_eq!(output.role(), Role::CheckBox);
    assert_eq!(output.toggled(), Some(Toggled::True));
    preparation_tree(
        &ctx,
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target: output_id,
            data: None,
        })],
    );
    assert!(!app.doc.layer(first).unwrap().enabled);
    assert_eq!(app.doc.layer(second), before.layer(second));
    assert_eq!(app.doc.layer(reference), before.layer(reference));
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn table_mode_and_output_edits_preserve_artwork_and_each_undo_atomically() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, true, None);
    let id = app.doc.active_layer_id();
    let before = app.doc.clone();
    app.edit_layer_table(id, Some(LayerMode::Fill), None);
    assert_eq!(
        app.doc
            .layers
            .iter()
            .find(|layer| layer.id == id)
            .unwrap()
            .mode,
        LayerMode::Fill
    );
    assert_eq!(app.doc.objects, before.objects);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
    app.edit_layer_table(id, None, Some(false));
    assert!(
        !app.doc
            .layers
            .iter()
            .find(|layer| layer.id == id)
            .unwrap()
            .enabled
    );
    assert_eq!(app.doc.objects, before.objects);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn table_never_rewrites_multistage_program_or_enables_reference_output() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let id = app.doc.active_layer_id();
    app.doc
        .add_processing_stage(
            id,
            1,
            "Second",
            crate::document::StageRecipe::line(800., 15.),
        )
        .unwrap();
    let reference = app
        .doc
        .resolve_palette_layer(crate::palette::PaletteKey::Tool1)
        .unwrap();
    let before = app.doc.clone();
    app.edit_layer_table(id, Some(LayerMode::Image), None);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.edit_layer_table(reference, None, Some(true));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn layer_panel_879_reads_one_current_report_and_counts_both_layers_without_duplicates() {
    use crate::app::verification::REPORT_READS;
    use crate::document::Geometry;
    use crate::processing::verification::{Finding, Kind};
    use std::sync::{atomic::AtomicBool, Arc};
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let primary = app.doc.active_layer_id();
    let secondary = app
        .doc
        .resolve_palette_layer(crate::palette::PaletteKey::Red)
        .unwrap();
    let a = app
        .doc
        .add("Same", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let b = app
        .doc
        .add("Same", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let c = app
        .doc
        .add("Other", Geometry::Rectangle, [10., 10.], [20., 20.]);
    app.doc.assign_layer(&[c], secondary).unwrap();
    app.select_single(None);
    let before = app.doc.clone();
    let mut proof =
        crate::preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
    Arc::get_mut(&mut proof.plan).unwrap().verification.rows = vec![
        Finding {
            layer: primary,
            object: a,
            other: Some((primary, b)),
            kind: Kind::Duplicate,
        },
        Finding {
            layer: primary,
            object: a,
            other: Some((secondary, c)),
            kind: Kind::Duplicate,
        },
    ];
    app.install_daily_preview(&ctx, proof, app.revision, None)
        .unwrap();
    assert_eq!(app.layer_findings(primary), 2);
    assert_eq!(app.layer_findings(secondary), 1);
    let draw = |app: &mut Studio| {
        let output = ctx.run(Default::default(), |ctx| {
            REPORT_READS.set(0);
            egui::CentralPanel::default().show(ctx, |ui| {
                app.show_preparation_layers(ui, ctx, 300., false);
            });
        });
        let reads = REPORT_READS.get();
        let tree = output.platform_output.accesskit_update.unwrap();
        let prefix = format!("{} · ", text(&ctx, "verify.details"));
        let mut labels: Vec<_> = tree
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label()?.strip_prefix(&prefix).map(str::to_owned))
            .collect();
        labels.sort();
        (reads, labels)
    };
    let (fresh, labels) = draw(&mut app);
    assert_eq!(labels, ["1", "2"]);
    app.revision += 1;
    let (stale, labels) = draw(&mut app);
    assert!(labels.is_empty());
    assert_eq!((fresh, stale), (1, 1));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
}
