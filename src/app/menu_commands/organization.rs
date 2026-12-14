//! Presentation-only partition of canonical snapshot nodes; no new command paths.
use super::*;

fn action(items: &mut Vec<Item>, action: Action) -> Item {
    let index = items
        .iter()
        .position(|item| item.action == Some(action))
        .expect("canonical menu action");
    items.remove(index)
}
fn group(items: &mut Vec<Item>, key: &str) -> Item {
    let index = items
        .iter()
        .position(|item| {
            item.submenu
                .as_ref()
                .is_some_and(|section| section.key == key)
        })
        .expect("canonical menu group");
    items.remove(index)
}
fn section(ctx: &egui::Context, key: &'static str, title: &str, items: Vec<Item>) -> Section {
    Section {
        key,
        title: localization::text(ctx, title),
        items,
    }
}
fn labeled_group(
    ctx: &egui::Context,
    key: &'static str,
    title: &str,
    icon: &str,
    items: Vec<Item>,
) -> Item {
    Item {
        action: None,
        target: None,
        revision: None,
        title: localization::text(ctx, title),
        enabled: items.iter().any(|item| item.enabled),
        checked: None,
        key: "",
        shift: false,
        separator_before: false,
        submenu: Some(section(ctx, key, title, items)),
        icon_png: Some(icons::menu_png(ctx, icon, true)),
    }
}

pub(super) fn organize(ctx: &egui::Context, mut snapshot: Snapshot) -> Snapshot {
    let mut roots = std::mem::take(&mut snapshot.sections).into_iter();
    let mut file = roots.next().expect("File");
    let mut edit = roots.next().expect("Edit");
    let workspace = roots.next().expect("Workspace");
    let mut view = roots.next().expect("View");
    let help = roots.next().expect("Help");
    debug_assert!(roots.next().is_none());

    let devices = action(&mut file.items, Action::Devices);
    let optimization = action(&mut file.items, Action::Optimization);
    let gcode = action(&mut file.items, Action::ReviewGcode);
    let preview = action(&mut view.items, Action::Preview);
    let measure = action(&mut view.items, Action::Measurement);
    let pan = action(&mut edit.items, Action::PanTool);
    let scissors = action(&mut edit.items, Action::ContinuousScissors);
    let rotation = action(&mut edit.items, Action::RotationHandles);
    let reset_rotation = action(&mut edit.items, Action::ResetRotationCentre);
    let processing = group(&mut edit.items, "menu.processing_layer");
    let (shapes, curves): (Vec<_>, Vec<_>) = group(&mut edit.items, "artwork.draw")
        .submenu
        .unwrap()
        .items
        .into_iter()
        .partition(|item| {
            matches!(
                item.action,
                Some(
                    Action::DrawRectangle
                        | Action::DrawCircle
                        | Action::DrawEllipse
                        | Action::DrawTriangle
                        | Action::DrawPentagon
                        | Action::DrawHexagon
                        | Action::DrawStar
                        | Action::DrawDualStar
                )
            )
        });
    let text = group(&mut edit.items, "menu.text");
    let image = group(&mut edit.items, "menu.image");
    let mut paths = group(&mut edit.items, "artwork.paths");
    paths.submenu.as_mut().unwrap().items.insert(0, scissors);
    paths.enabled = paths
        .submenu
        .as_ref()
        .unwrap()
        .items
        .iter()
        .any(|item| item.enabled);
    let copies = group(&mut edit.items, "artwork.copies_links");
    let geometry = group(&mut edit.items, "menu.geometry");
    let mut transform = group(&mut edit.items, "menu.transform");
    transform
        .submenu
        .as_mut()
        .unwrap()
        .items
        .splice(0..0, [rotation, reset_rotation]);
    let mut arrange = group(&mut edit.items, "menu.arrange");
    let mut generated = group(&mut edit.items, "menu.generate")
        .submenu
        .unwrap()
        .items;
    let calibration = action(&mut generated, Action::Calibration);
    let nesting = action(&mut generated, Action::Nesting);
    let cutout = action(&mut generated, Action::CreateUsableCutout);
    let no_go = action(&mut generated, Action::MakeNoGo);
    let restore_artwork = action(&mut generated, Action::RestoreNoGoArtwork);
    arrange.submenu.as_mut().unwrap().items.push(nesting);
    arrange.enabled = arrange
        .submenu
        .as_ref()
        .unwrap()
        .items
        .iter()
        .any(|item| item.enabled);
    let mut draw_items = vec![
        labeled_group(ctx, "menu.shapes", "menu.shapes", "rectangle", shapes),
        labeled_group(
            ctx,
            "menu.lines_curves",
            "menu.lines_curves",
            "polyline",
            curves,
        ),
        text,
    ];
    draw_items.extend(generated);
    view.items.insert(0, pan);
    view.items.push(measure);
    // Keep all unclassified future editing leaves visible in Edit.
    if let Some(select) = edit
        .items
        .iter_mut()
        .find(|item| item.action == Some(Action::SelectTool))
    {
        select.separator_before = true;
    }
    let mut machine = vec![
        devices,
        calibration,
        processing,
        optimization,
        preview,
        gcode,
    ];
    machine[2].separator_before = true;
    machine[4].separator_before = true;
    // Open recent and Close follow Open, before Save, with the same guards.
    let close = action(&mut file.items, Action::CloseWindow);
    file.items.insert(2, close);
    let recent = group(&mut file.items, "menu.open_recent");
    file.items.insert(2, recent);
    snapshot.sections = vec![
        file,
        edit,
        section(ctx, "draw", "menu.draw_root", draw_items),
        section(
            ctx,
            "object",
            "menu.object_root",
            vec![
                paths,
                geometry,
                transform,
                arrange,
                copies,
                image,
                no_go,
                restore_artwork,
                cutout,
            ],
        ),
        workspace,
        section(ctx, "machine", "menu.machine_root", machine),
        view,
        help,
    ];
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;
    fn inventory(snapshot: &Snapshot) -> serde_json::Value {
        fn rows(items: &[Item], path: &str, output: &mut Vec<serde_json::Value>) {
            for item in items {
                let path = format!("{path} > {}", item.title);
                output.push(serde_json::json!({"path":path,"action":item.action.map(|a|format!("{a:?}")),"target":item.target,"revision":item.revision,"enabled":item.enabled,"checked":item.checked,"shortcut":item.key,"shift":item.shift}));
                if let Some(section) = &item.submenu {
                    rows(&section.items, &path, output);
                }
            }
        }
        let mut output = Vec::new();
        for section in &snapshot.sections {
            rows(&section.items, &section.title, &mut output);
        }
        serde_json::json!(output)
    }
    #[test]
    fn organization483_preserves_every_leaf_and_exports_complete_inventory() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let _ = ctx.run(Default::default(), |_| {});
        let original = app.doc.clone();
        let mut exports = serde_json::Map::new();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for selected in [false, true] {
                app.select_single(selected.then_some(1));
                let before = app.menu_source_snapshot(&ctx, &app.menu_key(&ctx));
                let after = organize(&ctx, before.clone());
                assert!(after.actions().iter().any(|item| item.enabled));
                let mut old = before.actions().into_iter().cloned().collect::<Vec<_>>();
                let mut new = after.actions().into_iter().cloned().collect::<Vec<_>>();
                old.sort_by_key(|item| (item.action.unwrap() as usize, item.target));
                new.sort_by_key(|item| (item.action.unwrap() as usize, item.target));
                // Separators are presentation, every other leaf field is immutable.
                for item in old.iter_mut().chain(new.iter_mut()) {
                    item.separator_before = false;
                }
                assert_eq!(old, new);
                assert_eq!(before.application_settings, after.application_settings);
                fn reachable(items: &[Item]) {
                    for item in items {
                        if let Some(section) = &item.submenu {
                            assert_eq!(
                                item.enabled,
                                section.items.iter().any(|child| child.enabled),
                                "unreachable group {}",
                                item.title
                            );
                            reachable(&section.items);
                        }
                    }
                }
                for section in &after.sections {
                    reachable(&section.items);
                }
                exports.insert(
                    format!("{locale:?}-{selected}"),
                    serde_json::json!({"before":inventory(&before),"after":inventory(&after)}),
                );
            }
        }
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
        if let Ok(path) = std::env::var("SPARKLINE_MENU_INVENTORY") {
            std::fs::write(path, serde_json::to_vec_pretty(&exports).unwrap()).unwrap();
        }
    }
}
