//! Transient directional selection of visible anchor markers, never source geometry.
use super::*;

pub(super) struct NodeMarquee {
    start: Point,
    current: Point,
    radius: f64,
    additive: bool,
    pub(super) before: std::collections::BTreeMap<u64, BTreeSet<NodeId>>,
}

pub(super) fn begin(editor: &mut NodeEditor, start: Point, additive: bool, tolerance: f64) {
    if !tolerance.is_finite() || tolerance <= 0. || !start.is_finite() {
        return;
    }
    editor.marquee = Some(NodeMarquee {
        start,
        current: start,
        // Pointer picking uses an 8 logical pixel radius; markers occupy at most 5.
        radius: tolerance * 5. / 8.,
        additive,
        before: editor.selections(),
    });
    if !additive {
        editor.clear_selections();
    }
    editor.hover = None;
}

pub(super) fn update(editor: &mut NodeEditor, current: Point) {
    let Some(mut window) = editor.marquee.take() else {
        return;
    };
    if !current.is_finite() {
        editor.marquee = Some(window);
        return;
    }
    window.current = current;
    editor.each_object(|e| {
        e.selected = if window.additive {
            window.before.get(&e.object_id).cloned().unwrap_or_default()
        } else {
            BTreeSet::new()
        };
        if window.start.distance(current) < window.radius * 0.6 {
            return;
        }
        let left = window.start.x.min(current.x);
        let right = window.start.x.max(current.x);
        let bottom = window.start.y.min(current.y);
        let top = window.start.y.max(current.y);
        let crossing = current.x < window.start.x;
        for (subpath, path) in e.model.subpaths().iter().enumerate() {
            for (index, node) in path.nodes.iter().enumerate() {
                let r = if node.kind == NodeKind::Symmetric {
                    window.radius
                } else {
                    window.radius * 0.8
                };
                let p = node.anchor;
                let selected = if crossing {
                    p.x + r >= left && p.x - r <= right && p.y + r >= bottom && p.y - r <= top
                } else {
                    p.x - r >= left && p.x + r <= right && p.y - r >= bottom && p.y + r <= top
                };
                if selected {
                    e.selected.insert(NodeId { subpath, index });
                }
            }
        }
    });
    editor.marquee = Some(window);
}

pub(super) fn paint(app: &Studio, editor: &NodeEditor, painter: &egui::Painter, canvas: Rect) {
    let Some(window) = &editor.marquee else {
        return;
    };
    if window.start.distance(window.current) < window.radius * 0.6 {
        return;
    }
    let color = if window.current.x < window.start.x {
        ORANGE
    } else {
        BLUE
    };
    let band = Rect::from_two_pos(
        app.screen([window.start.x, window.start.y], canvas),
        app.screen([window.current.x, window.current.y], canvas),
    );
    painter.rect_filled(
        band,
        0.,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 22),
    );
    painter.rect_stroke(band, 0., Stroke::new(1., color), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> Studio {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 15.]);
        app.selected = Some(id);
        app.open_node_editor();
        app
    }
    fn pointer(app: &mut Studio, p: (f64, f64), phase: NodePointerPhase, additive: bool) {
        app.node_pointer(Point::new(p.0, p.1), phase, false, additive, 1.);
        app.finish_node_jobs();
    }
    fn window(app: &mut Studio, a: (f64, f64), b: (f64, f64), additive: bool) {
        pointer(app, a, NodePointerPhase::Down, additive);
        // Release alone must carry the final selection, independent of frame cadence.
        pointer(app, b, NodePointerPhase::Up, false);
    }
    #[test]
    fn marquee_containment_crossing_and_click_preserve_document_and_history() {
        let mut app = app();
        let before = app.doc.clone();
        let revision = app.revision;
        let history = app.history.undo.len();
        window(&mut app, (8., 18.), (9.8, 22.), false);
        assert!(app.node_editor.as_ref().unwrap().selected.is_empty());
        window(&mut app, (9.8, 18.), (8., 22.), false);
        assert_eq!(
            app.node_editor.as_ref().unwrap().selected,
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0
            }])
        );
        window(&mut app, (45., 18.), (38., 22.), true);
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 2);
        window(&mut app, (60., 60.), (60., 60.), true);
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 2);
        window(&mut app, (60., 60.), (60., 60.), false);
        assert!(app.node_editor.as_ref().unwrap().selected.is_empty());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert_eq!(app.history.undo.len(), history);
    }
    #[test]
    fn marquee_cancel_restores_selection_and_keeps_node_mode() {
        let mut app = app();
        window(&mut app, (8., 18.), (42., 22.), false);
        let selected = app.node_editor.as_ref().unwrap().selected.clone();
        pointer(&mut app, (45., 30.), NodePointerPhase::Down, false);
        pointer(&mut app, (38., 38.), NodePointerPhase::Move, false);
        assert_ne!(app.node_editor.as_ref().unwrap().selected, selected);
        app.node_workbench_escape();
        let editor = app.node_editor.as_ref().unwrap();
        assert!(editor.marquee.is_none());
        assert_eq!(editor.selected, selected);
    }
    #[test]
    fn window_selected_group_moves_together_and_undo_restores_source_primitive() {
        let mut app = app();
        let before = app.doc.clone();
        let history = app.history.undo.len();
        window(&mut app, (8., 18.), (42., 22.), false);
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 2);
        pointer(&mut app, (10., 20.), NodePointerPhase::Down, false);
        pointer(&mut app, (15., 25.), NodePointerPhase::Move, false);
        assert_eq!(app.doc, before);
        pointer(&mut app, (15., 25.), NodePointerPhase::Up, false);
        let model = &app.node_editor.as_ref().unwrap().model;
        assert_eq!(model.subpaths()[0].nodes[0].anchor, Point::new(15., 25.));
        assert_eq!(model.subpaths()[0].nodes[1].anchor, Point::new(45., 25.));
        assert_eq!(model.subpaths()[0].nodes[2].anchor, Point::new(40., 35.));
        assert_eq!(app.history.undo.len(), history + 1);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
    }
}
