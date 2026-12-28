//! Finding navigation works in page coordinates and never changes a recipe.
use super::*;

pub(super) enum Follow {
    Show,
    Select,
    Layer(u64),
}

pub(super) struct Focus {
    revision: u64,
    page: u64,
    until: f64,
    bounds: kurbo::Rect,
    ends: Vec<kurbo::Point>,
}
fn affected_layers(item: &Finding) -> impl Iterator<Item = u64> + '_ {
    std::iter::once(item.layer).chain(item.other.map(|(id, _)| id).filter(|id| *id != item.layer))
}
pub(super) fn affects(item: &Finding, layer: u64) -> bool {
    affected_layers(item).any(|id| id == layer)
}
fn ids(item: &Finding) -> impl Iterator<Item = u64> {
    std::iter::once(item.object).chain(item.other.map(|(_, id)| id))
}

impl Studio {
    // The report depends on the revision, selection and machine state. Share
    // this projection for one draw only. Inspect actions still revalidate.
    pub(in crate::app) fn findings_by_layer(&self) -> std::collections::HashMap<u64, usize> {
        let mut counts = std::collections::HashMap::new();
        if let Some(report) = self.current_report() {
            for id in report.rows.iter().flat_map(affected_layers) {
                *counts.entry(id).or_default() += 1;
            }
        }
        counts
    }
    pub(in crate::app) fn layer_findings(&self, id: u64) -> usize {
        self.current_report()
            .map_or(0, |r| r.rows.iter().filter(|x| affects(x, id)).count())
    }
    pub(in crate::app) fn review_layer(&mut self, layer: u64) {
        if self.layer_findings(layer) == 0 || self.machine_busy() || self.menu_modal_open() {
            return;
        }
        self.verification.layer = Some(layer);
        self.verification.start = None;
        self.verification.open = true;
    }
    pub(super) fn can_select_finding(&self, row: &Finding) -> bool {
        self.editing_pool.is_none()
            && self.doc.active_page_record().is_ok_and(|p| p.visible)
            && ids(row).all(|id| {
                self.object_in_group_scope(id)
                    && self
                        .doc
                        .active_objects()
                        .any(|o| o.id == id && self.doc.artwork_visible(o))
            })
    }
    pub(super) fn follow_finding(&mut self, ctx: &egui::Context, row: Finding, action: Follow) {
        if self.machine_busy()
            || self.job.is_some()
            || self.verification.start.is_some()
            || !self.current_report().is_some_and(|r| r.rows.contains(&row))
        {
            return;
        }
        self.verification.open = false;
        self.verification.layer = None;
        if let Follow::Layer(layer) = action {
            if affects(&row, layer) {
                self.open_layer_editor(layer);
            }
            return;
        }
        if self.editing_pool.is_some() {
            return;
        }
        if matches!(action, Follow::Select) {
            if !self.can_select_finding(&row) {
                return;
            }
            self.set_tool(Tool::Select);
            self.select_single(None);
            for id in ids(&row) {
                if !self.is_selected(id) {
                    self.select_hit(Some(id), self.selected.is_some());
                }
            }
            self.prune_hidden_selection();
        }
        let mut bounds = None::<kurbo::Rect>;
        let mut ends = Vec::new();
        for o in self
            .doc
            .active_objects()
            .filter(|o| ids(&row).any(|id| id == o.id))
        {
            let b = o.bounds();
            bounds = Some(bounds.map_or(b, |r| r.union(b)));
            if row.kind == Kind::Open {
                let mut start = None;
                let mut last = kurbo::Point::ZERO;
                for el in o.path().elements() {
                    if ends.len() >= 64 {
                        break;
                    }
                    match *el {
                        kurbo::PathEl::MoveTo(p) => {
                            if let Some(a) = start.take() {
                                ends.extend([a, last])
                            }
                            start = Some(p);
                            last = p;
                        }
                        kurbo::PathEl::ClosePath => start = None,
                        kurbo::PathEl::QuadTo(_, p)
                        | kurbo::PathEl::CurveTo(_, _, p)
                        | kurbo::PathEl::LineTo(p) => last = p,
                    }
                }
                if let Some(a) = start {
                    ends.extend([a, last]);
                }
            }
        }
        let Some(bounds) = bounds else { return };
        self.frame_page_area(bounds);
        self.verification.focus = Some(Focus {
            page: self.doc.active_page,
            revision: self.revision,
            until: ctx.input(|i| i.time) + 5.,
            bounds,
            ends,
        });
        ctx.request_repaint();
    }
    pub(in crate::app) fn paint_finding(&mut self, p: &egui::Painter, rect: egui::Rect) {
        let Some(f) = &self.verification.focus else {
            return;
        };
        let now = p.ctx().input(|i| i.time);
        if now >= f.until
            || f.page != self.doc.active_page
            || self.editing_pool.is_some()
            || f.revision != self.revision
        {
            self.verification.focus = None;
            return;
        }
        let b = f.bounds;
        let area = egui::Rect::from_two_pos(
            self.screen([b.x0, b.y0], rect),
            self.screen([b.x1, b.y1], rect),
        )
        .expand(6.);
        for (size, color) in [(4., egui::Color32::BLACK), (2., ORANGE)] {
            p.rect_stroke(
                area,
                3.,
                egui::Stroke::new(size, color),
                egui::StrokeKind::Middle,
            );
            for endpoint in &f.ends {
                p.circle_stroke(
                    self.screen([endpoint.x, endpoint.y], rect),
                    6.,
                    egui::Stroke::new(size, color),
                );
            }
        }
        p.ctx()
            .request_repaint_after(std::time::Duration::from_secs_f64(f.until - now));
    }
    pub(in crate::app) fn inspect_first_finding(&mut self, ctx: &egui::Context) {
        if self.verification.open && self.verification.start.is_none() {
            if let Some(row) = self.current_report().and_then(|r| r.rows.first()).copied() {
                self.follow_finding(ctx, row, Follow::Show);
            }
        }
    }
}
