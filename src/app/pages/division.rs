//! Review a complete, revision-bound page proposal before one history entry.
use super::{PageId, Studio};
use crate::app::{
    editor_footer::EditorFooter,
    form_controls,
    localization::{text, text_with},
    numeric_stepper::DragValue,
    preview_workers::Latest,
};
use crate::page_division::{self, Issue, Review, Spec};
use eframe::egui::{self, Rect, Vec2};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Key {
    project: u64,
    revision: u64,
    page: PageId,
    spec: Spec,
}

impl Key {
    pub(super) fn new(app: &Studio, spec: Spec) -> Self {
        Self {
            project: app.project_epoch,
            revision: app.revision,
            page: app.doc.active_page,
            spec,
        }
    }

    fn current(self, app: &Studio) -> bool {
        app.editing_pool.is_none() && self == Self::new(app, self.spec)
    }
}

pub(super) struct State {
    key: Key,
    pending: Latest<Key, Result<Review, Issue>>,
    failure: Option<String>,
}

impl State {
    pub(super) fn new(app: &Studio, id: PageId) -> Self {
        debug_assert_eq!(id, app.doc.active_page);
        let spec = Spec {
            size: app.doc.page_size().map(|side| side * 0.5 + 10.),
            margin: 5.,
        };
        Self {
            key: Key::new(app, spec),
            pending: Latest::default(),
            failure: None,
        }
    }
}

impl Studio {
    pub(super) fn accept_division(&mut self, key: Key, review: Review) -> Result<(), String> {
        self.finish_edit();
        self.cancel_drag();
        if !key.current(self) || review.spec != key.spec {
            return Err("Stale page division".into());
        }
        let before = std::mem::replace(&mut self.doc, review.document);
        self.finish_workspace_transaction(before, Ok(()))?;
        self.select_single(None);
        self.modifier = None;
        self.fit = true;
        Ok(())
    }

    pub(super) fn division_modal(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.workspace_dialog.take() else {
            return;
        };
        let state = dialog.division.as_mut().expect("division owns the modal");
        let title = text(ctx, "division.title");
        let response = form_controls::named_dialog(
            ctx,
            egui::Id::new("workspace-divide-page"),
            &title,
            |ui| {
                let room = ctx.screen_rect().size();
                ui.set_width((room.x - 48.).clamp(270., 570.));
                ui.heading(&title);
                ui.add_space(4.);
                let spec = &mut state.key.spec;
                let previous = *spec;
                ui.scope(|ui| {
                    form_controls::outline_editable_controls(ui);
                    ui.columns(3, |columns| {
                        let [w, h] = &mut spec.size;
                        form_controls::labelled_numeric_field(
                            &mut columns[0],
                            "workspace.width",
                            super::page_dimension(w),
                        );
                        form_controls::labelled_numeric_field(
                            &mut columns[1],
                            "workspace.height",
                            super::page_dimension(h),
                        );
                        form_controls::labelled_numeric_field(
                            &mut columns[2],
                            "division.margin",
                            DragValue::new(&mut spec.margin)
                                .range(0.0..=5000.)
                                .suffix(" mm"),
                        );
                    });
                });
                if *spec != previous {
                    state.failure = None;
                }
                ui.add_space(6.);
                let height = (room.y - 290.).clamp(66., 225.);
                let mut ready = false;
                // Keep the footer's accessible IDs stable when the spinner
                // disappears between targeting Cancel and dispatching its click.
                ui.scope(|ui| {
                    if !state.key.current(self) {
                        state.pending.retire();
                        ui.colored_label(ui.visuals().error_fg_color, text(ctx, "workspace.stale"));
                    } else if let Some(detail) = &state.failure {
                        form_controls::error_details(
                            ui,
                            "workspace.notice.transaction_failed",
                            detail,
                        );
                    } else {
                        let key = state.key;
                        let answer = state.pending.ask_lazy(key, ctx, || {
                            let snapshot = self.doc.clone();
                            move |cancel| Some(page_division::build(snapshot, key.spec, cancel))
                        });
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), height),
                            egui::Sense::hover(),
                        );
                        ui.painter()
                            .rect_filled(rect, 4., ui.visuals().extreme_bg_color);
                        match answer {
                            Some(Ok(review)) => {
                                draw(ui, rect, review);
                                ready = true;
                                ui.strong(text_with(
                                    ctx,
                                    "division.summary",
                                    &[
                                        ("count", review.sheets.len().to_string()),
                                        ("cols", review.grid[0].to_string()),
                                        ("rows", review.grid[1].to_string()),
                                        ("split", review.divided.to_string()),
                                    ],
                                ));
                            }
                            Some(Err(issue)) => {
                                if let Issue::Whole { grid, bounds, .. } = issue {
                                    draw_conflict(ui, rect, *grid, *bounds, key.spec);
                                } else {
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        text(ctx, "division.unavailable"),
                                        egui::FontId::proportional(14.),
                                        ui.visuals().weak_text_color(),
                                    );
                                }
                                match issue {
                                    Issue::Invalid(detail) => form_controls::error_details(
                                        ui,
                                        "workspace.notice.transaction_failed",
                                        detail,
                                    ),
                                    Issue::Whole { name, .. } => {
                                        ui.colored_label(
                                            ui.visuals().error_fg_color,
                                            text_with(
                                                ctx,
                                                "division.whole",
                                                &[("name", name.chars().take(64).collect())],
                                            ),
                                        );
                                    }
                                    _ => {
                                        let key = match issue {
                                            Issue::Format => "division.format",
                                            Issue::Limit => "division.limit",
                                            Issue::Empty => "division.empty",
                                            Issue::Linked => "division.linked",
                                            Issue::Single => "division.single",
                                            _ => "workspace.unchanged",
                                        };
                                        ui.colored_label(
                                            ui.visuals().error_fg_color,
                                            text(ctx, key),
                                        );
                                    }
                                }
                            }
                            None => {
                                ui.put(
                                    Rect::from_center_size(rect.center(), Vec2::splat(22.)),
                                    egui::Spinner::new(),
                                );
                                ui.label(text(ctx, "division.busy"));
                            }
                        }
                    }
                });
                ui.label(text(ctx, "division.help"));
                EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text(
                        ui,
                        ready,
                        &text(ctx, "workspace.cancel"),
                        &text(ctx, "division.create"),
                    )
                })
            },
        );
        if response.inner.cancel || response.should_close() {
            self.notice = text(ctx, "workspace.unchanged");
            return;
        }
        if response.inner.apply {
            if let Some(Ok(proposal)) = state.pending.take_answer(&state.key) {
                let count = proposal.sheets.len();
                match self.accept_division(state.key, proposal) {
                    Ok(()) => {
                        self.notice =
                            text_with(ctx, "division.done", &[("count", count.to_string())]);
                        return;
                    }
                    Err(reason) => state.failure = Some(reason),
                }
            }
        }
        self.workspace_dialog = Some(dialog);
    }
}

fn draw(ui: &egui::Ui, rect: Rect, review: &Review) {
    let painter = ui.painter_at(rect);
    let [cols, rows] = review.grid.map(|n| n as f32);
    let [width, height] = review.spec.size.map(|v| v as f32);
    let gap = (rect.height() / rows).min(rect.width() / cols).min(30.) * 0.2;
    let scale = ((rect.width() - gap * (cols + 1.)) / (width * cols))
        .min((rect.height() - gap * (rows + 1.)) / (height * rows));
    let size = Vec2::new(width, height) * scale;
    let step = size + Vec2::splat(gap);
    let base = rect.center() - (step * Vec2::new(cols, rows) - Vec2::splat(gap)) * 0.5;
    let ink = ui.visuals().strong_text_color();
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    for cell in 0..review.grid[0] * review.grid[1] {
        let col = cell % review.grid[0];
        let row = cell / review.grid[0];
        let origin = base + Vec2::new(col as f32, row as f32) * step;
        let tile = Rect::from_min_size(origin, size);
        let Some(sheet) = review.sheets.iter().find(|s| s.cell == cell) else {
            painter.rect_stroke(tile, 1., border, egui::StrokeKind::Inside);
            continue;
        };
        painter.rect_filled(tile, 1., ui.visuals().widgets.inactive.bg_fill);
        let area = tile.shrink(review.spec.margin as f32 * scale);
        painter.rect_filled(area, 0., ui.visuals().panel_fill);
        painter.rect_stroke(area, 0., border, egui::StrokeKind::Inside);
        for edge in &sheet.edges {
            painter.line_segment(
                edge.map(|p| origin + Vec2::new(p.x as f32, p.y as f32) * scale),
                egui::Stroke::new(1.45, ink),
            );
        }
        if size.x >= 50. && size.y >= 36. {
            painter.text(
                origin + Vec2::new(5., 3.),
                egui::Align2::LEFT_TOP,
                format!("{}–{}", row + 1, col + 1),
                egui::FontId::proportional(11.),
                ui.visuals().hyperlink_color,
            );
        }
    }
}

/// A blocked proposal has no output sheets. Show the offending bounds in
/// source coordinates, relative to the usable area of the first sheet.
fn draw_conflict(
    ui: &egui::Ui,
    rect: Rect,
    [cols, rows]: [usize; 2],
    bounds: kurbo::Rect,
    spec: Spec,
) {
    let painter = ui.painter_at(rect);
    let [w, h] = spec.size.map(|s| (s - 2. * spec.margin) as f32);
    let total = Vec2::new(w * cols as f32, h * rows as f32);
    let room = rect.shrink(10.).size();
    let scale = (room.x / total.x).min(room.y / total.y);
    let area = Rect::from_center_size(rect.center(), total * scale);
    let at = |x: f32, y: f32| area.min + Vec2::new(x, y) * scale;
    let blocked = Rect::from_min_max(
        at(bounds.x0 as f32, bounds.y0 as f32),
        at(bounds.x1 as f32, bounds.y1 as f32),
    );
    let ink = ui.visuals().error_fg_color;
    let stroke = egui::Stroke::new(1.3, ui.visuals().text_color());
    painter.rect_filled(area, 1., ui.visuals().panel_fill);
    painter.rect_filled(blocked, 0., ink.gamma_multiply(0.14));
    painter.rect_stroke(area, 1., stroke, egui::StrokeKind::Inside);
    for col in 1..cols {
        let x = col as f32 * w;
        painter.line_segment([at(x, 0.), at(x, total.y)], stroke);
    }
    for row in 1..rows {
        let y = row as f32 * h;
        painter.line_segment([at(0., y), at(total.x, y)], stroke);
    }
    painter.rect_stroke(
        blocked.expand(0.5),
        0.,
        egui::Stroke::new(2., ink),
        egui::StrokeKind::Middle,
    );
}

#[test]
fn quality869_cancel_remains_addressable_when_the_division_finishes() {
    use egui::accesskit::{Action, ActionRequest, Role};
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.add(
        "Panel",
        crate::document::Geometry::Rectangle,
        [10., 10.],
        [240., 155.],
    );
    let original = app.doc.clone();
    assert!(app.dispatch_workspace_menu(
        crate::native_menu::Action::DividePage,
        Some(app.doc.active_page)
    ));
    let division = app
        .workspace_dialog
        .as_mut()
        .unwrap()
        .division
        .as_mut()
        .unwrap();
    let key = division.key;
    let (release, gate) = mpsc::channel();
    let snapshot = original.clone();
    division.pending.ask(key, &ctx, move |cancel| {
        gate.recv_timeout(Duration::from_secs(10)).ok()?;
        Some(page_division::build(snapshot, key.spec, cancel))
    });
    let cancel = text(&ctx, "workspace.cancel");
    let create = text(&ctx, "division.create");
    let render = |app: &mut Studio, events| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(1366., 768.),
                )),
                events,
                ..Default::default()
            },
            |ctx| app.workspace_modal(ctx),
        )
    };
    render(&mut app, vec![]);
    let buttons = |app: &mut Studio| {
        let nodes = render(app, vec![])
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes;
        let button = |label: &str| {
            nodes
                .iter()
                .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label))
                .unwrap()
        };
        (button(&cancel).0, !button(&create).1.is_disabled())
    };
    let (target, ready) = buttons(&mut app);
    assert!(!ready);
    release.send(()).unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while !buttons(&mut app).1 {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
    }
    render(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target,
            data: None,
        })],
    );
    assert!(
        app.workspace_dialog.is_none(),
        "Cancel stopped responding after the review became ready"
    );
    assert_eq!(app.doc, original);
    assert!(app.history.undo.is_empty());
}
