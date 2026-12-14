//! Upper toolbar layout, command projection, and overflow.
use super::*;
use crate::app::menu_commands::document_actions::{self, DocumentActions};
use crate::app::menu_commands::selection_actions::{
    SelectionActions, SelectionButton, EFFECTS, OFFSET, UNION,
};
use crate::app::selection_transform::{
    TransformActions, MIRROR_HORIZONTAL, MIRROR_VERTICAL, PRECISE_MOVE,
};

pub(super) struct ToolbarActions<'a> {
    document: &'a DocumentActions,
    transforms: TransformActions,
    selection: SelectionActions,
    editors_idle: bool,
}

const MEASURE: SelectionButton = SelectionButton {
    action: crate::native_menu::Action::Measurement,
    title: "measure",
    icon: "measure",
};

// Includes the longest supported signed millimetre values at the configured
// precision plus lock/reference/rotation controls. Keeping this allocation
// fixed prevents following tool groups from moving with the displayed value.
const TRANSFORM_PREFIX_WIDTH: f32 = 458.;
const OVERFLOW_MENU: &str = "toolbar-overflow-menu";

#[derive(Clone, Copy)]
struct OverflowMenu {
    bar: egui::Id,
    anchor: egui::Id,
    layer: egui::LayerId,
}

/// Paired rows share the same reserved columns, even when one row has fewer tools.
fn toolbar_group_row(
    ui: &mut egui::Ui,
    id: (&str, bool),
    columns: usize,
    add: impl FnOnce(&mut egui::Ui),
) {
    let metrics = ui_metrics::get(ui.ctx());
    let width = metrics.group_width(columns, ui.spacing().item_spacing.x);
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(width, metrics.row_height), egui::Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id)
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.set_min_height(metrics.row_height);
    add(&mut row);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new(("toolbar-group-test", id)), rect));
}

/// Divide semantic sections within the existing inter-item gap; reserve no extra row.
fn toolbar_section_divider(ui: &egui::Ui) {
    let x = ui.cursor().left() - ui.spacing().item_spacing.x * 0.5;
    let top = ui.max_rect().top() + 5.;
    let bottom = ui.max_rect().bottom() - 5.;
    ui.painter().line_segment(
        [egui::pos2(x, top), egui::pos2(x, bottom)],
        egui::Stroke::new(
            1.,
            ui.visuals()
                .widgets
                .noninteractive
                .fg_stroke
                .color
                .gamma_multiply(0.45),
        ),
    );
}

/// Preserve complete paired groups, reserving a real More target before overflow.
pub(super) fn toolbar_visible_groups(
    available: f32,
    metrics: ui_metrics::UiMetrics,
    gap: f32,
) -> usize {
    let separator = gap * 2. + 2.;
    let widths = [3, 1, 9].map(|columns| metrics.group_width(columns, gap));
    let full = widths.iter().sum::<f32>() + separator * 2.;
    if available >= full {
        return 3;
    }
    let more = 76.;
    let mut used = 0.;
    let mut visible = 0;
    for width in widths.into_iter().take(2) {
        if used + width + separator + more > available {
            break;
        }
        used += width + separator;
        visible += 1;
    }
    visible
}

impl Studio {
    pub(in crate::app) fn toolbar_overflow_is_open(ctx: &egui::Context) -> bool {
        ctx.data(|data| {
            data.get_temp::<OverflowMenu>(egui::Id::new(OVERFLOW_MENU))
                .is_some()
        })
    }

    pub(in crate::app) fn toolbar_overflow_owns_keyboard(ctx: &egui::Context) -> bool {
        let menu = ctx.data(|data| data.get_temp::<OverflowMenu>(egui::Id::new(OVERFLOW_MENU)));
        menu.is_some_and(|menu| ctx.memory(|memory| memory.top_modal_layer() == Some(menu.layer)))
    }

    fn dismiss_hidden_toolbar_overflow(ctx: &egui::Context) {
        let id = egui::Id::new(OVERFLOW_MENU);
        let menu = ctx.data_mut(|data| {
            let menu = data.get_temp::<OverflowMenu>(id);
            data.remove::<OverflowMenu>(id);
            menu
        });
        if let Some(menu) = menu {
            let mut bar = egui::menu::BarState::load(ctx, menu.bar);
            if bar.as_ref().is_some_and(|root| root.id == menu.anchor) {
                *bar = egui::menu::MenuRootManager::default();
                bar.store(ctx, menu.bar);
            }
        }
    }

    pub(super) fn toolbar_actions<'a>(
        &self,
        document: &'a DocumentActions,
        document_idle: bool,
    ) -> ToolbarActions<'a> {
        ToolbarActions {
            document,
            transforms: self.transform_actions(document_idle),
            selection: self.selection_actions(document_idle),
            editors_idle: document.editor_input.admits(EditorAction::Open) && document_idle,
        }
    }
}

impl Studio {
    fn view_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        icons::menu_row_style(ui);
        use crate::app::view_preferences::ViewPreference;
        use crate::preferences::{LanguagePreference, ThemePreference};
        let mut grid = self.grid;
        if ui.checkbox(&mut grid, text(ctx, "grid")).changed() {
            self.change_view_preference(ctx, ViewPreference::Grid(grid));
        }
        let mut file_fills = self.preferences.display.file_fills;
        if ui
            .checkbox(&mut file_fills, text(ctx, "file_fills"))
            .on_hover_text(text(ctx, "settings_file_fills_help"))
            .changed()
        {
            self.change_view_preference(ctx, ViewPreference::FileFills(file_fills));
        }
        let mut snap = self.snap;
        if ui.checkbox(&mut snap, text(ctx, "snap")).changed() {
            self.change_view_preference(ctx, ViewPreference::Snap(snap));
        }
        let dark = ctx.style().visuals.dark_mode;
        let appearance = if dark {
            text(ctx, "appearance_light")
        } else {
            text(ctx, "appearance_dark")
        };
        if ui.button(appearance).clicked()
            && self.change_view_preference(
                ctx,
                ViewPreference::Theme(if dark {
                    ThemePreference::Light
                } else {
                    ThemePreference::Dark
                }),
            )
        {
            ui.close_menu();
        }
        if ui.button(text(ctx, "language")).clicked() {
            let next = if locale(ctx) == UiLocale::English {
                LanguagePreference::Italian
            } else {
                LanguagePreference::English
            };
            if self.change_view_preference(ctx, ViewPreference::Language(next)) {
                ui.close_menu();
            }
        }
        self.view_preference_feedback(ui, ctx);
    }

    pub(super) fn toolbar_overflow(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        visible_groups: usize,
        actions: &ToolbarActions<'_>,
    ) -> (Option<egui::Id>, Option<egui::Id>) {
        icons::menu_row_style(ui);
        if self.chat_owns_project_input() {
            ui.disable();
        }
        let mut first = None;
        let mut remember_first = |response: &egui::Response| {
            if response.enabled() {
                first.get_or_insert(response.id);
            }
        };
        if visible_groups == 0 {
            let fit = ui.button(text(ctx, "fit_active_page"));
            remember_first(&fit);
            if fit.clicked() {
                self.return_to_page_editing();
                self.fit = true;
                ui.close_menu();
            }
            if ui
                .add_enabled(
                    self.tool_switch_available(ctx),
                    egui::SelectableLabel::new(self.tool == Tool::Pan, text(ctx, "pan_shortcut")),
                )
                .clicked()
                && self.dispatch_menu(ctx, crate::native_menu::Action::PanTool)
            {
                ui.close_menu();
            }
            if ui.button(text(ctx, "zoom_in")).clicked() {
                self.zoom_view(1.2);
                ui.close_menu();
            }
            if ui.button(text(ctx, "zoom_out")).clicked() {
                self.zoom_view(1. / 1.2);
                ui.close_menu();
            }
            self.selection_overflow_button(
                ui,
                ctx,
                MEASURE,
                (!actions.editors_idle).then_some("toolbar.finish_operation"),
            );
            menu_style::disclosure(ui, &text(ctx, "jobs_pages"), "toolbar-workspace", |ui| {
                self.workspace_access_menu(ui, ctx, None, true);
            });
            menu_style::disclosure(ui, &text(ctx, "view"), "toolbar-view", |ui| {
                self.view_menu(ui, ctx);
            });
        }
        if visible_groups < 2 {
            if visible_groups == 0 {
                ui.separator();
            }
            let mut effects = EFFECTS;
            effects.title = "context.effects";
            remember_first(&self.selection_overflow_button(
                ui,
                ctx,
                effects,
                actions.selection.disabled_hint(SelectionAction::Effects),
            ));
            let nesting = ui.add_enabled(
                actions.editors_idle && actions.document.artwork,
                egui::Button::new(text(ctx, "nesting.title")),
            );
            remember_first(&nesting);
            if nesting.clicked() {
                self.dispatch_menu(ctx, crate::native_menu::Action::Nesting);
                ui.close_menu();
            }
        }
        if visible_groups < 2 {
            ui.separator();
        }
        remember_first(&self.selection_overflow_button(
            ui,
            ctx,
            PRECISE_MOVE,
            actions.transforms.disabled_hint(PRECISE_MOVE),
        ));
        for (mut entry, kind, title) in [
            (NODES, SelectionAction::Nodes, "artwork.edit_nodes"),
            (UNION, SelectionAction::Boolean, "artwork.boolean_union"),
            (OFFSET, SelectionAction::Modifier, "context.offset"),
        ] {
            entry.title = title;
            remember_first(&self.selection_overflow_button(
                ui,
                ctx,
                entry,
                actions.selection.disabled_hint(kind),
            ));
        }
        let action = crate::native_menu::Action::Duplicate;
        let duplicate = actions
            .document
            .admission(document_actions::definition(action).unwrap());
        let duplicate = ui
            .add_enabled(
                duplicate.allowed(),
                egui::Button::new(text(ctx, "duplicate_action")),
            )
            .on_disabled_hover_text(text(
                ctx,
                duplicate
                    .disabled_hint()
                    .unwrap_or("toolbar.need_selection"),
            ));
        remember_first(&duplicate);
        if duplicate.clicked() {
            self.dispatch_menu(ctx, action);
            ui.close_menu();
        }
        let copies =
            menu_style::disclosure(ui, &text(ctx, "copies.title"), "toolbar-copies", |ui| {
                self.copies_menu(ui, ctx, true);
            });
        remember_first(&copies);
        self.positioning_overflow(ui, ctx);
        self.grouping_menu(ui);
        self.distribution_size_disclosures(ui);
        let mut last_alignment = None;
        let align =
            menu_style::disclosure(ui, &text(ctx, "arrange.align"), "toolbar-align", |ui| {
                last_alignment = self.alignment_choices_ui(ui);
            });
        let mut last = last_alignment.or_else(|| align.enabled().then_some(align.id));
        for entry in [MIRROR_HORIZONTAL, MIRROR_VERTICAL] {
            let response = self.selection_overflow_button(
                ui,
                ctx,
                entry,
                actions.transforms.disabled_hint(entry),
            );
            if response.enabled() {
                last = Some(response.id);
            }
        }
        (first, last)
    }

    fn toolbar_more(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        upper: bool,
        visible_groups: usize,
        actions: &ToolbarActions<'_>,
    ) {
        if upper {
            let menu_id = egui::Id::new(OVERFLOW_MENU);
            let bar = ui.id();
            let was_open = Self::toolbar_overflow_owns_keyboard(ctx);
            let group = bar.with("overflow-accessibility-group");
            let title = text(ctx, "more");
            let mut rendered_layer = None;
            let menu = ui.menu_button(title.as_str(), |ui| {
                ctx.accesskit_node_builder(group, |node| {
                    node.set_role(egui::accesskit::Role::Group);
                    node.set_label(title.as_str());
                });
                rendered_layer = Some(ui.layer_id());
                let margin = 2. * ui_metrics::get(ctx).row_height + menu_style::ROW_HEIGHT;
                let height = (ctx.screen_rect().height() - margin).max(menu_style::ROW_HEIGHT);
                let scroll = egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        // Register edges in the focus order, without creating accessibility nodes.
                        let before = ui.id().with("before-overflow-actions");
                        let after = ui.id().with("after-overflow-actions");
                        let layer = ui.layer_id();
                        if ui.is_enabled() && !self.chat_owns_project_input() {
                            ui.memory_mut(|memory| memory.interested_in_focus(before, layer));
                        }
                        let (first, last) = ctx.with_accessibility_parent(group, || {
                            self.toolbar_overflow(ui, ctx, visible_groups, actions)
                        });
                        let changed_focus = ui.memory_mut(|memory| {
                            if first.is_some() {
                                memory.interested_in_focus(after, layer);
                            }
                            let focused = memory.focused();
                            let target = match focused {
                                Some(id) if id == before => last,
                                Some(id) if id == after => first,
                                _ if !was_open || focused.is_none() => first,
                                _ => None,
                            };
                            if let Some(target) = target.filter(|target| Some(*target) != focused) {
                                memory.request_focus(target);
                                return true;
                            }
                            false
                        });
                        if changed_focus {
                            ctx.request_repaint();
                        }
                        let focused = ctx.memory(|memory| memory.focused());
                        if let Some(response) = focused.and_then(|id| ctx.read_response(id)) {
                            if response.layer_id == ui.layer_id() && response.gained_focus() {
                                response.scroll_to_me(None);
                            }
                        }
                    });
                let rect = scroll.inner_rect;
                ctx.accesskit_node_builder(group, |node| {
                    node.set_bounds(egui::accesskit::Rect {
                        x0: rect.min.x.into(),
                        y0: rect.min.y.into(),
                        x1: rect.max.x.into(),
                        y1: rect.max.y.into(),
                    });
                });
                if self.menu_modal_open() {
                    ui.close_menu();
                }
                // egui applies backward focus on the next frame.
                if ctx.input(|input| input.key_pressed(egui::Key::Tab)) {
                    ctx.request_repaint();
                }
            });
            // Rendering alone does not tell us whether a command closed the menu.
            let root = egui::menu::BarState::load(ctx, bar);
            let open_layer = rendered_layer.filter(|_| {
                root.as_ref()
                    .is_some_and(|root| root.id == menu.response.id)
            });
            ctx.accesskit_node_builder(menu.response.id, |node| {
                node.set_expanded(open_layer.is_some());
                if open_layer.is_some() {
                    node.set_controls(vec![group.value().into()]);
                }
            });
            if rendered_layer.is_some() && open_layer.is_none() {
                ctx.accesskit_node_builder(group, |node| node.set_hidden());
            }
            if let Some(layer) = open_layer {
                ctx.memory_mut(|memory| memory.set_modal_layer(layer));
                ctx.data_mut(|data| {
                    data.insert_temp(
                        menu_id,
                        OverflowMenu {
                            bar,
                            anchor: menu.response.id,
                            layer,
                        },
                    );
                });
            } else {
                ctx.data_mut(|data| data.remove::<OverflowMenu>(menu_id));
                if was_open
                    && !self.menu_modal_open()
                    && ctx.input(|input| {
                        [egui::Key::Escape, egui::Key::Enter, egui::Key::Space]
                            .into_iter()
                            .any(|key| input.key_pressed(key))
                    })
                {
                    menu.response.request_focus();
                }
            }
        }
    }

    fn selection_overflow_button(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        entry: SelectionButton,
        hint: Option<&str>,
    ) -> egui::Response {
        let mut response =
            ui.add_enabled(hint.is_none(), egui::Button::new(text(ctx, entry.title)));
        if let Some(hint) = hint {
            response = response.on_disabled_hover_text(text(ctx, hint));
        }
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new(("selection-overflow-button", entry.icon)),
                response.rect,
            );
        });
        if response.clicked() && self.dispatch_menu(ctx, entry.action) {
            ui.close_menu();
        }
        response
    }

    fn transform_toolbar_button(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        entry: SelectionButton,
        transforms: TransformActions,
        size: Vec2,
    ) {
        self.selection_icon_button(
            ui,
            ctx,
            entry,
            transforms.disabled_hint(entry),
            entry.action == PRECISE_MOVE.action && self.move_editor.is_some(),
            size,
        );
    }

    pub(super) fn toolbar_action_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        upper: bool,
        visible_groups: usize,
        actions: &ToolbarActions<'_>,
    ) {
        let size = Vec2::splat(ui_metrics::get(ctx).button);
        let input_owned = self.chat_owns_project_input() || self.node_editor.is_some();
        let can_switch_tool = self.tool_switch_available(ctx) && !text_owned_primary_press(ctx);
        if upper && (visible_groups == 3 || self.node_editor.is_some()) {
            Self::dismiss_hidden_toolbar_overflow(ctx);
        }
        if visible_groups == 0 {
            if self.node_editor.is_some() {
                if upper {
                    self.snap_toolbar(ui, ctx, size);
                } else {
                    self.alignment_toolbar(ui, ctx, size);
                    self.distribution_toolbar(ui, ctx, size);
                }
            } else {
                self.toolbar_more(ui, ctx, upper, visible_groups, actions);
            }
            return;
        }
        toolbar_group_row(ui, ("view-tools", upper), 3, |ui| {
            if upper {
                if icons::button(
                    ui,
                    "fit-page",
                    &text(ctx, "fit_page_shortcut"),
                    true,
                    false,
                    TOOL_BLUE,
                    size,
                )
                .clicked()
                {
                    if !input_owned {
                        self.return_to_page_editing();
                    }
                    self.fit = true;
                }
                if icons::button(
                    ui,
                    "pan",
                    &text(ctx, "pan_shortcut"),
                    input_owned || can_switch_tool,
                    self.tool == Tool::Pan,
                    TOOL_BLUE,
                    size,
                )
                .clicked()
                {
                    if input_owned {
                        self.tool = Tool::Pan;
                    } else if can_switch_tool && self.tool_switch_available(ctx) {
                        self.activate_tool(Tool::Pan);
                    }
                }
                if icons::button(
                    ui,
                    "zoom-in",
                    &text(ctx, "zoom_in"),
                    true,
                    false,
                    TOOL_BLUE,
                    size,
                )
                .clicked()
                {
                    self.zoom_view(1.2);
                }
            } else {
                self.selection_icon_button(
                    ui,
                    ctx,
                    MEASURE,
                    (!actions.editors_idle).then_some("toolbar.finish_operation"),
                    false,
                    size,
                );
                let workspace = icons::button(
                    ui,
                    "pages",
                    &text(ctx, "jobs_pages"),
                    !input_owned,
                    false,
                    TOOL_BLUE,
                    size,
                );
                self.workspace_access_popup(ui, ctx, &workspace, "toolbar-workspace", None);
                if icons::button(
                    ui,
                    "zoom-out",
                    &text(ctx, "zoom_out"),
                    true,
                    false,
                    TOOL_BLUE,
                    size,
                )
                .clicked()
                {
                    self.zoom_view(1. / 1.2);
                }
            }
        });
        if self.node_editor.is_some() && visible_groups < 3 {
            if upper {
                self.snap_toolbar(ui, ctx, size);
            } else {
                self.alignment_toolbar(ui, ctx, size);
                self.distribution_toolbar(ui, ctx, size);
            }
            return;
        }
        ui.separator();
        if visible_groups == 1 {
            self.toolbar_more(ui, ctx, upper, visible_groups, actions);
            return;
        }
        toolbar_group_row(ui, ("creation-tools", upper), 1, |ui| {
            if input_owned {
                ui.disable();
            }
            if upper {
                if self.effect_editor.is_some() {
                    // Stay lit for the open draft; pressing again would discard it.
                    icons::open_owner(ui, EFFECTS.icon, &text(ctx, EFFECTS.title), TOOL_BLUE, size);
                } else {
                    self.selection_icon_button(
                        ui,
                        ctx,
                        EFFECTS,
                        actions.selection.disabled_hint(SelectionAction::Effects),
                        false,
                        size,
                    );
                }
            } else if icons::button(
                ui,
                "nesting",
                &text(ctx, "nesting.title"),
                actions.editors_idle && actions.document.artwork,
                false,
                TOOL_BLUE,
                size,
            )
            .clicked()
            {
                self.dispatch_menu(ctx, crate::native_menu::Action::Nesting);
            }
        });
        ui.separator();
        if visible_groups == 2 {
            self.toolbar_more(ui, ctx, upper, visible_groups, actions);
            return;
        }
        toolbar_group_row(ui, ("editing-tools", upper), 9, |ui| {
            toolbar_group_row(ui, ("geometry-tools", upper), 1, |ui| {
                if input_owned {
                    ui.disable();
                }
                let (entry, kind) = if upper {
                    (UNION, SelectionAction::Boolean)
                } else {
                    (OFFSET, SelectionAction::Modifier)
                };
                self.selection_icon_button(
                    ui,
                    ctx,
                    entry,
                    actions.selection.disabled_hint(kind),
                    false,
                    size,
                );
            });
            toolbar_section_divider(ui);
            toolbar_group_row(ui, ("transform-tools", upper), 3, |ui| {
                if input_owned {
                    ui.disable();
                }
                if upper {
                    self.transform_toolbar_button(ui, ctx, PRECISE_MOVE, actions.transforms, size);
                    ui.allocate_space(size);
                    self.transform_toolbar_button(
                        ui,
                        ctx,
                        MIRROR_HORIZONTAL,
                        actions.transforms,
                        size,
                    );
                } else {
                    let action = crate::native_menu::Action::Duplicate;
                    let duplicate = actions
                        .document
                        .admission(document_actions::definition(action).unwrap());
                    if icons::button(
                        ui,
                        "duplicate",
                        &toolbar_action_tooltip(
                            ctx,
                            "duplicate_action",
                            duplicate.allowed(),
                            duplicate
                                .disabled_hint()
                                .unwrap_or("toolbar.need_selection"),
                        ),
                        duplicate.allowed(),
                        false,
                        TOOL_BLUE,
                        size,
                    )
                    .clicked()
                    {
                        self.dispatch_menu(ctx, action);
                    }
                    self.copies_toolbar(ui, ctx, size);
                    self.transform_toolbar_button(
                        ui,
                        ctx,
                        MIRROR_VERTICAL,
                        actions.transforms,
                        size,
                    );
                }
            });
            toolbar_section_divider(ui);
            toolbar_group_row(ui, ("organization-tools", upper), 2, |ui| {
                if self.chat_owns_project_input() || (upper && self.node_editor.is_some()) {
                    ui.disable();
                }
                if upper {
                    self.grouping_toolbar(ui, ctx, size);
                } else {
                    self.alignment_toolbar(ui, ctx, size);
                    self.distribution_toolbar(ui, ctx, size);
                }
            });
            toolbar_section_divider(ui);
            self.positioning_toolbar_row(ui, ctx, upper, size);
        });
    }

    fn everyday_toolbar_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        upper: bool,
        state: &DocumentActions,
        text_owned_pointer_press: bool,
    ) {
        use crate::native_menu::Action;
        let actions = if upper {
            [
                (Action::New, "action-new"),
                (Action::Open, "action-open"),
                (Action::Save, "action-save"),
                (Action::Undo, "action-undo"),
                (Action::Redo, "action-redo"),
            ]
        } else {
            [
                (Action::ImportSvg, "action-import"),
                (Action::CloseWindow, "action-close"),
                (Action::Cut, "action-cut"),
                (Action::Copy, "action-copy"),
                (Action::Paste, "action-paste"),
            ]
        };
        for (action, icon) in actions {
            let item = document_actions::definition(action).expect("File or Edit action");
            let admission = state.admission(item).document_toolbar();
            let shortcut = if item.key.is_empty() {
                String::new()
            } else {
                format!(
                    " · {}{}{}",
                    if cfg!(target_os = "macos") {
                        "⌘"
                    } else {
                        "Ctrl+"
                    },
                    if item.shift { "Shift+" } else { "" },
                    item.key.to_uppercase()
                )
            };
            let response = icons::button(
                ui,
                icon,
                &{
                    let label = format!("{}{}", text(ctx, item.title), shortcut);
                    if let Some(reason) = admission.disabled_hint() {
                        format!("{label}\n{}", text(ctx, reason))
                    } else {
                        label
                    }
                },
                admission.allowed(),
                false,
                if matches!(action, Action::New | Action::ImportSvg) {
                    CREATE_ORANGE
                } else {
                    TOOL_BLUE
                },
                Vec2::splat(ui_metrics::get(ctx).button),
            );
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("everyday-toolbar-action", action as isize)),
                    response.rect,
                )
            });
            let text_owned_click =
                text_owned_pointer_press && response.clicked_by(egui::PointerButton::Primary);
            if admission.allowed() && response.clicked() && !text_owned_click {
                self.dispatch_document_toolbar(ctx, action);
            }
        }
    }

    pub(in crate::app) fn top(&mut self, ctx: &egui::Context) {
        ui_metrics::install(ctx, self.preferences.display.toolbar_icon_size);
        let metrics = ui_metrics::get(ctx);
        let transform_prefix_width = TRANSFORM_PREFIX_WIDTH + metrics.button - 32.;
        egui::TopBottomPanel::top("sparkline-toolbar")
            .exact_height(
                if self.native_menu_active && self.native_menu_error.is_none() {
                    metrics.row_height * 2. + 16.
                } else {
                    metrics.row_height * 2. + 44.
                },
            )
            .frame(
                egui::Frame::new()
                    .fill(panel_fill(ctx))
                    .inner_margin(egui::Margin::symmetric(6, 3)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6., 2.);
                // Keep numeric DragValues and their disabled placeholders on
                // the same compact row even when the global dialog padding is
                // deliberately larger.
                ui.spacing_mut().button_padding.y = 4.;
                if !self.native_menu_active || self.native_menu_error.is_some() {
                    egui::menu::bar(ui, |ui| {
                        if !self.native_menu_active {
                            self.window_system_menus(ui, ctx);
                        }
                        if let Some(error) = &self.native_menu_error {
                            ui.label(
                                egui::RichText::new(text(ctx, "menu.native_unavailable"))
                                    .color(ui.visuals().warn_fg_color),
                            )
                            .on_hover_text(error);
                        }
                    });
                    ui.separator();
                }

                let utility_width = metrics.button * 2. + ui.spacing().item_spacing.x;
                let utility_gap = ui.spacing().item_spacing.x;
                let body_width = (ui.available_width() - utility_width - utility_gap).max(0.);
                let everyday_width = metrics.group_width(5, 6.);
                // Use the existing compact rhythm before hiding a complete group.
                let action_available =
                    (body_width - everyday_width - transform_prefix_width - 54.).max(0.);
                let compact_fits = toolbar_visible_groups(action_available, metrics, 6.) < 3
                    && toolbar_visible_groups(action_available, metrics, 2.) == 3;
                let action_gap = if body_width < 1080. || compact_fits {
                    2.
                } else {
                    6.
                };
                let document_actions = self.document_actions(ctx);
                // A click can start while the last frame still has an enabled hit target.
                // Preserve text ownership through release, even if the press drops focus.
                let press_id = egui::Id::new(TEXT_OWNED_PRESS);
                let (primary_pressed, primary_down_or_released) = ctx.input(|input| {
                    let primary = egui::PointerButton::Primary;
                    (
                        input.pointer.button_pressed(primary),
                        input.pointer.primary_down() || input.pointer.button_released(primary),
                    )
                });
                let text_owned_pointer_press = ctx.data_mut(|data| {
                    if primary_pressed {
                        data.insert_temp(press_id, document_actions.text_owns_input());
                    }
                    data.get_temp::<bool>(press_id).unwrap_or(false)
                });
                let toolbar_actions = self.toolbar_actions(
                    &document_actions,
                    document_actions.document
                        && !(primary_down_or_released && text_owned_pointer_press),
                );
                let visible_groups = toolbar_visible_groups(action_available, metrics, action_gap);
                let rows_height = metrics.row_height * 2. + ui.spacing().item_spacing.y;
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(body_width, rows_height),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_min_width(body_width);
                            for axis in 0..2 {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(body_width, metrics.row_height),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        toolbar_group_row(
                                            ui,
                                            ("everyday-tools", axis == 0),
                                            5,
                                            |ui| {
                                                if self.chat_owns_project_input() {
                                                    ui.disable();
                                                }
                                                self.everyday_toolbar_row(
                                                    ui,
                                                    ctx,
                                                    axis == 0,
                                                    &document_actions,
                                                    text_owned_pointer_press,
                                                );
                                            },
                                        );
                                        ui.separator();
                                        let (transform_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(transform_prefix_width, metrics.row_height),
                                            Sense::hover(),
                                        );
                                        let mut transform_ui = ui.new_child(
                                            egui::UiBuilder::new()
                                                .id_salt(("numeric-transform-row", axis))
                                                .max_rect(transform_rect)
                                                .layout(egui::Layout::left_to_right(
                                                    egui::Align::Center,
                                                )),
                                        );
                                        {
                                            let ui = &mut transform_ui;
                                            if self.chat_owns_project_input() {
                                                ui.disable();
                                            }
                                            ui.set_min_height(metrics.row_height);
                                            self.numeric_transform_row(ui, ctx, axis);
                                            if axis == 0 {
                                                let mut locked = ctx
                                                    .data_mut(|data| {
                                                        data.get_temp::<bool>(egui::Id::new(
                                                            ASPECT_LOCK_ID,
                                                        ))
                                                    })
                                                    .unwrap_or(true);
                                                let (lock_slot, _) = ui.allocate_exact_size(
                                                    Vec2::new(34., 26.),
                                                    Sense::hover(),
                                                );
                                                let mut lock_ui = ui.new_child(
                                                    egui::UiBuilder::new()
                                                        .id_salt("toolbar-aspect-lock")
                                                        .max_rect(Rect::from_min_size(
                                                            lock_slot.min,
                                                            Vec2::new(34., 54.),
                                                        )),
                                                );
                                                if icons::button(
                                                    &mut lock_ui,
                                                    "lock",
                                                    &text(ctx, "lock_proportions"),
                                                    true,
                                                    locked,
                                                    TOOL_BLUE,
                                                    Vec2::new(34., 54.),
                                                )
                                                .clicked()
                                                {
                                                    self.finish_edit();
                                                    locked = !locked;
                                                    ctx.data_mut(|data| {
                                                        data.insert_temp(
                                                            egui::Id::new(ASPECT_LOCK_ID),
                                                            locked,
                                                        )
                                                    });
                                                }
                                                let mut reference = self.selection_reference;
                                                let enabled = self.numeric_selection().is_some()
                                                    && self.selection_controls_available();
                                                if anchor_selector(ui, &mut reference, enabled)
                                                    .changed()
                                                {
                                                    self.choose_transform_reference(reference);
                                                }
                                                self.rotation_buttons(ui, ctx);
                                            } else {
                                                ui.add_space(34. + 54. + 12.);
                                            }
                                        }
                                        ui.separator();
                                        let _actions = ui.scope(|ui| {
                                            // Keep direct actions available in secondary compact checks;
                                            // the normal desktop gets the full six-pixel rhythm.
                                            ui.spacing_mut().item_spacing.x = action_gap;
                                            self.toolbar_action_row(
                                                ui,
                                                ctx,
                                                axis == 0,
                                                visible_groups,
                                                &toolbar_actions,
                                            )
                                        });
                                        #[cfg(test)]
                                        ctx.data_mut(|data| {
                                            data.insert_temp(
                                                egui::Id::new(("toolbar-action-test-rect", axis)),
                                                _actions.response.rect,
                                            )
                                        });
                                    },
                                );
                            }
                        },
                    );
                    let _utility = ui.horizontal_top(|ui| {
                        if self.chat_owns_project_input() {
                            ui.disable();
                        }
                        ui.set_min_width(utility_width);
                        ui.vertical(|ui| {
                            let chat_button = icons::button(
                                ui,
                                "chat-sparkles",
                                &text(ctx, "chat.title"),
                                true,
                                self.chat.visible,
                                TOOL_BLUE,
                                Vec2::new(metrics.button, rows_height),
                            );
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new(("toolbar-utility-button", "chat")),
                                    chat_button.rect,
                                )
                            });
                            if chat_button.clicked() {
                                self.chat.visible = !self.chat.visible;
                            }
                        });
                        ui.vertical(|ui| {
                            let settings_button = icons::button(
                                ui,
                                "settings",
                                &text(ctx, "settings"),
                                true,
                                false,
                                TOOL_BLUE,
                                Vec2::splat(metrics.button),
                            );
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new(("toolbar-utility-button", "settings")),
                                    settings_button.rect,
                                )
                            });
                            if settings_button.clicked() {
                                self.open_settings_editor();
                            }
                            let devices_button = icons::button(
                                ui,
                                "devices",
                                &text(ctx, "devices"),
                                true,
                                false,
                                TOOL_BLUE,
                                Vec2::splat(metrics.button),
                            );
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new(("toolbar-utility-button", "devices")),
                                    devices_button.rect,
                                )
                            });
                            if devices_button.clicked() {
                                self.open_devices_localized(ui.ctx());
                            }
                        });
                    });
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("toolbar-utility-test-rect"),
                            _utility.response.rect,
                        )
                    });
                });
                if self.continuous_edit_active()
                    && !ctx.input(|input| input.pointer.any_down())
                    && !ctx.wants_keyboard_input()
                {
                    self.finish_edit();
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_keeps_and_hands_off_keyboard_focus() {
        use egui::accesskit::{Action, ActionRequest, TreeUpdate};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let object = app
            .doc
            .add("Fixture", Geometry::Rectangle, [4., 4.], [20., 20.]);
        app.select_hit(Some(object), false);
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.shortcuts(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let _ = ui.button("Background before");
                        let document = app.document_actions(ctx);
                        let toolbar = app.toolbar_actions(&document, document.document);
                        app.toolbar_more(ui, ctx, true, 0, &toolbar);
                        let _ = ui.button("Background after");
                    });
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let focused = |tree: &TreeUpdate| {
            tree.nodes
                .iter()
                .find(|(id, _)| *id == tree.focus)
                .and_then(|(_, node)| node.label())
                .unwrap_or_default()
                .to_owned()
        };
        let more = text(&ctx, "more");
        let workspace = text(&ctx, "jobs_pages");
        let initial = frame(&mut app, vec![]);
        let click = |tree: &TreeUpdate, label: &str| {
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap()
                .0;
            egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })
        };
        assert!(initial.nodes.iter().any(|(_, node)| {
            node.label() == Some(more.as_str()) && node.is_expanded() == Some(false)
        }));
        frame(&mut app, vec![click(&initial, &more)]);
        let open = frame(&mut app, vec![]);
        let (group_id, group) = open
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::Group && node.label() == Some(more.as_str())
            })
            .unwrap();
        assert!(open.nodes.iter().any(|(_, node)| {
            node.label() == Some(more.as_str())
                && node.is_expanded() == Some(true)
                && node.controls() == [*group_id]
        }));
        assert!(open.nodes.iter().any(|(id, node)| {
            node.label() == Some(workspace.as_str()) && group.children().contains(id)
        }));
        assert!(Studio::toolbar_overflow_owns_keyboard(&ctx));
        let before = app.doc.clone();
        let undo_count = app.history.undo.len();
        let system_intent = |action| crate::native_menu::Intent {
            action,
            target: None,
            revision: None,
        };
        use crate::native_menu::Action as MenuAction;
        for action in [MenuAction::Duplicate, MenuAction::Cut, MenuAction::Undo] {
            assert!(!app.dispatch_system_menu_intent(&ctx, system_intent(action)));
        }
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo_count);
        assert_eq!(
            focused(&frame(&mut app, vec![])),
            text(&ctx, "fit_active_page")
        );
        let backward = egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::SHIFT,
        };
        frame(&mut app, vec![backward.clone()]);
        assert_eq!(
            focused(&frame(&mut app, vec![])),
            text(&ctx, MIRROR_VERTICAL.title)
        );
        frame(&mut app, vec![key(egui::Key::Tab)]);
        assert_eq!(
            focused(&frame(&mut app, vec![])),
            text(&ctx, "fit_active_page")
        );
        for _ in 0..12 {
            let label = focused(&frame(&mut app, vec![key(egui::Key::Tab)]));
            assert!(!label.starts_with("Background"));
            if label == workspace {
                break;
            }
        }
        assert_eq!(focused(&frame(&mut app, vec![])), workspace);
        let expanded = frame(&mut app, vec![key(egui::Key::Enter)]);
        assert!(expanded.nodes.iter().any(|(_, node)| {
            node.label() == Some(workspace.as_str()) && node.is_expanded() == Some(true)
        }));
        frame(&mut app, vec![key(egui::Key::Escape)]);
        let closed = frame(&mut app, vec![]);
        assert_eq!(focused(&closed), more);
        assert!(closed.nodes.iter().all(|(id, _)| id != group_id));
        assert!(closed.nodes.iter().any(|(_, node)| {
            node.label() == Some(more.as_str())
                && node.is_expanded() == Some(false)
                && node.controls().is_empty()
        }));
        assert_eq!(app.selected_ids(), [object]);
        assert!(!Studio::toolbar_overflow_owns_keyboard(&ctx));

        assert!(app.dispatch_system_menu_intent(&ctx, system_intent(MenuAction::Duplicate)));
        assert_eq!(app.doc.objects.len(), before.objects.len() + 1);
        assert!(app.dispatch_system_menu_intent(&ctx, system_intent(MenuAction::Undo)));
        assert_eq!(app.doc, before);

        app.select_single(None);
        let initial = frame(&mut app, vec![]);
        frame(&mut app, vec![click(&initial, &more)]);
        frame(&mut app, vec![]);
        frame(&mut app, vec![backward]);
        assert_eq!(
            focused(&frame(&mut app, vec![])),
            text(&ctx, "arrange.align")
        );
        frame(&mut app, vec![key(egui::Key::Tab)]);
        assert_eq!(
            focused(&frame(&mut app, vec![])),
            text(&ctx, "fit_active_page")
        );
        frame(&mut app, vec![key(egui::Key::Escape)]);
        app.select_single(Some(object));

        let initial = frame(&mut app, vec![]);
        let mut opened = frame(&mut app, vec![click(&initial, &more)]);
        for (section, leaf) in [
            ("copies.title", "copy_editor.linear_menu"),
            ("arrange.distribute", "arrange.distribute_x"),
            ("arrange.equal_size", "arrange.match_width"),
        ] {
            let section = text(&ctx, section);
            opened = frame(&mut app, vec![click(&opened, &section)]);
            assert!(opened.nodes.iter().any(|(_, node)| {
                node.label() == Some(section.as_str()) && node.is_expanded() == Some(true)
            }));
            let leaf = text(&ctx, leaf);
            assert!(opened
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(leaf.as_str())));
            opened = frame(&mut app, vec![click(&opened, &section)]);
        }
        Studio::dismiss_hidden_toolbar_overflow(&ctx);
        let initial = frame(&mut app, vec![]);
        assert!(!Studio::toolbar_overflow_owns_keyboard(&ctx));
        assert!(!initial
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(workspace.as_str())));
        let opened = frame(&mut app, vec![click(&initial, &more)]);
        let view = text(&ctx, "view");
        let expanded = frame(&mut app, vec![click(&opened, &view)]);
        assert!(expanded.nodes.iter().any(|(_, node)| {
            node.label() == Some(view.as_str()) && node.is_expanded() == Some(true)
        }));
        let outside = |pressed| egui::Event::PointerButton {
            pos: Pos2::new(950., 650.),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let closed = frame(&mut app, vec![outside(true)]);
        assert_ne!(focused(&closed), more);
        assert!(!Studio::toolbar_overflow_owns_keyboard(&ctx));
        let initial = frame(&mut app, vec![outside(false)]);

        let opened = frame(&mut app, vec![click(&initial, &more)]);
        let expanded = frame(&mut app, vec![click(&opened, &workspace)]);
        let arrange = text(&ctx, "workspace.arrange");
        let closed = frame(&mut app, vec![click(&expanded, &arrange)]);
        assert!(app.workspace_dialog.is_some());
        assert_ne!(focused(&closed), more);
        assert!(!Studio::toolbar_overflow_owns_keyboard(&ctx));
    }

    #[test]
    fn compact_toolbar_has_one_accessible_more_button() {
        for visible_groups in 0..=3 {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let document = app.document_actions(ctx);
                    let toolbar = app.toolbar_actions(&document, document.document);
                    for upper in [true, false] {
                        ui.horizontal(|ui| {
                            app.toolbar_action_row(ui, ctx, upper, visible_groups, &toolbar);
                        });
                    }
                });
            });
            let label = text(&ctx, "more");
            let count = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .filter(|(_, node)| node.label() == Some(label.as_str()))
                .count();
            assert_eq!(count, usize::from(visible_groups < 3));
        }
    }
}
