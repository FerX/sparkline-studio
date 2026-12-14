//! Two explicit pointer choices over the shared immutable repair-preview lifecycle.
use super::trimming::Request;
use super::*;
use crate::commands::node_editing::extending::Target;

impl Studio {
    pub(in crate::app::node_editor) fn node_extend_click(
        &mut self,
        picked: Option<(u64, NodeHit)>,
        point: Point,
        radius: f64,
    ) {
        let Some(e) = self.node_editor.as_mut() else {
            return;
        };
        if e.extend_target.is_none() {
            let target = picked.and_then(|(owner, hit)| match hit {
                NodeHit::Control(DragTarget::Anchor(endpoint)) => Some(Target { owner, endpoint }),
                _ => None,
            });
            let valid = target.is_some_and(|target| {
                e.objects().any(|(owner, model, _)| {
                    owner == target.owner
                        && model
                            .subpaths()
                            .get(target.endpoint.subpath)
                            .is_some_and(|p| {
                                !p.closed
                                    && p.nodes.len() >= 2
                                    && (target.endpoint.index == 0
                                        || target.endpoint.index == p.nodes.len() - 1)
                            })
                })
            });
            if valid {
                e.extend_target = target;
                e.extend_waiting_for_boundary = true;
                e.trimming = None;
                e.error = None;
                self.notice = self.notice_text("node.extend.boundary_hint");
            } else {
                self.notice = self.notice_text("node.extend.endpoint_hint");
            }
            return;
        }
        let target = e.extend_target.expect("chosen endpoint");
        let explicit_retry = e.extend_waiting_for_boundary;
        e.extend_waiting_for_boundary = false;
        if explicit_retry {
            self.node_repair_hover(Some(Request::Extend {
                target,
                point,
                radius,
            }));
        }
        self.node_repair_click(Some(Request::Extend {
            target,
            point,
            radius,
        }));
    }
    pub(in crate::app::node_editor) fn node_extend_hover(
        &mut self,
        point: Option<Point>,
        radius: f64,
    ) {
        let target = self.node_editor.as_ref().and_then(|e| e.extend_target);
        if let Some(e) = self.node_editor.as_mut() {
            if e.extend_waiting_for_boundary {
                let anchor = target.and_then(|t| {
                    e.objects()
                        .find(|(o, _, _)| *o == t.owner)
                        .and_then(|(_, m, _)| m.node(t.endpoint).ok())
                        .map(|n| n.anchor)
                });
                let left = anchor
                    .zip(point)
                    .is_some_and(|(a, p)| a.distance(p) > radius);
                if !left {
                    self.node_repair_hover(None);
                    return;
                }
                e.extend_waiting_for_boundary = false;
            }
        }
        self.node_repair_hover(target.zip(point).map(|(target, point)| Request::Extend {
            target,
            point,
            radius,
        }));
    }
    pub(in crate::app) fn paint_node_extend_target(&self, painter: &egui::Painter, rect: Rect) {
        let Some(e) = self
            .node_editor
            .as_ref()
            .filter(|e| e.action == NodeAction::Extend)
        else {
            return;
        };
        let Some(target) = e.extend_target else {
            return;
        };
        let point = e
            .objects()
            .find(|(o, _, _)| *o == target.owner)
            .and_then(|(_, m, _)| m.node(target.endpoint).ok())
            .map(|n| n.anchor);
        if let Some(p) = point {
            painter.circle_stroke(self.screen([p.x, p.y], rect), 9., Stroke::new(2., ORANGE));
        }
    }
}
