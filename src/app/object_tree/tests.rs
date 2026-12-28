use super::*;

#[test]
fn outline_879_filter_checks_each_group_at_most_once_per_query() {
    let mut doc = Document::default();
    let ids: Vec<_> = (0..128)
        .map(|i| doc.add("Part", Geometry::Rectangle, [i as f64, 1.], [1., 1.]))
        .collect();
    let page = doc.active_page;
    let outer = doc.create_group(page, "Outer", &ids).unwrap();
    doc.create_subgroup(page, "Èlite", &ids[..96], Some(outer))
        .unwrap();
    let mut key = Key::new(9, &doc);
    let stop = AtomicBool::new(false);
    for (query, expected, scans) in [
        ("", 128, 0),
        ("part", 128, 0),
        ("missing", 0, 2),
        ("èlite", 96, 2),
        ("outer", 128, 1),
    ] {
        key.query = query.into();
        GROUP_MATCHES.set(0);
        let list = build(&doc, &key, &stop).unwrap();
        assert_eq!(list.count, expected, "{query}");
        let visible: Vec<_> = list
            .rows
            .iter()
            .filter_map(|row| match row {
                Item::Leaf(i, depth) => {
                    assert_eq!(*depth, if *i < 96 { 3 } else { 2 });
                    Some(doc.objects[*i].id)
                }
                Item::Header(Branch(_, group), _, _, _, depth) => {
                    assert_eq!(*depth, group.map_or(0, |id| doc.group_depth(id).unwrap()));
                    None
                }
            })
            .collect();
        assert_eq!(visible, ids[..expected], "{query}");
        assert_eq!(GROUP_MATCHES.get(), scans, "{query}");
    }
}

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

#[test]
fn objects_879_new_project_with_reused_ids_drops_filter_branches_and_old_worker() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let id = app
        .doc
        .add("Earlier", Geometry::Rectangle, [1., 1.], [2., 2.]);
    let mut key = Key::new(app.revision, &app.doc);
    key.closed.insert(Branch(app.doc.active_layer_id(), None));
    key.query = "earlier".to_owned();
    app.tree.query = key.query.clone();
    app.tree.key = Some(key);
    app.tree.last = Some(id);
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    app.tree.worker = Some(Worker {
        stop: Arc::clone(&stop),
        rx,
    });
    let mut next = Document::default();
    assert_eq!(next.active_page, app.doc.active_page);
    assert_eq!(next.active_job, app.doc.active_job);
    assert_eq!(
        id,
        next.add("Current", Geometry::Rectangle, [4., 4.], [2., 2.])
    );
    app.adopt_project(next, None);
    assert!(
        app.tree.query.is_empty(),
        "a filter from another project hides the new objects"
    );
    assert!(app.tree.key.is_none() && app.tree.last.is_none());
    assert!(app.tree.worker.is_none() && stop.load(Ordering::Acquire));
    assert!(tx.send(Some(List::default())).is_err());
    let list = build(
        &app.doc,
        &Key::new(app.revision, &app.doc),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(list.count, 1);
    assert_eq!(list.rows.len(), 2);
    assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    assert_eq!(app.doc, app.saved);
}
