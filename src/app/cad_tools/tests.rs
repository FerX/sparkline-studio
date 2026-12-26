use super::*;
use crate::palette::PaletteKey;

fn app() -> Studio {
    Studio::initialize(&egui::Context::default(), false, None)
}
fn at(x: f64, y: f64) -> Pick {
    Pick::at(Point::new(x, y))
}

#[test]
fn snap_toggle_preserves_the_line_start_and_records_the_file_setting_separately() {
    let ctx = egui::Context::default();
    let mut a = Studio::initialize(&ctx, false, None);
    let before = a.doc.clone();
    assert!(!key(&ctx, &mut a, Key::F3));
    a.activate_cad(Through);
    a.cad_step(at(12., 16.), true).unwrap();
    assert!(key(&ctx, &mut a, Key::F3));
    assert_eq!(a.cad.reference(), Some(Point::new(12., 16.)));
    let mut changed = before.clone();
    changed.snapping.enabled = !before.snapping.enabled;
    assert_eq!(a.doc, changed);
    assert_eq!(a.snap, changed.snapping.enabled);
    assert_eq!(a.history.undo.len(), 1);
    a.cad_step(at(30., 17.), true).unwrap();
    assert_eq!(a.doc.objects.len(), 1);
    a.undo_action();
    assert_eq!(a.doc, changed);
    a.undo_action();
    assert_eq!(a.doc, before);
    assert_eq!(a.snap, before.snapping.enabled);
}

#[test]
fn cad_first_point_override_matches_the_preview_and_releases_without_an_edit() {
    let ctx = egui::Context::default();
    ctx.set_os(egui::os::OperatingSystem::Mac);
    let mut a = Studio::initialize(&ctx, false, None);
    a.zoom = 1.;
    a.doc.snapping.grid = true;
    a.doc.snapping.grid_step_mm = 10.;
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(300., 200.));
    let pos = a.screen([13., 17.], rect);
    let raw = Point::new(13., 17.);
    let grid = Point::new(10., 20.);
    let held = snap_modifier::primary_test_modifiers();
    for configured in [false, true] {
        a.activate_cad(Through);
        a.snap = configured;
        a.doc.snapping.enabled = configured;
        let before = a.doc.clone();
        let normal = if configured { grid } else { raw };
        let temporary = if configured { raw } else { grid };
        for (modifiers, expected) in [
            (egui::Modifiers::NONE, normal),
            (held, temporary),
            (egui::Modifiers::NONE, normal),
        ] {
            a.cad_pointer(&ctx, rect, Some(pos), false, modifiers);
            assert_eq!(
                a.snap_feedback.map(|s| s.point),
                (expected == grid).then_some(grid)
            );
        }
        a.cad_pointer(&ctx, rect, Some(pos), true, held);
        assert_eq!(a.cad.reference(), Some(temporary));
        assert_eq!(
            a.cad_pick(&ctx, rect, pos, egui::Modifiers::NONE)
                .unwrap()
                .point,
            normal
        );
        assert_eq!(a.snap, configured);
        assert_eq!(a.doc, before);
        assert!(a.history.undo.is_empty());
    }
}

#[test]
fn axes_commit_both_guides_once_and_keep_the_work_layer_and_plan() {
    let mut a = app();
    let layer = a.doc.resolve_palette_layer(PaletteKey::Blue).unwrap();
    a.doc.set_active_layer(layer).unwrap();
    a.activate_cad(Axes);
    let before = a.doc.clone();
    a.cad_step(at(55., 51.), false).unwrap();
    assert_eq!(a.doc, before);
    assert_eq!(a.cad.preview.len(), 2);
    a.cad_step(at(55., 51.), true).unwrap();
    let after = a.doc.clone();
    assert_eq!(after.objects.len(), 2);
    assert_eq!(after.active_layer_id(), layer);
    for obj in &after.objects {
        let l = after.layer(obj.layer_id).unwrap();
        assert_eq!(l.palette_key, Some(PaletteKey::Tool1));
        assert!(!l.enabled && l.view_enabled);
    }
    assert_eq!(a.history.undo.len(), 1);
    a.undo_action();
    assert_eq!(a.doc, before);
    a.redo_action();
    assert_eq!(a.doc, after);
    a.activate_cad(Segment);
    a.cad_step(at(55., 51.), true).unwrap();
    assert_eq!(a.doc.objects[2].layer_id, layer);
    let cancel = AtomicBool::new(false);
    let plan = crate::processing::prepare(&a.doc, &cancel, |_, _| {}).unwrap();
    let mut work = a.doc.clone();
    work.objects.drain(..2);
    let clean = crate::processing::prepare(&work, &cancel, |_, _| {}).unwrap();
    assert_eq!(plan.data, clean.data);
    assert!(plan.powered_length_mm > 39.);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("axes.spark");
    crate::project_storage::save(&a.doc, &path, None, &cancel).unwrap();
    let reopened = crate::project_storage::load(&path, &cancel)
        .unwrap()
        .document;
    assert_eq!(reopened, a.doc);
}

#[test]
fn cad_repeats_until_cancel_preserves_values_and_rejects_bad_destinations() {
    let mut a = app();
    let start = a.doc.clone();
    a.activate_cad(Through);
    a.cad_step(at(11., 20.), true).unwrap();
    assert_eq!(a.cad_step(at(11., 20.), true), Err(Error::Degenerate));
    assert_eq!(a.doc, start);
    a.cad.values.angle = 25.;
    a.activate_cad(Segment);
    assert!(a.cad.picks.is_empty());
    a.cad_step(at(25., 20.), true).unwrap();
    a.cad_step(at(30., 25.), true).unwrap();
    assert_eq!(a.doc.objects.len(), 2);
    assert_eq!(a.cad.values.angle, 25.);
    assert_eq!(a.cad.recent, vec![Segment, Through]);
    let guide = a.doc.resolve_palette_layer(PaletteKey::Tool1).unwrap();
    a.doc.set_active_layer(guide).unwrap();
    assert_eq!(a.cad_step(at(7., 8.), true), Err(Error::WorkLayer));
    a.activate_cad(Axes);
    a.edit_layer_visibility(guide, false);
    assert_eq!(a.cad_step(at(7., 8.), true), Err(Error::Hidden));
    assert_eq!(a.doc.objects.len(), 2);
}

#[test]
fn picking_is_scoped_to_the_current_page() {
    let mut a = app();
    a.activate_cad(Axes);
    let pick = at(50., 50.);
    a.cad_step(pick, true).unwrap();
    assert!(commands::pick(&a.doc, pick.point, 1., Parallel).is_ok());
    let other = a
        .doc
        .add_page(a.doc.active_job, "B", [100., 90.], [410., 0.])
        .unwrap();
    a.doc.active_page = other;
    assert_eq!(
        commands::pick(&a.doc, pick.point, 1., Parallel),
        Err(Error::NeedLine)
    );
}

#[test]
fn circle_and_arc_roundtrip_preserves_native_extents_and_picking() {
    let mut a = app();
    a.activate_cad(Radius);
    a.cad_step(at(24., 51.), true).unwrap();
    assert_eq!(a.doc.objects[0].geometry, Geometry::Ellipse);
    a.activate_cad(Half);
    a.cad_step(at(0., 10.), true).unwrap();
    a.cad_step(at(20., 10.), true).unwrap();
    let check = |doc: &Document| {
        assert!(commands::pick(doc, Point::new(10., 20.), 0.1, Common).is_err());
        let Primitive::Round(r) = commands::pick(doc, Point::new(10., 0.), 0.1, Common).unwrap()
        else {
            panic!()
        };
        assert!(r.center.distance(Point::new(10., 10.)) < 1e-8);
        assert!((r.sweep - std::f64::consts::PI).abs() < 1e-9);
    };
    check(&a.doc);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("round.spark");
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&a.doc, &path, None, &cancel).unwrap();
    check(
        &crate::project_storage::load(&path, &cancel)
            .unwrap()
            .document,
    );
}

#[test]
fn exact_position_uses_the_same_frame_as_rulers() {
    let mut a = app();
    a.activate_cad(Horizontal);
    a.cad.values.exact = true;
    a.cad.values.y = 17.65;
    a.cad_step(at(22., 23.), true).unwrap();
    let displayed = a.page_device_point(a.doc.active_page, a.doc.objects[0].origin, false);
    assert!((displayed[1] - 17.65).abs() < 1e-8);
}

fn key(ctx: &egui::Context, a: &mut Studio, k: Key) -> bool {
    let mut consumed = false;
    let input = egui::RawInput {
        events: [true, false]
            .into_iter()
            .map(|pressed| egui::Event::Key {
                key: k,
                physical_key: Some(k),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect(),
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| consumed |= a.cad_shortcuts(ctx));
    consumed
}

#[test]
fn command_prefix_is_unique_dismissible_and_ignored_when_typing() {
    let ctx = egui::Context::default();
    let mut a = Studio::initialize(&ctx, false, None);
    let mut keys = std::collections::HashSet::new();
    for &(_, modes) in GROUPS {
        for &m in modes {
            assert!(keys.insert(info(m).1));
            assert_ne!(info(m).1, Key::G);
        }
    }
    assert!(key(&ctx, &mut a, Key::G));
    assert!(key(&ctx, &mut a, Key::L));
    assert_eq!(a.cad.mode, Through);
    a.cad_step(at(24., 12.), true).unwrap();
    assert!(key(&ctx, &mut a, Key::G));
    assert!(key(&ctx, &mut a, Key::Escape));
    assert!(a.cad.quick.is_none());
    assert_eq!(a.cad.picks.len(), 1);
    assert!(key(&ctx, &mut a, Key::Escape));
    assert!(a.cad.picks.is_empty());
    assert!(!key(&ctx, &mut a, Key::Escape));
    let mut buffer = String::new();
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.text_edit_singleline(&mut buffer).request_focus();
        });
    });
    assert!(!key(&ctx, &mut a, Key::G));
    assert!(a.cad.quick.is_none());
    assert_eq!(a.revision, 0);
}

mod sheets;

#[test]
fn command_prefix_selects_the_correct_left_rail_for_every_variant() {
    use crate::app::contextual_rail::Family;
    let ctx = egui::Context::default();
    let mut a = Studio::initialize(&ctx, false, None);
    let original = a.doc.clone();
    for &mode in GROUPS.iter().flat_map(|(_, modes)| *modes) {
        assert!(key(&ctx, &mut a, Key::G));
        assert!(key(&ctx, &mut a, info(mode).1));
        assert_eq!(a.cad.mode, mode);
        assert!(a.cad.quick.is_none());
        assert_eq!(
            a.contextual_family,
            Some(if mode.joint() {
                Family::Joinery
            } else {
                Family::Cad
            })
        );
    }
    assert_eq!(a.doc, original);
    assert!(a.history.undo.is_empty());
}

#[test]
fn fluid842_quick_reselection_keeps_cad_pick_and_closes_menu() {
    let ctx = egui::Context::default();
    let mut a = Studio::initialize(&ctx, false, None);
    a.activate_cad(Through);
    a.cad_step(at(12., 16.), true).unwrap();
    assert!(key(&ctx, &mut a, Key::G));
    assert!(key(&ctx, &mut a, info(Through).1));
    assert!(a.cad.quick.is_none());
    assert_eq!(a.cad.reference(), Some(Point::new(12., 16.)));
    assert!(a.construction_in_progress());
    a.activate_cad(Radius);
    assert!(a.cad.reference().is_none());
    assert!(a.history.undo.is_empty());
}
