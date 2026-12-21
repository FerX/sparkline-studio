//! Presentation-only navigation for the active page.
use super::{localization::text, navigation::PageView, Studio};
use crate::{
    document::PageId,
    native_menu::{Action, Intent},
    workspace_canvas::{PageFrame, WorkspaceLayout},
};
use eframe::egui;
use egui::{vec2, Button, ComboBox, Context, Rect, Ui};
use serde::Deserialize;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Focus {
    pub active: bool,
    pub restore: bool,
    pub other: HashMap<PageId, PageView>,
}

impl Studio {
    pub(super) fn visible_workspace(&self) -> WorkspaceLayout {
        WorkspaceLayout::for_view(&self.doc, self.page_focus.active)
    }

    pub(super) fn set_single_page(&mut self, ctx: &Context, value: bool) {
        let mut next = self.preferences.clone();
        next.display.single_page = value;
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let saved = crate::preferences::staged::StagedSave::prepare(
            &self.preferences_path,
            Some(&self.preferences),
            &next,
            &cancel,
        )
        .and_then(|save| save.publish(&cancel));
        if saved.is_ok() {
            self.preferences = next;
        } else {
            self.notice = text(ctx, "focus.failed");
        }
        ctx.request_repaint();
    }

    pub(super) fn sync_page_focus(&mut self) -> bool {
        let active = self.preferences.display.single_page && self.editing_pool.is_none();
        if self.page_focus.active == active {
            return false;
        }
        if let Some(frame) = WorkspaceLayout::from_document(&self.doc).active() {
            self.remember_page_view(frame);
        }
        std::mem::swap(&mut self.page_views, &mut self.page_focus.other);
        self.page_focus.active = active;
        true
    }

    pub(super) fn constrain_page(&mut self, frame: Option<PageFrame>, rect: Rect) {
        if !self.page_focus.active || !rect.is_positive() {
            return;
        }
        let Some(frame) = frame else {
            return;
        };
        let padding =
            super::canvas::PAGE_FIT_PADDING.min(rect.width().min(rect.height()) as f64 * 0.25);
        let Some(fit) = crate::workspace_canvas::fit_rect(
            frame.rect(),
            [rect.width() as f64, rect.height() as f64],
            padding,
        ) else {
            return;
        };
        self.zoom = self.zoom.max(fit.zoom as f32);
        for axis in 0..2 {
            let origin = frame.origin[axis] as f32 * self.zoom;
            let spare = rect.size()[axis] - frame.size[axis] as f32 * self.zoom;
            self.offset[axis] = if spare >= 0. {
                spare * 0.5 - origin
            } else {
                self.offset[axis].clamp(spare - origin, -origin)
            };
        }
    }

    pub(super) fn page_strip(&mut self, ui: &mut Ui, mut outer: Rect) -> Rect {
        if !self.page_focus.active || outer.height() < 64. {
            return outer;
        }
        let mut bar = outer;
        if self.preferences.display.page_bar_bottom {
            outer.max.y -= 32.;
            bar.min.y = outer.max.y;
        } else {
            outer.min.y += 32.;
            bar.max.y = outer.min.y;
        }
        ui.painter().rect_filled(bar, 0., ui.visuals().panel_fill);
        let mut row = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("page-strip")
                .max_rect(bar.shrink2(vec2(6., 3.)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        row.set_clip_rect(bar.intersect(ui.clip_rect()));
        row.spacing_mut().item_spacing.x = 5.;
        row.spacing_mut().interact_size.y = 23.;
        row.spacing_mut().button_padding.y = 2.;
        let ctx = ui.ctx();
        if !self.page_navigation_allowed(ctx) {
            row.disable();
        }
        let Some(job) = self
            .doc
            .jobs
            .iter()
            .find(|job| job.id == self.doc.active_job)
        else {
            return outer;
        };
        let pages: Vec<_> = self
            .doc
            .pages
            .iter()
            .filter(|p| p.job_id == job.id)
            .collect();
        let Some(index) = pages.iter().position(|p| p.id == self.doc.active_page) else {
            return outer;
        };
        let mut target = None;
        let width = row.available_width();
        let arrows = width >= 440.;
        let job_width = (width * 0.23).clamp(55., 185.);
        ComboBox::from_id_salt("job")
            .width(job_width)
            .truncate()
            .selected_text(&job.name)
            .show_ui(&mut row, |ui| {
                for j in &self.doc.jobs {
                    if ui.selectable_label(job.id == j.id, &j.name).clicked() && job.id != j.id {
                        target = self
                            .doc
                            .pages
                            .iter()
                            .find(|p| p.job_id == j.id)
                            .map(|p| p.id);
                    }
                }
            });
        let space = (row.available_width() - if arrows { 236. } else { 105. }).max(48.);
        let tab_width = space / pages.len() as f32 - 5.;
        if tab_width < 86. {
            ComboBox::from_id_salt("page")
                .width(space)
                .truncate()
                .selected_text(&pages[index].name)
                .show_ui(&mut row, |ui| {
                    for p in &pages {
                        if ui
                            .selectable_label(p.id == self.doc.active_page, &p.name)
                            .clicked()
                        {
                            target = Some(p.id);
                        }
                    }
                });
        } else {
            for p in &pages {
                let selected = p.id == self.doc.active_page;
                let tab = Button::new(&p.name).selected(selected).truncate();
                let response = row
                    .add_sized([tab_width.min(145.), 24.], tab)
                    .on_hover_text(&p.name);
                if response.clicked() {
                    target = Some(p.id);
                }
            }
        }
        row.add_space((row.available_width() - if arrows { 222. } else { 95. }).max(0.));
        if arrows {
            if row
                .add_enabled(index > 0, Button::new("‹").min_size(vec2(26., 24.)))
                .on_hover_text(text(ctx, "focus.prev"))
                .clicked()
            {
                target = Some(pages[index - 1].id);
            }
            row.label(format!("{} / {}", index + 1, pages.len()));
            if row
                .add_enabled(
                    index + 1 < pages.len(),
                    Button::new("›").min_size(vec2(26., 24.)),
                )
                .on_hover_text(text(ctx, "focus.next"))
                .clicked()
            {
                target = Some(pages[index + 1].id);
            }
        }
        if row.button(text(ctx, "focus.free")).clicked() {
            self.set_single_page(ctx, false);
        }
        if let Some(id) = target.filter(|id| *id != self.doc.active_page) {
            self.dispatch_menu_intent(
                ctx,
                Intent {
                    action: Action::SelectPage,
                    target: Some(id),
                    revision: Some(self.revision),
                },
            );
            ctx.request_repaint();
        }
        outer
    }
}

const VIEWS: &str = "sparkline.page-views.v1";

#[derive(serde::Serialize, serde::Deserialize)]
struct StoredView {
    page: PageId,
    single: bool,
    center: [f64; 2],
    scale: f32,
}

impl Studio {
    pub(super) fn project_metadata(&self) -> crate::project_storage::Metadata {
        let mut metadata = self
            .project_source
            .as_ref()
            .map(|s| s.metadata.clone())
            .unwrap_or_default();
        if self.preferences.display.save_page_views {
            let mut views = Vec::new();
            for (single, map) in [
                (self.page_focus.active, &self.page_views),
                (!self.page_focus.active, &self.page_focus.other),
            ] {
                for (&page, v) in map {
                    views.push(StoredView {
                        page,
                        single,
                        center: [v.center.x, v.center.y],
                        scale: v.scale,
                    });
                }
            }
            views.sort_by_key(|v| (v.page, v.single));
            if views.is_empty() {
                metadata.remove(VIEWS);
            } else {
                metadata.insert(VIEWS.into(), serde_json::json!(views));
            }
        }
        metadata
    }

    pub(super) fn restore_page_metadata(&mut self) {
        if !self.preferences.display.save_page_views {
            return;
        }
        let Some(values) = self
            .project_source
            .as_ref()
            .and_then(|s| s.metadata.get(VIEWS))
            .and_then(|v| v.as_array())
        else {
            return;
        };
        if values.len() > self.doc.pages.len().saturating_mul(2) {
            return;
        }
        let ids: std::collections::BTreeSet<_> = self.doc.pages.iter().map(|p| p.id).collect();
        for value in values {
            let Ok(v) = StoredView::deserialize(value) else {
                continue;
            };
            if !ids.contains(&v.page)
                || !(0.000001..=1000.).contains(&v.scale)
                || !v.center.iter().all(|n| n.is_finite() && n.abs() < 1e9)
            {
                continue;
            }
            let map = if v.single {
                &mut self.page_focus.other
            } else {
                &mut self.page_views
            };
            map.insert(
                v.page,
                PageView {
                    center: kurbo::Point::new(v.center[0], v.center[1]),
                    scale: v.scale,
                },
            );
            self.page_focus.restore = true;
        }
    }
}

#[cfg(test)]
mod focus817;
