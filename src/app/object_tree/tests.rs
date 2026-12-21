use super::*;

#[test]
fn objects808_filter_keeps_ancestors_groups_and_duplicate_names() {
    let mut doc = Document::default();
    let a = doc.add("Test", Geometry::Rectangle, [1., 1.], [2., 2.]);
    let b = doc.add("Test", Geometry::Ellipse, [4., 1.], [2., 2.]);
    let g = doc.create_group(doc.active_page, "Frame", &[a, b]).unwrap();
    let mut key = Key::new(0, &doc);
    let list = |key: &Key| build(&doc, key, &AtomicBool::new(false)).unwrap();
    let layer = doc.layers[0].id;
    let group = Branch(layer, Some(g));
    assert_eq!(list(&key).count, 2);
    key.closed.insert(group);
    assert_eq!(list(&key).rows.len(), 2);
    key.query = format!("#{b}");
    let result = list(&key);
    assert_eq!(result.rows.len(), 3);
    assert_eq!(result.count, 1);
    key.query = "frame".into();
    assert_eq!(list(&key).rows.len(), 4);
    assert!(key.closed.contains(&group));
    assert!(build(&doc, &key, &AtomicBool::new(true)).is_none());
}

#[test]
fn objects808_dense_filter_and_active_page_are_bounded() {
    let mut doc = Document::default();
    let a = doc.add("Part", Geometry::Rectangle, [1., 1.], [1., 1.]);
    for i in 1..10000 {
        let mut o = doc.objects[0].clone();
        o.id = a + i;
        o.name = format!("plate {i}");
        doc.objects.push(o);
    }
    let mut key = Key::new(0, &doc);
    let all = build(&doc, &key, &AtomicBool::new(false)).unwrap();
    assert_eq!(all.count, 10000);
    key.query = "plate 9999".into();
    let subset = build(&doc, &key, &AtomicBool::new(false)).unwrap();
    assert_eq!(subset.rows.len(), 2);
    doc.active_page += 1;
    assert!(!key.current(0, &doc));
}

#[test]
fn objects808_layer_output_uses_history_and_select_preserves_group() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let a = app.doc.add("Part", Geometry::Rectangle, [1., 1.], [1., 1.]);
    let b = app.doc.add("Part", Geometry::Rectangle, [4., 1.], [1., 1.]);
    app.doc
        .create_group(app.doc.active_page, "Pair", &[a, b])
        .unwrap();
    let before = app.doc.clone();
    app.tree_action(Action::Pick(a, false, false));
    assert_eq!(app.selected_ids(), vec![a, b]);
    assert!(app.history.undo.is_empty());
    app.tree_action(Action::Visibility(app.doc.layers[0].id, false));
    assert!(app.selected_ids().is_empty());
    app.undo_action();
    assert_eq!(app.doc, before);
}
