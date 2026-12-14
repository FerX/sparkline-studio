//! Ordered display-only node markers, streamed through one painter write per owner.
use super::*;

pub(super) fn paint_markers(
    app: &Studio,
    editor: &NodeEditor,
    painter: &egui::Painter,
    rect: Rect,
    owner: u64,
    model: &NodeModel,
    selected: &BTreeSet<NodeId>,
) {
    let reference = editor.reference_anchor();
    // Keep temporary display storage bounded independently of source node count.
    const CHUNK: usize = 1_024;
    let mut shapes = Vec::with_capacity(CHUNK + 6);
    for (subpath_index, subpath) in model.subpaths().iter().enumerate() {
        for (index, node) in subpath.nodes.iter().enumerate() {
            let id = NodeId {
                subpath: subpath_index,
                index,
            };
            let anchor = app.screen([node.anchor.x, node.anchor.y], rect);
            let selected = selected.contains(&id);
            let color = if selected { ORANGE } else { BLUE };
            if editor.show_all_handles || selected {
                for handle in [node.incoming, node.outgoing].into_iter().flatten() {
                    let handle = app.screen([handle.x, handle.y], rect);
                    shapes.push(egui::Shape::line_segment(
                        [anchor, handle],
                        Stroke::new(1., Color32::GRAY),
                    ));
                    shapes.push(egui::Shape::circle_filled(handle, 3., ORANGE));
                }
            }
            if reference.is_some_and(|r| r.owner == owner && r.id == id) {
                shapes.push(egui::Shape::circle_stroke(
                    anchor,
                    8.,
                    Stroke::new(1.5, BLUE),
                ));
            }
            if index == 0 && subpath.closed {
                shapes.push(egui::Shape::circle_stroke(
                    anchor,
                    6.,
                    Stroke::new(1.2, color),
                ));
            }
            shapes.push(anchor_shape(anchor, node.kind, color));
            if shapes.len() >= CHUNK {
                painter.extend(shapes.drain(..));
            }
        }
    }
    painter.extend(shapes);
}

/// Most crossing marks drawn at once; the notice still gives the full count.
const CROSSING_MARKS: usize = 2_000;

/// Marks the crossings without a node found by the last defect search.
pub(super) fn paint_crossings(
    app: &Studio,
    editor: &NodeEditor,
    painter: &egui::Painter,
    rect: Rect,
) {
    let stroke = Stroke::new(2., painter.ctx().style().visuals.error_fg_color);
    let mut shapes = Vec::new();
    for point in editor.crossing_marks.iter().take(CROSSING_MARKS) {
        let centre = app.screen([point.x, point.y], rect);
        if !rect.expand(12.).contains(centre) {
            continue;
        }
        shapes.push(egui::Shape::circle_stroke(centre, 9., stroke));
        for arm in [Vec2::new(5., 5.), Vec2::new(5., -5.)] {
            shapes.push(egui::Shape::line_segment(
                [centre - arm, centre + arm],
                stroke,
            ));
        }
    }
    painter.extend(shapes);
}

fn anchor_shape(anchor: Pos2, kind: NodeKind, color: Color32) -> egui::Shape {
    match kind {
        NodeKind::Corner => {
            egui::Shape::rect_filled(Rect::from_center_size(anchor, Vec2::splat(8.)), 0., color)
        }
        NodeKind::Smooth => egui::Shape::circle_filled(anchor, 4., color),
        NodeKind::Symmetric => egui::Shape::convex_polygon(
            vec![
                anchor + Vec2::new(0., -5.),
                anchor + Vec2::new(5., 0.),
                anchor + Vec2::new(0., 5.),
                anchor + Vec2::new(-5., 0.),
            ],
            color,
            Stroke::NONE,
        ),
    }
}
