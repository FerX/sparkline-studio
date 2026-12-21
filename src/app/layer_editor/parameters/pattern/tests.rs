use super::super::{FieldAxis, FillMethod, LayerMode, StageRecipe};
use super::*;
use crate::app::localization::{set_locale, UiLocale};
use crate::fill::pattern::Motif;
use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};

fn recipe() -> StageRecipe {
    let mut recipe = StageRecipe::line(900., 20.);
    recipe.set_mode(LayerMode::Fill).unwrap();
    recipe.fill.method = FillMethod::Pattern;
    recipe.fill.pattern.motif = Motif::Stars;
    recipe.fill.pattern.size_mm = 15.;
    recipe
}

fn frame(
    ctx: &egui::Context,
    recipe: &mut StageRecipe,
    events: Vec<egui::Event>,
) -> (TreeUpdate, TileAction) {
    let mut upload = TileAction::None;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(735., 470.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let axis = FieldAxis::measure(ui).fitted(ui.available_width());
                let action = super::super::show(ui, recipe, None, axis);
                if action != TileAction::None {
                    upload = action;
                }
            });
        },
    );
    (output.platform_output.accesskit_update.unwrap(), upload)
}

fn click(target: egui::accesskit::NodeId) -> Vec<egui::Event> {
    vec![egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Click,
        target,
        data: None,
    })]
}

#[test]
fn motif815_illustrated_button_and_svg_upload_are_independent_in_both_languages() {
    for locale in [UiLocale::Italian, UiLocale::English] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        set_locale(&ctx, locale);
        let mut recipe = recipe();
        let before = recipe.clone();
        frame(&ctx, &mut recipe, vec![]);
        let (closed, action) = frame(&ctx, &mut recipe, vec![]);
        assert_eq!(action, TileAction::None);
        assert!(closed
            .nodes
            .iter()
            .all(|(_, n)| n.label() != Some(tr(&ctx, "motif.waves").as_str())));
        for (key, want) in [
            ("motif.stars", TileAction::Library),
            ("motif.import", TileAction::File),
            ("motif.enlarge", TileAction::Preview),
        ] {
            let target = closed
                .nodes
                .iter()
                .find(|(_, n)| {
                    n.role() == Role::Button && n.label() == Some(tr(&ctx, key).as_str())
                })
                .unwrap()
                .0;
            assert_eq!(frame(&ctx, &mut recipe, click(target)).1, want);
        }
        assert_eq!(before, recipe);
    }
}

fn type_value(ctx: &egui::Context, recipe: &mut StageRecipe, field: &str, number: &str) {
    let rect = ctx
        .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(("recipe-field-test", field))))
        .expect("visible field");
    let pos = rect.center();
    for pressed in [true, false] {
        frame(
            ctx,
            recipe,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    let key = |key, modifiers| egui::Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    };
    frame(
        ctx,
        recipe,
        vec![
            key(egui::Key::A, egui::Modifiers::COMMAND),
            egui::Event::Text(number.into()),
        ],
    );
    frame(
        ctx,
        recipe,
        vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    frame(ctx, recipe, vec![]);
}

#[test]
fn motif815_typing_scale_or_size_keeps_the_same_tile_without_rounding() {
    use crate::fill::pattern::SvgTile;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut recipe = recipe();
    let svg = SvgTile::parse(
        br#"<svg viewBox="0 0 20 10"><path d="M0 0L20 10"/></svg>"#,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    let strokes = svg
        .strokes(10., &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    assert_eq!(strokes, vec![vec![[0., 0.25], [1., 0.75]]]);
    recipe.fill.pattern.svg = Some(svg.clone());
    recipe.fill.angle_degrees = 26.;
    recipe.fill.pattern.size_mm = 12.345678912;
    let before = recipe.clone();
    for _ in 0..4 {
        frame(&ctx, &mut recipe, vec![]);
    }
    assert_eq!(before, recipe);
    type_value(&ctx, &mut recipe, "motif.gap", "2");
    type_value(&ctx, &mut recipe, "layer_editor.angle", "32");
    type_value(&ctx, &mut recipe, "motif.scale", "125");
    assert_eq!(recipe.fill.pattern.pitch_mm(), 14.5);
    assert_eq!(recipe.fill.pattern.size_mm, 12.5);
    type_value(&ctx, &mut recipe, "motif.size", "7.5");
    assert_eq!(recipe.fill.pattern.scale_percent(), 75.);
    assert_eq!(recipe.fill.pattern.svg, Some(svg));
    assert_eq!(recipe.fill.angle_degrees, 32.);
    assert_eq!(recipe.fill.pattern.gap_mm, 2.);
    assert_eq!(recipe.fill.pattern.pitch_mm(), 9.5);
}

#[test]
fn motif815_scaled_svg_stays_uniform_and_the_native_tile_format_is_unchanged() {
    let mut tile = Tile::default();
    assert_eq!(tile.scale_percent(), 100.);
    for (p, mm) in [
        (1., 0.1),
        (50., 5.),
        (100., 10.),
        (175., 17.5),
        (100_000., 10_000.),
    ] {
        tile.set_scale_percent(p);
        assert_eq!(tile.size_mm, mm);
        assert_eq!(tile.scale_percent(), p);
    }
    let before = tile.clone();
    for p in [f64::NAN, f64::INFINITY, 0., -50., 100_001.] {
        tile.set_scale_percent(p);
        assert_eq!(tile, before);
    }
    let json = serde_json::to_value(&tile).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"motif":"diamonds","size_mm":10000.})
    );
}
