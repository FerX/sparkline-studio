use super::*;
use crate::app::node_editor::arrangement::tests::{fixture, selected, wait};

fn nodes(app: &Studio) -> Vec<usize> {
    app.node_editor
        .as_ref()
        .unwrap()
        .objects()
        .map(|(_, m, _)| m.subpaths()[0].nodes.len())
        .collect()
}

#[test]
fn midpoints_are_simplified_away_in_one_undoable_step_with_a_reported_bound() {
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (0, 2), (1, 0), (1, 2)]);
    start_bulk(&mut app, selected::Operation::InsertMidpoints).unwrap();
    wait(&mut app);
    assert_eq!(nodes(&app), [6, 6]);
    let dense = app.doc.clone();
    let before_undo = app.history.undo.len();
    // Select everything: the four corners of each rectangle must survive.
    app.node_editor
        .as_mut()
        .unwrap()
        .each_object(|e| e.selected = (0..6).map(|index| NodeId { subpath: 0, index }).collect());
    start_refine(&mut app, refining::Operation::Simplify { tolerance: 0.01 }).unwrap();
    assert_eq!(app.doc, dense);
    wait(&mut app);
    assert_eq!(nodes(&app), [4, 4]);
    assert_eq!(app.history.undo.len(), before_undo + 1);
    assert!(
        app.notice.contains('4') && app.notice.contains("0.000"),
        "{}",
        app.notice
    );
    assert!(app
        .node_editor
        .as_ref()
        .unwrap()
        .objects()
        .all(|(_, _, ids)| ids.len() == 4));
    let after = app.doc.clone();
    app.node_workbench_history(false);
    assert_eq!(app.doc, dense);
    app.node_workbench_history(true);
    assert_eq!(app.doc, after);
}

#[test]
fn strict_removal_of_a_corner_refuses_with_the_measure_and_changes_nothing() {
    let mut app = fixture();
    selected(&mut app, &[(0, 1)]);
    let before = app.doc.clone();
    start_refine(
        &mut app,
        refining::Operation::RemoveKeepingShape { tolerance: 0.05 },
    )
    .unwrap();
    wait(&mut app);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert_eq!(nodes(&app), [4, 4]);
    let error = app.node_editor.as_ref().unwrap().error.clone().unwrap();
    assert!(
        error.contains("mm") && !error.contains("{value}"),
        "{error}"
    );
}

#[test]
fn mirror_swaps_selected_nodes_across_owners_and_defect_search_only_selects() {
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (1, 1)]);
    let points = |app: &Studio| -> Vec<Point> {
        app.node_editor
            .as_ref()
            .unwrap()
            .objects()
            .flat_map(|(_, m, ids)| ids.iter().map(|id| m.node(*id).unwrap().anchor))
            .collect()
    };
    let before = points(&app);
    start_refine(&mut app, refining::Operation::MirrorHorizontal).unwrap();
    wait(&mut app);
    let after = points(&app);
    assert_eq!(app.history.undo.len(), 1);
    assert!((after[0].x - before[1].x).abs() < 1e-9 && (after[1].x - before[0].x).abs() < 1e-9);
    assert_eq!((after[0].y, after[1].y), (before[0].y, before[1].y));

    let document = app.doc.clone();
    start_refine(&mut app, refining::Operation::FindDefects).unwrap();
    wait(&mut app);
    assert_eq!(app.doc, document);
    assert_eq!(app.history.undo.len(), 1);
    // No open ends or coincident nodes, so the selection is kept; the mirrored
    // spans cross each other and the view is brought onto those crossings.
    assert!(app.fit_area.is_some(), "{}", app.notice);
    assert_eq!(points(&app), after);
    assert!(!app.notice.contains('{'), "{}", app.notice);
}

/// Moves the second rectangle so that it crosses the first at two points.
fn crossing_fixture() -> Studio {
    let mut app = fixture();
    let editor = app.node_editor.as_mut().unwrap();
    let first = editor.objects().next().map(|(_, m, _)| m.clone()).unwrap();
    let mut owner = 0;
    editor.each_object(|e| {
        if owner == 1 {
            let mut moved = first.clone();
            let ids = (0..4).map(|index| NodeId { subpath: 0, index }).collect();
            moved
                .transform_nodes(&ids, kurbo::Affine::translate((10., 10.)))
                .unwrap();
            e.model = moved;
        }
        e.selected = (0..4).map(|index| NodeId { subpath: 0, index }).collect();
        owner += 1;
    });
    app.node_workbench_sync();
    wait(&mut app);
    app
}

#[test]
fn crossing_nodes_and_division_publish_once_and_defects_count_the_crossings() {
    let mut app = crossing_fixture();
    app.fit = false;
    start_refine(&mut app, refining::Operation::FindDefects).unwrap();
    wait(&mut app);
    // The two crossings are framed: 10 mm apart on each axis, with a margin.
    let area = app.fit_area.expect("found defects are framed");
    assert!(app.fit);
    assert_eq!(app.node_editor.as_ref().unwrap().crossing_marks.len(), 2);
    assert!((area.width() - 13.).abs() < 1e-6 && (area.height() - 13.).abs() < 1e-6);
    assert!(
        app.notice.contains('2') && !app.notice.contains('{'),
        "{}",
        app.notice
    );

    let undo = app.history.undo.len();
    start_refine(&mut app, refining::Operation::Crossings { divide: false }).unwrap();
    wait(&mut app);
    assert_eq!(nodes(&app), [6, 6]);
    assert_eq!(app.history.undo.len(), undo + 1);
    // The marks belonged to the geometry before this change.
    assert!(app.node_editor.as_ref().unwrap().crossing_marks.is_empty());
    assert!(
        app.notice.contains('4') && !app.notice.contains('{'),
        "{}",
        app.notice
    );
    let editor = app.node_editor.as_ref().unwrap();
    assert!(editor.objects().all(|(_, _, ids)| ids.len() == 2));

    // The crossings have nodes now: a second run changes nothing.
    let document = app.doc.clone();
    app.node_editor
        .as_mut()
        .unwrap()
        .each_object(|e| e.selected = (0..6).map(|index| NodeId { subpath: 0, index }).collect());
    start_refine(&mut app, refining::Operation::Crossings { divide: true }).unwrap();
    wait(&mut app);
    assert_eq!(app.doc, document);
    assert_eq!(app.history.undo.len(), undo + 1);
    assert!(!app.notice.contains('{'), "{}", app.notice);
}

#[test]
fn division_opens_both_rectangles_in_one_undoable_step() {
    let mut app = crossing_fixture();
    let undo = app.history.undo.len();
    start_refine(&mut app, refining::Operation::Crossings { divide: true }).unwrap();
    wait(&mut app);
    let editor = app.node_editor.as_ref().unwrap();
    let pieces: Vec<_> = editor
        .objects()
        .map(|(_, m, ids)| {
            (
                m.subpaths().len(),
                m.subpaths().iter().all(|p| !p.closed),
                ids.len(),
            )
        })
        .collect();
    assert_eq!(pieces, [(2, true, 4), (2, true, 4)]);
    assert_eq!(app.history.undo.len(), undo + 1);

    // One selected node selects no span: refused before any work.
    let mut app = crossing_fixture();
    selected(&mut app, &[(0, 0)]);
    assert!(
        start_refine(&mut app, refining::Operation::Crossings { divide: false }).is_err() || {
            wait(&mut app);
            nodes(&app) == [4, 4]
        }
    );
}

#[test]
fn spans_are_duplicated_and_extracted_inside_their_owner_in_one_undoable_step() {
    let mut app = fixture();
    // Nodes 0, 1 and 2 of the first rectangle: two consecutive spans.
    selected(&mut app, &[(0, 0), (0, 1), (0, 2)]);
    let undo = app.history.undo.len();
    let objects = app.doc.objects.len();
    start_refine(&mut app, refining::Operation::DuplicateSpans).unwrap();
    wait(&mut app);
    let shape = |app: &Studio| -> Vec<Vec<(usize, bool)>> {
        app.node_editor
            .as_ref()
            .unwrap()
            .objects()
            .map(|(_, m, _)| {
                m.subpaths()
                    .iter()
                    .map(|p| (p.nodes.len(), p.closed))
                    .collect()
            })
            .collect()
    };
    assert_eq!(shape(&app), [vec![(4, true), (3, false)], vec![(4, true)]]);
    assert_eq!(app.doc.objects.len(), objects);
    assert_eq!(app.history.undo.len(), undo + 1);
    assert!(
        app.notice.contains('2') && !app.notice.contains('{'),
        "{}",
        app.notice
    );
    let chosen: Vec<usize> = app
        .node_editor
        .as_ref()
        .unwrap()
        .objects()
        .map(|(_, _, ids)| ids.iter().filter(|id| id.subpath == 1).count())
        .collect();
    assert_eq!(chosen, [3, 0]);

    let mut app = fixture();
    selected(&mut app, &[(0, 0), (0, 1), (0, 2)]);
    let undo = app.history.undo.len();
    start_refine(&mut app, refining::Operation::ExtractSpans).unwrap();
    wait(&mut app);
    assert_eq!(shape(&app), [vec![(3, false), (3, false)], vec![(4, true)]]);
    assert_eq!(app.history.undo.len(), undo + 1);
    assert!(
        app.notice.contains('2') && !app.notice.contains('{'),
        "{}",
        app.notice
    );

    // Two nodes that share no span: reported, nothing changes.
    let mut app = fixture();
    selected(&mut app, &[(0, 0), (0, 2)]);
    let document = app.doc.clone();
    start_refine(&mut app, refining::Operation::ExtractSpans).unwrap();
    wait(&mut app);
    assert_eq!(app.doc, document);
    assert!(!app.notice.contains('{'), "{}", app.notice);
}

#[test]
fn soft_move_publishes_one_undo_step_and_reports_the_followers() {
    let mut app = fixture();
    selected(&mut app, &[(0, 0)]);
    let (undo, before) = (app.history.undo.len(), app.doc.clone());
    let operation = refining::Operation::SoftMove {
        offset: [0., -3.],
        radius: 1000.,
    };
    start_refine(&mut app, operation).unwrap();
    wait(&mut app);
    assert_ne!(app.doc, before);
    assert_eq!(app.doc.objects.len(), before.objects.len());
    assert_eq!(app.history.undo.len(), undo + 1);
    assert!(
        !app.notice.contains('{') && app.notice.chars().any(|c| c.is_ascii_digit()),
        "{}",
        app.notice
    );

    // A zero move is refused before any job starts or the document changes.
    let mut app = fixture();
    selected(&mut app, &[(0, 0)]);
    let before = app.doc.clone();
    let operation = refining::Operation::SoftMove {
        offset: [0., 0.],
        radius: 10.,
    };
    let _ = start_refine(&mut app, operation);
    wait(&mut app);
    assert_eq!(app.doc, before);
}
