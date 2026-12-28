//! Direct workspace access reuses the native menu snapshot and guarded intents.
use super::*;

#[cfg(test)]
thread_local! {
    pub(super) static MENU_SNAPSHOTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Studio {
    fn dispatch_workspace_access(
        &mut self,
        ctx: &egui::Context,
        action: crate::native_menu::Action,
    ) -> bool {
        let snapshot = self.menu_snapshot(ctx);
        let Some(item) = snapshot
            .actions()
            .into_iter()
            .find(|item| item.action == Some(action) && item.enabled)
        else {
            return false;
        };
        self.dispatch_menu_intent(
            ctx,
            crate::native_menu::Intent {
                action,
                target: item.target,
                revision: item.revision,
            },
        )
    }

    pub(super) fn workspace_access_menu(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        section_key: Option<&str>,
        inline_groups: bool,
    ) {
        let snapshot = self.menu_snapshot(ctx);
        let Some(section) = snapshot.sections.iter().find(|s| s.key == "workspace") else {
            return;
        };
        if section_key.is_none() {
            let mut active = self.preferences.display.single_page;
            let enabled = self.page_navigation_allowed(ctx);
            if ui
                .add_enabled(
                    enabled,
                    egui::Checkbox::new(&mut active, localization::text(ctx, "focus.single")),
                )
                .changed()
            {
                self.set_single_page(ctx, active);
                ui.close_menu();
            }
            ui.separator();
        }
        let items = match section_key {
            Some(key) => section
                .items
                .iter()
                .filter_map(|item| item.submenu.as_ref())
                .find(|child| child.key == key)
                .map(|child| child.items.as_slice()),
            None => Some(section.items.as_slice()),
        };
        if let Some(items) = items {
            self.window_menu_items_with_disclosure(ui, ctx, items, inline_groups);
        }
    }

    pub(super) fn workspace_access_popup(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        anchor: &egui::Response,
        salt: impl std::hash::Hash,
        section_key: Option<&str>,
    ) {
        let id = ui.id().with(salt);
        if !anchor.enabled() {
            ctx.memory_mut(|m| {
                if m.is_popup_open(id) {
                    m.close_popup();
                }
            });
            return;
        }
        if anchor.clicked() {
            ui.memory_mut(|m| m.toggle_popup(id));
        }
        egui::popup::popup_below_widget(
            ui,
            id,
            anchor,
            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
            |ui| self.workspace_access_menu(ui, ctx, section_key, false),
        );
    }

    pub(super) fn canvas_job_controls(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        clip: Rect,
        frames: &[(u64, Rect)],
    ) -> Vec<Rect> {
        let jobs = job_cards(&self.doc, frames);
        // AddPage and NewJob both use the document admission gate. Read it
        // live for each button. Popup contents and clicks still use the menu.
        let mut targets = Vec::new();
        let mut new_job_anchor: Option<Pos2> = None;
        for (job_id, name, page_id, page, right, count, page_name, size) in jobs {
            let (card, add) = job_control_rects(page, right, self.zoom);
            new_job_anchor = Some(Pos2::new(
                page.left(),
                new_job_anchor.map_or(page.bottom(), |p| p.y.max(page.bottom())),
            ));
            if page.height() < 24. {
                continue;
            }
            for rect in [card, add] {
                if rect.intersects(clip) {
                    targets.push(rect);
                }
            }
            if card.intersects(clip) && !clip.contains_rect(card) {
                // Keep the existing Job menu reachable without drawing clipped labels.
                let compact = Rect::from_min_size(
                    Pos2::new(
                        (card.right() - 30.)
                            .clamp(clip.left(), (clip.right() - 30.).max(clip.left())),
                        card.center()
                            .y
                            .clamp(clip.top(), (clip.bottom() - 30.).max(clip.top())),
                    ),
                    Vec2::splat(30.),
                );
                targets.push(compact);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("compact-job", job_id))
                        .max_rect(compact),
                );
                child.set_clip_rect(clip);
                let enabled = self.page_navigation_allowed(ctx);
                let gear = super::icons::canvas_button(
                    &mut child,
                    "settings",
                    &format!("{name} · {page_name} · {} × {} mm", size[0], size[1]),
                    enabled,
                    false,
                    ORANGE,
                    Vec2::splat(30.),
                );
                if gear.clicked() {
                    let _ = self.activate_page_from_canvas(page_id);
                }
                self.workspace_access_popup(
                    &mut child,
                    ctx,
                    &gear,
                    ("compact-job-actions", job_id),
                    Some("workspace.active_job"),
                );
                // The note icon follows the gear in this reduced form too.
                let notes = self
                    .doc
                    .jobs
                    .iter()
                    .find(|job| job.id == job_id)
                    .map(|job| job.notes.clone())
                    .filter(|notes| !notes.is_empty());
                if let Some(notes) = notes {
                    let below = compact.translate(Vec2::new(0., 32.));
                    let note_rect = if below.bottom() <= clip.bottom() {
                        below
                    } else {
                        compact.translate(Vec2::new(0., -32.))
                    };
                    targets.push(note_rect);
                    let mut note_ui = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(("compact-job-note", job_id))
                            .max_rect(note_rect),
                    );
                    note_ui.set_clip_rect(clip);
                    let preview: String = notes.chars().take(400).collect();
                    let note = super::icons::canvas_button(
                        &mut note_ui,
                        "note",
                        &format!(
                            "{}\n{preview}",
                            super::localization::text(ctx, "workspace.job_notes")
                        ),
                        enabled,
                        false,
                        ORANGE,
                        Vec2::splat(30.),
                    );
                    if note.clicked() {
                        let _ = self.activate_page_from_canvas(page_id);
                        self.dispatch_workspace_menu(
                            crate::native_menu::Action::JobPageDefaults,
                            Some(job_id),
                        );
                    }
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new(("job-note-rect", job_id)), note.rect)
                    });
                }
            } else if card.intersects(clip) {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("job-card", job_id))
                        .max_rect(card),
                );
                child.set_clip_rect(clip);
                let enabled = self.page_navigation_allowed(ctx);
                child.painter().rect(
                    card,
                    5.,
                    child.visuals().panel_fill,
                    Stroke::new(1., child.visuals().widgets.noninteractive.bg_stroke.color),
                    egui::StrokeKind::Inside,
                );
                let notes = self
                    .doc
                    .jobs
                    .iter()
                    .find(|job| job.id == job_id && !job.notes.is_empty())
                    .map(|job| job.notes.chars().take(400).collect::<String>());
                let (body, gear_rect, note_rect) = job_card_layout(card, notes.is_some());
                let compact_card = card.height() < 76.;
                let button_size = gear_rect.width();
                let response = child.interact(
                    body,
                    child.id().with("select"),
                    if enabled {
                        egui::Sense::click()
                    } else {
                        egui::Sense::hover()
                    },
                );
                if response.clicked() {
                    let _ = self.activate_page_from_canvas(page_id);
                }
                let page_label = super::localization::text(
                    ctx,
                    if count == 1 {
                        "workspace.card_page"
                    } else {
                        "workspace.card_pages"
                    },
                );
                response.on_hover_text(format!(
                    "{name}\n{count} {page_label}\n{page_name}\n{} × {} mm",
                    size[0], size[1]
                ));
                let ink = child.visuals().text_color();
                let painter = child.painter().with_clip_rect(body.intersect(clip));
                let paint_line = |y, text, font| {
                    let pos = card.min + Vec2::new(8., y);
                    let mut line = egui::text::LayoutJob::simple_singleline(text, font, ink);
                    line.wrap.max_width = (body.right() - pos.x).max(1.);
                    line.wrap.max_rows = 1;
                    line.wrap.break_anywhere = true;
                    painter.galley(pos, painter.layout_job(line), ink);
                };
                paint_line(
                    if compact_card { 6. } else { 7. },
                    name,
                    egui::TextStyle::Body.resolve(child.style()),
                );
                if !compact_card {
                    let active_label = super::localization::text(
                        ctx,
                        if self.doc.active_job == job_id {
                            "workspace.card_active"
                        } else {
                            "workspace.card_page_label"
                        },
                    );
                    let decimals = super::ui::decimal_places(ctx);
                    let font = egui::FontId::proportional(12.);
                    for (line, value) in [
                        format!("{count} {page_label}"),
                        format!("{active_label}: {page_name}"),
                        format!("{:.*} × {:.*} mm", decimals, size[0], decimals, size[1]),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        paint_line(24. + line as f32 * 15., value, font.clone());
                    }
                }
                let mut gear_ui =
                    child.new_child(egui::UiBuilder::new().id_salt("gear").max_rect(gear_rect));
                let gear = super::icons::canvas_button(
                    &mut gear_ui,
                    "settings",
                    &super::localization::text(ctx, "workspace.job_settings"),
                    enabled,
                    false,
                    ORANGE,
                    Vec2::splat(button_size),
                );
                if gear.clicked() {
                    let _ = self.activate_page_from_canvas(page_id);
                }
                self.workspace_access_popup(
                    &mut gear_ui,
                    ctx,
                    &gear,
                    ("job-actions", job_id),
                    Some("workspace.active_job"),
                );
                // A Job with notes shows it under the gear; the icon opens the
                // same settings window, where the notes are read and edited.
                if let (Some(preview), Some(note_rect)) = (notes, note_rect) {
                    let mut note_ui =
                        child.new_child(egui::UiBuilder::new().id_salt("note").max_rect(note_rect));
                    let note = super::icons::canvas_button(
                        &mut note_ui,
                        "note",
                        &format!(
                            "{}\n{preview}",
                            super::localization::text(ctx, "workspace.job_notes")
                        ),
                        enabled,
                        false,
                        ORANGE,
                        Vec2::splat(button_size),
                    );
                    if note.clicked() {
                        let _ = self.activate_page_from_canvas(page_id);
                        self.dispatch_workspace_menu(
                            crate::native_menu::Action::JobPageDefaults,
                            Some(job_id),
                        );
                    }
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new(("job-note-rect", job_id)), note.rect)
                    });
                }
            }
            if add.intersects(clip) {
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(("job-add-page", job_id))
                        .max_rect(add),
                );
                child.set_clip_rect(clip);
                let enabled = self.page_navigation_allowed(ctx);
                if super::form_controls::describe_button(
                    child.add_enabled(enabled, egui::Button::new("+").min_size(add.size())),
                    super::localization::text(ctx, "workspace.add_page"),
                )
                .clicked()
                    && self.activate_page_from_canvas(page_id).is_ok()
                {
                    self.dispatch_workspace_access(ctx, crate::native_menu::Action::AddPage);
                }
            }
        }
        if let Some(at) = new_job_anchor {
            let at = at + Vec2::new(0., 8.);
            let area = Rect::from_min_size(at, Vec2::splat(if self.zoom < 2. { 24. } else { 30. }));
            if area.intersects(clip) {
                targets.push(area);
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("canvas-add-job")
                        .max_rect(area),
                );
                child.set_clip_rect(clip);
                let enabled = self.page_navigation_allowed(ctx);
                if super::form_controls::describe_button(
                    child.add_enabled(enabled, egui::Button::new("+").min_size(area.size())),
                    super::localization::text(ctx, "workspace.new_job"),
                )
                .clicked()
                {
                    self.dispatch_workspace_access(ctx, crate::native_menu::Action::NewJob);
                }
            }
        }
        targets
    }
}

/// Text and card selection both stop before the leftmost action.
// Keep job order and first-page anchoring independent of the displayed page.
type JobCard = (u64, String, u64, Rect, f32, usize, String, [f64; 2]);

fn job_cards(doc: &Document, frames: &[(u64, Rect)]) -> Vec<JobCard> {
    use std::collections::HashMap;
    let mut by_page = HashMap::with_capacity(frames.len());
    for &(id, rect) in frames {
        by_page.entry(id).or_insert(rect);
    }
    let mut by_job = HashMap::with_capacity(doc.jobs.len());
    for page in &doc.pages {
        let rect = by_page.get(&page.id).copied();
        let (_, displayed, right, count) =
            by_job
                .entry(page.job_id)
                .or_insert((rect, page, f32::NEG_INFINITY, 0));
        if page.id == doc.active_page {
            *displayed = page;
        }
        if let Some(rect) = rect {
            *right = right.max(rect.right());
        }
        *count += 1;
    }
    doc.jobs
        .iter()
        .filter_map(|job| {
            let &(first, displayed, right, count) = by_job.get(&job.id)?;
            Some((
                job.id,
                job.name.clone(),
                displayed.id,
                first?,
                right,
                count,
                displayed.name.clone(),
                job.default_page_size_mm.unwrap_or(displayed.size),
            ))
        })
        .collect()
}

fn job_card_layout(card: Rect, has_note: bool) -> (Rect, Rect, Option<Rect>) {
    let compact = card.height() < 76.;
    let size = if compact { 24. } else { 30. };
    let gear = Rect::from_min_size(
        Pos2::new(card.right() - size - 3., card.top() + 3.),
        Vec2::splat(size),
    );
    let note = has_note.then(|| {
        let step = size + 2.;
        gear.translate(if compact {
            Vec2::new(-step, 0.)
        } else {
            Vec2::new(0., step)
        })
    });
    let mut body = card;
    body.max.x = note.unwrap_or(gear).left() - 1.;
    (body, gear, note)
}

fn job_control_rects(first_page: Rect, right: f32, zoom: f32) -> (Rect, Rect) {
    let compact = zoom < 2. || first_page.height() < 120.;
    let card_size = if compact {
        Vec2::new(120., 30.)
    } else {
        Vec2::new(180., 76.)
    };
    let add_size = if compact { 24. } else { 32. };
    let gap = if compact { 8. } else { 28. };
    let card = Rect::from_center_size(
        Pos2::new(
            first_page.left() - 12. - card_size.x * 0.5,
            first_page.center().y,
        ),
        card_size,
    );
    let add = Rect::from_center_size(
        Pos2::new(right + gap + add_size * 0.5, first_page.center().y),
        Vec2::splat(add_size),
    );
    (card, add)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_879_preserve_job_order_active_format_and_first_frame_anchor() {
        let mut doc = Document::default();
        let first = doc.active_page;
        let job = doc.active_job;
        let second = doc.add_job("Second").unwrap();
        let other = doc.active_page;
        let added = doc.add_page(job, "Later", [20., 35.], [111., 0.]).unwrap();
        doc.jobs[0].default_page_size_mm = Some([70., 80.]);
        let origin = Rect::from_min_size(Pos2::ZERO, Vec2::new(101., 100.));
        let next = origin.translate(Vec2::new(111., 0.));
        let frames = [
            (added, next),
            (other, origin),
            (first, origin),
            (first, next),
        ];
        for active in [first, added, other] {
            doc.set_active_page(active).unwrap();
            let cards = job_cards(&doc, &frames);
            assert_eq!(cards.len(), 2);
            for (index, id) in [job, second].into_iter().enumerate() {
                let (page, size) = doc.job_page_format(id).unwrap();
                let card = &cards[index];
                assert_eq!(
                    (card.0, card.2, card.3, card.7),
                    (id, page.id, origin, size)
                );
                assert_eq!(card.6, page.name);
            }
            assert_eq!((cards[0].4, cards[0].5), (next.right(), 2));
            assert_eq!((cards[1].4, cards[1].5), (origin.right(), 1));
        }
        assert_eq!(job_cards(&doc, &frames[..2]).len(), 1);
    }

    #[test]
    fn workspace_cards_879_match_menu_admission_without_rebuilding_it_on_paint() {
        use crate::native_menu::Action;
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add("Part", Geometry::Rectangle, [2., 2.], [1., 1.]);
        let original = app.doc.clone();
        let page = Rect::from_min_size(Pos2::new(300., 100.), Vec2::new(230., 380.));
        let frames = [(app.doc.active_page, page)];
        for (zoom, selected) in [(1., None), (3., Some(id))] {
            app.zoom = zoom;
            app.select_single(selected);
            for blocked in [false, true] {
                app.about_open = blocked;
                let _ = ctx.run(Default::default(), |ctx| {
                    let allowed = app.page_navigation_allowed(ctx);
                    assert_eq!(allowed, !blocked);
                    MENU_SNAPSHOTS.set(0);
                    let snapshot = app.menu_snapshot(ctx);
                    assert_eq!(MENU_SNAPSHOTS.get(), 1);
                    for action in [Action::NewJob, Action::AddPage] {
                        let item = snapshot
                            .actions()
                            .into_iter()
                            .find(|i| i.action == Some(action))
                            .unwrap();
                        assert_eq!(item.enabled, allowed);
                        assert_eq!(item.revision, Some(app.revision));
                    }
                    MENU_SNAPSHOTS.set(0);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let targets = app.canvas_job_controls(ui, ctx, ui.clip_rect(), &frames);
                        assert_eq!(targets.len(), 3);
                    });
                    assert_eq!(
                        MENU_SNAPSHOTS.get(),
                        0,
                        "drawing a closed job card must not build the full menu"
                    );
                });
                assert_eq!(app.doc, original);
                assert_eq!(app.selected, selected);
                assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
            }
        }
    }

    #[test]
    fn long_job_and_page_names_leave_note_action_clickable_771() {
        for zoom in [1., 3.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            app.zoom = zoom;
            app.doc.jobs[0].name = "Studio – Camera ".repeat(5);
            app.doc.jobs[0].notes = "Check material".into();
            app.doc.pages[0].name = "Camera 07 · Solo simulazione".into();
            let original = app.doc.clone();
            let page = Rect::from_min_size(Pos2::new(300., 100.), Vec2::new(230., 380.));
            let (card, _) = job_control_rects(page, page.right(), zoom);
            let (body, gear, note) = job_card_layout(card, true);
            let note = note.unwrap();
            assert!(!body.intersects(note) && !body.intersects(gear));
            assert!(card.contains_rect(note) && !note.intersects(gear));
            let mut frame = |events| {
                ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            app.canvas_job_controls(
                                ui,
                                ctx,
                                ui.clip_rect(),
                                &[(original.pages[0].id, page)],
                            );
                        });
                    },
                )
            };
            let out = frame(vec![]);
            let mut names = 0;
            for entry in &out.shapes {
                if let egui::Shape::Text(text) = &entry.shape {
                    if text.galley.text().contains("Camera") {
                        names += 1;
                        assert!(text.galley.elided);
                        assert!(entry.clip_rect.right() < note.left());
                    }
                }
            }
            assert_eq!(names, if zoom < 2. { 1 } else { 2 });
            ctx.style_mut(|style| {
                style.interaction.tooltip_delay = 0.;
                style.interaction.show_tooltips_only_when_still = false;
            });
            frame(vec![egui::Event::PointerMoved(body.center())]);
            frame(vec![]);
            let hovered = frame(vec![]);
            assert!(hovered.shapes.iter().any(|entry| matches!(&entry.shape,
                egui::Shape::Text(t) if !t.galley.elided
                    && t.galley.text().contains(&original.jobs[0].name)
                    && t.galley.text().contains(&original.pages[0].name))));
            let pos = note.center();
            frame(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            assert!(app.show_job_settings_notes(None, false));
            assert_eq!(app.doc, original);
        }
    }

    #[test]
    fn job_card_stays_left_centered_and_add_page_right_centered() {
        let page = Rect::from_min_size(Pos2::new(300., 100.), Vec2::new(400., 600.));
        let (card, add) = job_control_rects(page, 1120., 3.);
        assert_eq!(card.right(), page.left() - 12.);
        assert_eq!(card.center().y, page.center().y);
        assert_eq!(add.left(), 1120. + 28.);
        assert_eq!(add.center().y, page.center().y);
        assert!(!card.intersects(page));
    }
    #[test]
    fn overview_job_cards_compact_without_changing_page_positions() {
        let page = Rect::from_min_size(Pos2::new(300., 100.), Vec2::new(120., 80.));
        let (card, add) = job_control_rects(page, page.right(), 0.97);
        assert_eq!(card.size(), Vec2::new(120., 30.));
        assert_eq!(add.size(), Vec2::splat(24.));
        assert_eq!(card.center().y, page.center().y);
        assert!(!card.intersects(page));
        assert!(!add.intersects(page));
    }

    #[test]
    fn workspace_plus_actions_preserve_current_revision_admission() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let _ = ctx.run(Default::default(), |_| {});
        let pages = app.doc.pages.len();
        let jobs = app.doc.jobs.len();
        assert!(app.dispatch_workspace_access(&ctx, crate::native_menu::Action::AddPage));
        assert_eq!(app.doc.pages.len(), pages + 1);
        assert!(app.dispatch_workspace_access(&ctx, crate::native_menu::Action::NewJob));
        assert_eq!(app.doc.jobs.len(), jobs + 1);
        assert_eq!(app.doc.pages.len(), pages + 2);
    }
}
