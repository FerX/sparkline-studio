use super::*;
use crate::{
    app::layer_editor::LayerEditorAction,
    document::{Geometry, LayerMode},
    fill::FillMethod,
    preferences::Preferences,
};
use egui::{
    accesskit::{Action, ActionRequest, Role, TreeUpdate},
    Event, Key, Modifiers,
};
use std::time::{Duration, Instant};

fn setup() -> (egui::Context, LayerEditor, Document) {
    let mut doc = Document::default();
    doc.layers[0]
        .update_primary_stage(|recipe| {
            recipe.mode = LayerMode::Fill;
            recipe.fill.method = FillMethod::Pattern;
        })
        .unwrap();
    doc.add("Panel", Geometry::Rectangle, [8., 12.], [83., 63.]);
    let editor = LayerEditor::new(
        1,
        &doc.layers,
        None,
        &Preferences::default(),
        doc.next_stage_id,
    )
    .unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    (ctx, editor, doc)
}

fn frame(
    ctx: &egui::Context,
    editor: &mut LayerEditor,
    doc: &Document,
    events: Vec<Event>,
) -> TreeUpdate {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1100., 640.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            assert!(matches!(
                editor.show_with_page(ctx, Some(doc)),
                LayerEditorAction::None
            ));
        },
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

fn press(ctx: &egui::Context, editor: &mut LayerEditor, doc: &Document, key: &str) {
    frame(ctx, editor, doc, vec![]);
    let nodes = frame(ctx, editor, doc, vec![]).nodes;
    let target = nodes
        .iter()
        .find(|(_, n)| n.role() == Role::Button && n.label() == Some(tr(ctx, key).as_str()))
        .unwrap_or_else(|| panic!("no button for {key}"))
        .0;
    frame(
        ctx,
        editor,
        doc,
        vec![Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })],
    );
}

fn wait(ctx: &egui::Context, editor: &mut LayerEditor, doc: &Document) -> Arc<Result<Drawing>> {
    let start = Instant::now();
    loop {
        frame(ctx, editor, doc, vec![]);
        if let Some(result) = &editor.pattern_preview.current {
            return Arc::clone(result);
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    }
}

#[test]
fn motif816_enlarge_zoom_fit_edit_return_and_escape_keep_only_the_draft() {
    let (ctx, mut editor, doc) = setup();
    let before = doc.clone();
    let source = wait(&ctx, &mut editor, &doc);
    let drawing = source.as_ref().as_ref().unwrap();
    assert!(!drawing.sample);
    assert_eq!(drawing.bounds, doc.objects[0].bounds());
    press(&ctx, &mut editor, &doc, "motif.enlarge");
    assert!(editor.pattern_preview.expanded);
    for _ in 0..3 {
        frame(&ctx, &mut editor, &doc, vec![]);
    }
    frame(
        &ctx,
        &mut editor,
        &doc,
        vec![
            Event::PointerMoved(egui::pos2(740., 300.)),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., 100.),
                modifiers: Modifiers::NONE,
            },
        ],
    );
    assert!(editor.pattern_preview.zoom > 1.);
    let start = egui::pos2(740., 300.);
    let end = start + egui::vec2(34., -22.);
    let click = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    let pan = editor.pattern_preview.pan;
    frame(&ctx, &mut editor, &doc, vec![click(start, true)]);
    frame(&ctx, &mut editor, &doc, vec![Event::PointerMoved(end)]);
    frame(&ctx, &mut editor, &doc, vec![click(end, false)]);
    assert_ne!(pan, editor.pattern_preview.pan);
    assert!(Arc::ptr_eq(
        &source,
        editor.pattern_preview.current.as_ref().unwrap()
    ));
    press(&ctx, &mut editor, &doc, "motif.view_fit");
    assert_eq!(editor.pattern_preview.zoom, 1.);
    let field = ctx
        .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(("recipe-field-test", "motif.scale"))))
        .unwrap();
    let pos = field.center();
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut editor,
            &doc,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    frame(
        &ctx,
        &mut editor,
        &doc,
        vec![
            key(Key::A, Modifiers::COMMAND),
            Event::Text("150".to_owned()),
        ],
    );
    frame(
        &ctx,
        &mut editor,
        &doc,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    let stage = &editor.drafts[0].stages[0];
    assert_eq!(stage.recipe.fill.pattern.size_mm, 15.);
    let edited = wait(&ctx, &mut editor, &doc);
    assert!(!Arc::ptr_eq(&source, &edited));
    assert!(edited.is_ok());
    press(&ctx, &mut editor, &doc, "motif.view_back");
    assert!(!editor.pattern_preview.expanded);
    for _ in 0..3 {
        frame(&ctx, &mut editor, &doc, vec![]);
    }
    let panel = ctx
        .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("motif-view-rect")))
        .unwrap();
    let pos = panel.center();
    for down in [true, false] {
        frame(
            &ctx,
            &mut editor,
            &doc,
            vec![Event::PointerMoved(pos), click(pos, down)],
        );
    }
    assert!(editor.pattern_preview.expanded);
    frame(&ctx, &mut editor, &doc, vec![]);
    frame(
        &ctx,
        &mut editor,
        &doc,
        vec![key(Key::Escape, Modifiers::NONE)],
    );
    assert!(!editor.pattern_preview.expanded);
    assert_eq!(
        editor.materialize().unwrap()[0]
            .primary_stage()
            .fill
            .pattern
            .size_mm,
        15.
    );
    assert_eq!(doc, before);
}

#[test]
fn motif816_sample_only_without_vectors_and_invalidated_on_new_specification() {
    let (ctx, mut editor, mut doc) = setup();
    let cancel = AtomicBool::new(false);
    let fill = doc.layers[0].primary_stage().fill.clone();
    let sample = render(snapshot(None, doc.layers[0].id), &fill, &cancel).unwrap();
    assert!(sample.sample);
    assert_eq!(sample.bounds, Rect::new(0., 0., 60., 40.));
    doc.objects[0].visible = false;
    assert!(
        wait(&ctx, &mut editor, &doc)
            .as_ref()
            .as_ref()
            .unwrap()
            .sample
    );
    let draft = &mut editor.drafts[0];
    draft.stages[0].recipe.fill.angle_degrees = 42.;
    assert!(!editor.pattern_preview.matches(&draft.stages[0]));
    editor.pattern_preview.prepare(&ctx, Some(&doc), draft);
    assert!(editor.pattern_preview.current.is_none());
    draft.stages[0].recipe.fill.pattern.gap_mm = 5.;
    editor.pattern_preview.prepare(&ctx, Some(&doc), draft);
    assert!(editor.pattern_preview.current.is_none());
    assert!(wait(&ctx, &mut editor, &doc).is_ok());
    assert_eq!(
        editor.pattern_preview.spec.as_ref().unwrap().pattern.gap_mm,
        5.
    );
    editor.drafts[0].stages[0].recipe.fill.method = FillMethod::Scan;
    frame(&ctx, &mut editor, &doc, vec![]);
    assert!(editor.pattern_preview.current.is_none());
    assert!(!editor.open_pattern_preview());
}
