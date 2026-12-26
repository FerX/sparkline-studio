use super::*;
use crate::app::{editor_footer::EditorFooter, form_controls, icons, typography};
use crate::preferences::transfer::{
    archive::*,
    merge::{Kind as Difference, Stats},
};
use eframe::egui::{self, Align, Layout, Rect, RichText, Ui, Vec2};
const TITLES: [&str; COUNT] = [
    "profile.prefs",
    "profile.presets",
    "profile.devices",
    "profile.materials",
    "profile.macros",
    "profile.positions",
    "profile.actions",
    "profile.symbols",
    "profile.fonts",
];
const ICONS: [&str; COUNT] = [
    "settings",
    "edit",
    "devices",
    "tab-layers",
    "action-copy",
    "pan",
    "settings",
    "edit",
    "text",
];
fn size(bytes: usize) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{} kB", bytes.div_ceil(1000))
    }
}
fn number(n: usize) -> String {
    if n == 0 {
        "–".into()
    } else {
        n.to_string()
    }
}
pub(super) fn hint(ui: &mut Ui, message: &str) {
    let fill = ui.visuals().hyperlink_color.gamma_multiply(0.13);
    egui::Frame::new()
        .fill(fill)
        .corner_radius(4.)
        .inner_margin(9.)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(message);
        });
}
pub(super) fn tiles(ui: &mut Ui, lang: LanguagePreference, low: bool) -> (bool, bool) {
    ui.horizontal(|ui| {
        let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
        let mut tile = |key: &str, detail: &str, icon: &str| {
            let title = tr(lang, key);
            let (r, response) = ui.allocate_exact_size(
                Vec2::new(width, if low { 56. } else { 72. }),
                egui::Sense::click(),
            );
            let response = form_controls::describe_button(response, title.clone());
            let style = *ui.style().interact(&response);
            ui.painter().rect(
                r,
                4.,
                style.weak_bg_fill,
                style.bg_stroke,
                egui::StrokeKind::Inside,
            );
            icons::paint(
                ui,
                icon,
                Rect::from_center_size(r.left_center() + Vec2::new(25., 0.), Vec2::splat(28.)),
                ui.visuals().hyperlink_color,
            );
            let area = Rect::from_min_max(r.min + Vec2::new(48., 0.), r.max - Vec2::new(6., 0.));
            let mut labels = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(area)
                    .layout(Layout::top_down(Align::Min)),
            );
            labels.set_clip_rect(area.intersect(ui.clip_rect()));
            labels.spacing_mut().item_spacing.y = 2.;
            labels.add_space(if low { 4. } else { 11. });
            labels.label(typography::emphasis(&labels, &title));
            labels.small(tr(lang, detail));
            response.clicked()
        };
        (
            tile("profile.export", "profile.export_help", "action-save"),
            tile("backup.import", "profile.open_help", "action-open"),
        )
    })
    .inner
}
pub(super) fn settings(ui: &mut Ui, lang: LanguagePreference, old: &Policy) -> Option<Policy> {
    let t = |k: &str| tr(lang, k);
    let mut next = old.clone();
    ui.strong(t("profile.automatic"));
    ui.checkbox(&mut next.enabled, t("profile.enable"));
    ui.add_enabled_ui(next.enabled, |ui| {
        ui.horizontal(|ui| {
            ui.add_sized([108., 24.], egui::Label::new(t("profile.frequency")));
            let choices = [
                (1, "profile.daily"),
                (7, "profile.weekly"),
                (30, "profile.monthly"),
            ];
            let label = choices.iter().find(|c| c.0 == next.days).unwrap().1;
            egui::ComboBox::from_id_salt("frequency")
                .width(160.)
                .selected_text(t(label))
                .show_ui(ui, |ui| {
                    for (d, k) in choices {
                        ui.selectable_value(&mut next.days, d, t(k));
                    }
                });
            ui.label(t("profile.keep"));
            egui::ComboBox::from_id_salt("retention")
                .width(65.)
                .selected_text(next.keep.to_string())
                .show_ui(ui, |ui| {
                    for n in [5, 10, 20, 30] {
                        ui.selectable_value(&mut next.keep, n, n.to_string());
                    }
                });
        });
    });
    ui.horizontal(|ui| {
        ui.add_sized([108., 24.], egui::Label::new(t("profile.destination")));
        let dir = next
            .directory
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| t("profile.local"));
        let width = ui.available_width() - if next.directory.is_some() { 46. } else { 0. };
        if ui
            .add_sized(
                [width, 26.],
                egui::Button::new(format!("{dir} …")).truncate(),
            )
            .on_hover_text(dir)
            .clicked()
        {
            if let Some(selected) = rfd::FileDialog::new().pick_folder() {
                next.directory = Some(selected)
            }
        }
        if next.directory.is_some() && ui.button("×").on_hover_text(t("profile.local")).clicked() {
            next.directory = None
        }
    });
    ui.checkbox(&mut next.update, t("profile.update"));
    (next != *old).then_some(next)
}
fn kind(k: Kind) -> &'static str {
    match k {
        Kind::Periodic => "profile.periodic",
        Kind::Update => "profile.pre_update",
        Kind::Restore => "profile.pre_restore",
    }
}
pub(super) fn copies(
    ui: &mut Ui,
    lang: LanguagePreference,
    list: &[CopyInfo],
    max: usize,
) -> Option<CopyInfo> {
    let t = |k: &str| tr(lang, k);
    let mut open = None;
    if list.is_empty() {
        ui.weak(t("profile.empty"));
    }
    for c in list.iter().take(max) {
        ui.horizontal(|ui| {
            ui.add_sized(
                [173., 24.],
                egui::Label::new(RichText::new(&c.date).small()).truncate(),
            )
            .on_hover_text(c.path.display().to_string());
            ui.label(t(kind(c.kind)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t("profile.open")).clicked() {
                    open = Some(c.clone())
                }
                ui.weak(size(c.size));
            });
        });
    }
    open
}
fn stats_text(s: &Stats, lang: LanguagePreference) -> String {
    let counts = [
        (s.add, "profile.add"),
        (s.overwrite, "profile.overwrite"),
        (s.remove, "profile.remove"),
    ];
    counts
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, k)| format!("{n} {}", tr(lang, k)))
        .collect::<Vec<_>>()
        .join("   ·   ")
}
fn total(plan: &Plan) -> Stats {
    let mut sum = Stats::default();
    for (i, s) in plan.stats().iter().enumerate() {
        if plan.selected[i] {
            sum.add += s.add;
            sum.remove += s.remove;
            sum.overwrite += s.overwrite;
            sum.conflicts += s.conflicts;
        }
    }
    sum
}

impl Panel {
    pub(in crate::app::settings_editor) fn dialog(
        &mut self,
        ctx: &egui::Context,
        p: &Preferences,
        path: &Path,
        blocked: bool,
    ) -> bool {
        if self.page == Page::Home || self.busy() {
            return false;
        }
        let page = self.page;
        let lang = p.display.language;
        let t = |k: &str| tr(lang, k);
        let (title, action) = match page {
            Page::Home => unreachable!(),
            Page::Export => ("profile.export", "profile.write"),
            Page::Review => ("profile.restore", "profile.summary"),
            Page::Confirm => ("profile.confirm", "profile.apply"),
            Page::Detail(_) => ("profile.custom", "profile.accept"),
            Page::History => ("profile.history", "close"),
            Page::Complete => ("profile.complete", "close"),
            Page::Undo => ("backup.undo_review", "backup.confirm"),
        };
        let title = t(title);
        let mut back = false;
        let mut apply = false;
        let mut switch = None;
        let mut open = None;
        let screen = ctx.screen_rect();
        let response = form_controls::named_dialog(
            ctx,
            egui::Id::new(("profile-dialog", page)),
            &title,
            |ui| {
                ui.set_width((screen.width() - 66.).clamp(480., MODAL_WIDTH));
                ui.heading(&title);
                let compact = screen.height() < 660.;
                ui.spacing_mut().item_spacing.y = if compact { 4. } else { 7. };
                let mut can = !blocked;
                let mut footer_note = None;
                let bg = crate::app::ui::panel_fill(ctx);
                egui::Frame::new()
                    .fill(bg)
                    .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                    .corner_radius(4.)
                    .inner_margin(11.)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt(page)
                            .max_height(
                                (screen.height() - if compact { 177. } else { 200. }).max(120.),
                            )
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                match page {
                                    Page::Export => {
                                        let s = self.export.as_ref().unwrap();
                                        let mut all = self.mask.iter().all(|v| *v);
                                        ui.horizontal(|ui| {
                                            if ui
                                                .add(
                                                    egui::Checkbox::new(&mut all, t("profile.all"))
                                                        .indeterminate(
                                                            !self.mask.iter().all(|b| *b)
                                                                && self.mask.contains(&true),
                                                        ),
                                                )
                                                .changed()
                                            {
                                                self.mask.fill(all)
                                            }
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.weak(format!(
                                                        "{} / {COUNT}",
                                                        self.mask.iter().filter(|v| **v).count()
                                                    ));
                                                },
                                            );
                                        });
                                        let mut estimate = 0;
                                        for i in 0..COUNT {
                                            ui.separator();
                                            ui.horizontal(|ui| {
                                                ui.set_min_height(if compact { 29. } else { 34. });
                                                ui.checkbox(&mut self.mask[i], "")
                                                    .on_hover_text(t(TITLES[i]));
                                                let (r, _) = ui.allocate_exact_size(
                                                    Vec2::splat(20.),
                                                    egui::Sense::hover(),
                                                );
                                                icons::paint(
                                                    ui,
                                                    ICONS[i],
                                                    r,
                                                    ui.visuals().hyperlink_color,
                                                );
                                                ui.vertical(|ui| {
                                                    ui.spacing_mut().item_spacing.y = 0.;
                                                    ui.set_max_width(ui.available_width() - 154.);
                                                    if ui
                                                        .add(
                                                            egui::Label::new(t(TITLES[i]))
                                                                .sense(egui::Sense::click()),
                                                        )
                                                        .clicked()
                                                    {
                                                        self.mask[i] = !self.mask[i]
                                                    }
                                                    ui.small(t(&format!("profile.hint{i}")));
                                                });
                                                ui.with_layout(
                                                    Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        ui.add_sized(
                                                            [75., 23.],
                                                            egui::Label::new(size(s.sizes[i])),
                                                        );
                                                        ui.label(s.counts[i].to_string());
                                                    },
                                                );
                                            });
                                            if self.mask[i] {
                                                estimate += s.sizes[i]
                                            }
                                        }
                                        ui.separator();
                                        ui.horizontal(|ui| {
                                            ui.strong(t("profile.estimated"));
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.strong(size(estimate));
                                                },
                                            );
                                        });
                                        can &= self.mask.contains(&true);
                                        footer_note = Some(t(if self.mask[AUTOMATIONS] {
                                            "profile.actions_note"
                                        } else {
                                            "profile.exclusions"
                                        }));
                                    }
                                    Page::Complete => {
                                        hint(ui, &t("profile.completed_help"));
                                        ui.label(t("profile.safety"));
                                    }
                                    Page::History => {
                                        open = copies(
                                            ui,
                                            lang,
                                            &self.history.as_ref().unwrap().copies,
                                            usize::MAX,
                                        )
                                    }
                                    Page::Undo => {
                                        let review = self.undo.as_ref().unwrap();
                                        ui.label(t("backup.undo_warning"));
                                        for key in &review.differences {
                                            ui.label(t(key));
                                        }
                                        ui.label(format!(
                                            "{}   {}",
                                            t("backup.restored"),
                                            review.added
                                        ));
                                        if !review.templates.is_empty() {
                                            ui.label(t("backup.devices"));
                                            for label in &review.templates {
                                                ui.label(label);
                                            }
                                        }
                                        if review.skipped > 0 {
                                            ui.label(format!(
                                                "{}   {}",
                                                t("backup.skipped"),
                                                review.skipped
                                            ));
                                        }
                                        for (old, new) in &review.renamed {
                                            ui.label(format!("{old} → {new}"));
                                        }
                                        can &= review.next != review.before;
                                    }
                                    Page::Review | Page::Confirm => {
                                        let r = self.preview.as_mut().unwrap();
                                        ui.horizontal(|ui| {
                                            let name = r
                                                .receipt
                                                .as_ref()
                                                .map(|c| t(kind(c.kind)))
                                                .unwrap_or_else(|| {
                                                    r.file
                                                        .file_name()
                                                        .unwrap_or_default()
                                                        .to_string_lossy()
                                                        .to_string()
                                                });
                                            ui.add_sized(
                                                [ui.available_width() - 172., 22.],
                                                egui::Label::new(RichText::new(name).strong())
                                                    .truncate(),
                                            );
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(t("profile.verified"));
                                                },
                                            );
                                        });
                                        if page == Page::Review {
                                            if let Some(i) = review(ui, lang, &mut r.plan) {
                                                self.previous =
                                                    r.plan.rows.iter().map(|r| r.choice).collect();
                                                self.filter =
                                                    usize::from(r.plan.stats()[i].conflicts > 0);
                                                switch = Some(Page::Detail(i));
                                            }
                                        } else {
                                            for (i, s) in r
                                                .plan
                                                .stats()
                                                .iter()
                                                .enumerate()
                                                .filter(|(_, s)| s.changes() > 0)
                                            {
                                                ui.separator();
                                                ui.horizontal(|ui| {
                                                    ui.strong(t(TITLES[i]));
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            ui.label(stats_text(s, lang));
                                                        },
                                                    );
                                                });
                                            }
                                            hint(ui, &t("profile.protection"));
                                        }
                                        let counts = total(&r.plan);
                                        can &= counts.changes() > 0 && self.message.is_none();
                                        if counts.changes() > 0 {
                                            let summary = stats_text(&counts, lang);
                                            hint(
                                                ui,
                                                &format!(
                                                    "{}     ·     {} {}",
                                                    summary,
                                                    counts.conflicts,
                                                    t("profile.conflicts")
                                                ),
                                            );
                                        } else {
                                            hint(ui, &t("profile.no_change"))
                                        }
                                        footer_note = Some(t("profile.safety"));
                                    }
                                    Page::Detail(i) => detail(
                                        ui,
                                        lang,
                                        self.preview.as_mut().unwrap(),
                                        i,
                                        &mut self.filter,
                                    ),
                                    _ => {}
                                }
                            });
                    });
                if blocked {
                    ui.colored_label(ui.visuals().warn_fg_color, t("backup.unsaved"));
                } else if let Some(msg) = footer_note {
                    ui.small(msg);
                }
                EditorFooter::below(ui, |f, ui| {
                    if matches!(page, Page::History | Page::Complete) {
                        back = f.dismiss(ui, &t("close"));
                        return;
                    }
                    let a = f.actions_with_text(
                        ui,
                        can,
                        &t(if page == Page::Confirm {
                            "profile.back"
                        } else {
                            "settings_cancel"
                        }),
                        &t(action),
                    );
                    apply = a.apply;
                    back = a.cancel;
                });
            },
        );
        if back || response.should_close() {
            self.page = match page {
                Page::Detail(_) => {
                    for (row, c) in self
                        .preview
                        .as_mut()
                        .unwrap()
                        .plan
                        .rows
                        .iter_mut()
                        .zip(&self.previous)
                    {
                        row.choice = *c
                    }
                    Page::Review
                }
                Page::Confirm => Page::Review,
                _ => {
                    self.preview = None;
                    self.export = None;
                    self.undo = None;
                    Page::Home
                }
            };
        } else if let Some(c) = open {
            self.page = Page::Home;
            self.inspect(path, p, c.path.clone(), Some(c))
        } else if let Some(next) = switch {
            self.page = next
        } else if apply {
            match page {
                Page::Export => self.write(),
                Page::Review => self.page = Page::Confirm,
                Page::Detail(_) => {
                    self.preview.as_mut().unwrap().plan.mode = Mode::Custom;
                    self.page = Page::Review
                }
                Page::Confirm => self.restore(path),
                Page::Undo => {
                    let u = self.undo.take().unwrap();
                    self.page = Page::Home;
                    self.start(true, move |cancel| {
                        u.publish(cancel).map(|p| Done::Legacy(Box::new(p)))
                    });
                }
                _ => {}
            }
        }
        true
    }
}
fn review(ui: &mut Ui, lang: LanguagePreference, plan: &mut Plan) -> Option<usize> {
    let t = |key: &str| tr(lang, key);
    let mut selected = None;
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 2. * ui.spacing().item_spacing.x) / 3.;
        for (m, key) in [
            (Mode::Merge, "profile.merge"),
            (Mode::Replace, "profile.replace"),
            (Mode::Custom, "profile.custom"),
        ] {
            if ui
                .add_sized([w, 30.], egui::Button::new(t(key)).selected(plan.mode == m))
                .clicked()
            {
                plan.mode = m
            }
        }
    });
    let text = match plan.mode {
        Mode::Merge => "profile.merge_help",
        Mode::Replace => "profile.replace_help",
        Mode::Custom => "profile.custom_help",
    };
    if plan.mode == Mode::Replace {
        ui.colored_label(ui.visuals().warn_fg_color, t(text));
    } else {
        ui.label(t(text));
    }
    let widths = [ui.available_width() - 395., 86., 69., 55., 70., 75.];
    ui.horizontal(|ui| {
        for (i, key) in [
            "profile.category",
            "profile.here",
            "profile.file",
            "profile.new",
            "profile.conflicts",
        ]
        .iter()
        .enumerate()
        {
            let label = egui::Label::new(RichText::new(t(key)).small());
            if i == 0 {
                ui.allocate_ui_with_layout(
                    Vec2::new(widths[0], 18.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_width(widths[0]);
                        ui.add(label);
                    },
                );
            } else {
                ui.add_sized([widths[i], 18.], label);
            }
        }
    });
    let low = ui.ctx().screen_rect().height() < 660.;
    for (i, s) in plan.stats().iter().enumerate() {
        if !low {
            ui.separator();
        }
        ui.add_enabled_ui(plan.incoming.included[i], |ui| {
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(widths[0], 23.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_width(widths[0]);
                        ui.checkbox(&mut plan.selected[i], t(TITLES[i]));
                    },
                );
                for (j, n) in [s.local, s.incoming, s.new, s.conflicts].iter().enumerate() {
                    let mut text = RichText::new(number(*n));
                    if *n > 0 && j >= 2 && plan.selected[i] {
                        text = text.color(if j == 2 {
                            ui.visuals().hyperlink_color
                        } else {
                            ui.visuals().warn_fg_color
                        })
                    }
                    ui.add_sized([widths[j + 1], 23.], egui::Label::new(text));
                }
                if plan.selected[i]
                    && (s.conflicts > 0 || plan.mode == Mode::Custom)
                    && s.incoming > 0
                    && ui.link(t("profile.inspect")).clicked()
                {
                    selected = Some(i)
                }
            });
        });
    }
    selected
}
fn detail(
    ui: &mut Ui,
    lang: LanguagePreference,
    r: &mut Preview,
    group: usize,
    filter: &mut usize,
) {
    let t = |key: &str| tr(lang, key);
    ui.horizontal(|ui| {
        ui.strong(t(TITLES[group]));
        for (i, key) in ["profile.every", "profile.conflicts", "profile.new"]
            .iter()
            .enumerate()
        {
            ui.selectable_value(filter, i, t(key));
        }
    });
    let hidden: std::collections::BTreeSet<_> = r
        .plan
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| (row.choice == Choice::Local).then_some(i))
        .collect();
    let mut visible = 0;
    for (i, (item, row)) in r
        .plan
        .incoming
        .items
        .iter()
        .zip(&mut r.plan.rows)
        .enumerate()
    {
        if item.group != group
            || *filter == 1 && row.kind != Difference::Conflict
            || *filter == 2 && row.kind != Difference::New
        {
            continue;
        }
        visible += 1;
        ui.separator();
        let skipped = row.parent.is_some_and(|p| hidden.contains(&p));
        let height = if row.kind == Difference::Conflict {
            if row.choice == Choice::Both {
                81.
            } else {
                60.
            }
        } else {
            32.
        };
        if !ui.is_rect_visible(Rect::from_min_size(
            ui.next_widget_position(),
            Vec2::new(ui.available_width(), height),
        )) {
            ui.allocate_space(Vec2::new(ui.available_width(), height));
            continue;
        }
        ui.push_id(i, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(height);
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 196.);
                    ui.spacing_mut().item_spacing.y = 2.;
                    let label = if item.scope.is_empty() {
                        item.name.clone()
                    } else {
                        format!("{} · {}", item.scope, item.name)
                    };
                    ui.add(egui::Label::new(RichText::new(label).strong()).truncate());
                    if let Some(j) = row.local.filter(|_| row.kind == Difference::Conflict) {
                        let local = &r.local.bundle.items[j];
                        let (a, b) = comparison(local, item);
                        for (key, value) in [("profile.here", a), ("profile.file", b)] {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{} · {value}", t(key))).small(),
                                )
                                .truncate(),
                            )
                            .on_hover_text(value);
                        }
                    }
                    if row.choice == Choice::Both {
                        ui.colored_label(
                            ui.visuals().hyperlink_color,
                            row.alternate.as_deref().unwrap_or_default(),
                        );
                    }
                });
                if skipped {
                    ui.weak(t("profile.library_skipped"));
                    return;
                }
                if row.kind == Difference::Same {
                    ui.weak(t("profile.same"));
                    return;
                }
                let options = [
                    (
                        Choice::Local,
                        if row.kind == Difference::New {
                            "profile.skip"
                        } else {
                            "profile.keep_local"
                        },
                    ),
                    (Choice::Incoming, "profile.take"),
                    (Choice::Both, "profile.both"),
                ];
                let key = options.iter().find(|v| v.0 == row.choice).unwrap().1;
                egui::ComboBox::from_id_salt(("decision", i))
                    .width(176.)
                    .selected_text(t(key))
                    .show_ui(ui, |ui| {
                        for (choice, id) in options {
                            if choice != Choice::Both || row.alternate.is_some() {
                                ui.selectable_value(&mut row.choice, choice, t(id));
                            }
                        }
                    });
            })
        });
    }
    if visible == 0 {
        ui.weak(t("profile.empty_filter"));
    }
}
fn comparison(a: &Item, b: &Item) -> (String, String) {
    if matches!(a.group, FONTS | SYMBOLS) {
        let measure = |e: &Item| {
            if e.group == FONTS {
                size(e.value.as_str().unwrap_or_default().len() * 3 / 4)
            } else {
                format!(
                    "{} · {}",
                    e.value[0]["collection_version"]
                        .as_str()
                        .unwrap_or_default(),
                    size(e.value[1].as_str().unwrap_or_default().len())
                )
            }
        };
        return (measure(a), measure(b));
    }
    if a.group == POSITIONS {
        let coordinates = |e: &Item| format!("X {}   Y {} mm", e.value[2][0], e.value[2][1]);
        return (coordinates(a), coordinates(b));
    }
    fn difference<'a>(a: &'a Value, b: &'a Value) -> (&'a Value, &'a Value) {
        match (a, b) {
            (Value::Object(a), Value::Object(b)) => {
                for (k, v) in a {
                    if let Some(w) = b.get(k).filter(|x| *x != v) {
                        return difference(v, w);
                    }
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                for (v, w) in a.iter().zip(b) {
                    if v != w {
                        return difference(v, w);
                    }
                }
            }
            _ => {}
        }
        (a, b)
    }
    let (a, b) = difference(&a.value, &b.value);
    let short = |v: &Value| {
        v.as_str()
            .map_or_else(|| v.to_string(), |s| s.chars().take(70).collect())
            .replace(['\r', '\n'], " ")
            .chars()
            .take(70)
            .collect()
    };
    (short(a), short(b))
}
