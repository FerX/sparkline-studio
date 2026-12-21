//! Explicit selected-node controls; preparation stays in the common source worker.
use super::*;
use crate::commands::node_editing::bulk::Operation;
use crate::commands::node_editing::refining::{
    Operation as Refine, DEFAULT_TOLERANCE_MM, SCALE_RANGE, SOFT_OFFSET_LIMIT_MM,
    SOFT_RADIUS_RANGE_MM, TOLERANCE_RANGE_MM,
};

#[derive(Clone, Copy)]
pub(super) enum Request {
    Kind(NodeKind),
    Edit(Operation),
    Refine(Refine),
}

/// Where the refinement tolerance is kept between the menu and the preview.
pub(super) fn tolerance_id() -> egui::Id {
    egui::Id::new("node-refine-tolerance")
}

/// Whether a refinement may start with the current selection.
pub(super) fn refine_admitted(editor: &NodeEditor, operation: Refine) -> bool {
    let minimum = match operation {
        Refine::FindDefects => 0,
        Refine::MirrorHorizontal
        | Refine::MirrorVertical
        | Refine::Scale { .. }
        | Refine::Crossings { .. }
        | Refine::DuplicateSpans
        | Refine::ExtractSpans => 2,
        _ => 1,
    };
    editor.selection_count() >= minimum
        && !editor.working()
        && editor.drag.is_none()
        && editor.marquee.is_none()
}

pub(super) fn refine_menu(editor: &NodeEditor, ui: &mut egui::Ui) -> Option<Request> {
    let ctx = ui.ctx().clone();
    let tr = |key| super::super::localization::text(&ctx, key);
    ui.strong(tr("node.refine.title"));
    let tolerance_id = tolerance_id();
    let scale_id = egui::Id::new("node-refine-scale");
    let mut tolerance = ctx.data(|d| {
        d.get_temp::<f64>(tolerance_id)
            .unwrap_or(DEFAULT_TOLERANCE_MM)
    });
    let mut percent = ctx.data(|d| d.get_temp::<f64>(scale_id).unwrap_or(50.));
    let soft_id = egui::Id::new("node-refine-soft");
    // Offset X, offset Y and influence radius of the soft move, millimetres.
    let mut soft = ctx.data(|d| d.get_temp::<[f64; 3]>(soft_id).unwrap_or([0., -5., 20.]));
    // Two rows keep the whole menu visible without scrolling on a laptop.
    // Reserve the padded field height before horizontal lays out its first label.
    let old_height = ui.spacing().interact_size.y;
    let row_height = ui
        .text_style_height(&egui::TextStyle::Monospace)
        .max(ui.text_style_height(&egui::TextStyle::Button))
        + 2. * ui.spacing().button_padding.y;
    ui.spacing_mut().interact_size.y = old_height.max(row_height);
    ui.horizontal(|ui| {
        ui.label(tr("node.refine.tolerance"));
        ui.add(
            egui::DragValue::new(&mut tolerance)
                .range(TOLERANCE_RANGE_MM)
                .speed(0.005)
                .max_decimals(3)
                .suffix(" mm"),
        )
        .on_hover_text(tr("node.refine.tolerance_hint"));
        ui.label(tr("node.refine.scale_value"));
        ui.add(
            egui::DragValue::new(&mut percent)
                .range(*SCALE_RANGE.start() * 100.0..=*SCALE_RANGE.end() * 100.)
                .speed(1.)
                .max_decimals(2)
                .suffix(" %"),
        )
        .on_hover_text(tr("node.refine.scale_hint"));
    });
    ui.horizontal(|ui| {
        ui.label(tr("node.refine.soft_values"));
        for (index, prefix) in ["X ", "Y "].into_iter().enumerate() {
            ui.add(
                egui::DragValue::new(&mut soft[index])
                    .range(-SOFT_OFFSET_LIMIT_MM..=SOFT_OFFSET_LIMIT_MM)
                    .speed(0.1)
                    .max_decimals(3)
                    .prefix(prefix),
            )
            .on_hover_text(tr("node.refine.soft_offset_hint"));
        }
        ui.add(
            egui::DragValue::new(&mut soft[2])
                .range(SOFT_RADIUS_RANGE_MM)
                .speed(0.1)
                .max_decimals(3)
                .prefix("R "),
        )
        .on_hover_text(tr("node.refine.soft_radius_hint"));
    });
    ui.spacing_mut().interact_size.y = old_height;
    ctx.data_mut(|d| {
        d.insert_temp(tolerance_id, tolerance);
        d.insert_temp(scale_id, percent);
        d.insert_temp(soft_id, soft);
    });
    let mut request = None;
    egui::Grid::new("node-refine-actions")
        .num_columns(2)
        .show(ui, |ui| {
            for (index, (key, hint, operation)) in [
                (
                    "node.refine.auto_smooth",
                    "node.refine.auto_smooth_hint",
                    Refine::AutoSmooth,
                ),
                (
                    "node.refine.remove",
                    "node.refine.remove_hint",
                    Refine::RemoveKeepingShape { tolerance },
                ),
                (
                    "node.refine.simplify",
                    "node.refine.simplify_hint",
                    Refine::Simplify { tolerance },
                ),
                (
                    "node.refine.defects_find",
                    "node.refine.defects_hint",
                    Refine::FindDefects,
                ),
                (
                    "node.refine.mirror_horizontal",
                    "node.refine.transform_hint",
                    Refine::MirrorHorizontal,
                ),
                (
                    "node.refine.mirror_vertical",
                    "node.refine.transform_hint",
                    Refine::MirrorVertical,
                ),
                (
                    "node.refine.scale",
                    "node.refine.transform_hint",
                    Refine::Scale {
                        factor: percent / 100.,
                    },
                ),
                (
                    "node.refine.crossing_nodes",
                    "node.refine.crossing_nodes_hint",
                    Refine::Crossings { divide: false },
                ),
                (
                    "node.refine.crossing_divide",
                    "node.refine.crossing_divide_hint",
                    Refine::Crossings { divide: true },
                ),
                (
                    "node.refine.span_duplicate",
                    "node.refine.span_duplicate_hint",
                    Refine::DuplicateSpans,
                ),
                (
                    "node.refine.span_extract",
                    "node.refine.span_extract_hint",
                    Refine::ExtractSpans,
                ),
                (
                    "node.refine.soft_move",
                    "node.refine.soft_move_hint",
                    Refine::SoftMove {
                        offset: [soft[0], soft[1]],
                        radius: soft[2],
                    },
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let response = ui
                    .add_enabled(
                        refine_admitted(editor, operation),
                        egui::Button::new(tr(key))
                            .min_size(Vec2::new(120., ui.spacing().interact_size.y)),
                    )
                    .on_hover_text(tr(hint))
                    .on_disabled_hover_text(tr(hint));
                if response.clicked() {
                    request = Some(Request::Refine(operation));
                    ui.memory_mut(|m| m.close_popup());
                }
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    request
}

pub(super) fn admitted(editor: &NodeEditor) -> bool {
    editor.selection_count() > 0
        && !editor.working()
        && editor.drag.is_none()
        && editor.marquee.is_none()
}

pub(super) fn menu(editor: &NodeEditor, ui: &mut egui::Ui) -> Option<Request> {
    let ctx = ui.ctx().clone();
    let tr = |key| super::super::localization::text(&ctx, key);
    ui.separator();
    ui.strong(tr("node.bulk.title").replace("{count}", &editor.selection_count().to_string()));
    let mut request = None;
    egui::Grid::new("node-selected-actions")
        .num_columns(2)
        .show(ui, |ui| {
            for (index, (key, action)) in [
                ("node.corner", Request::Kind(NodeKind::Corner)),
                ("node.smooth", Request::Kind(NodeKind::Smooth)),
                ("node.symmetric", Request::Kind(NodeKind::Symmetric)),
                (
                    "node.bulk.midpoints",
                    Request::Edit(Operation::InsertMidpoints),
                ),
                ("node.delete", Request::Edit(Operation::Delete)),
                ("node.split", Request::Edit(Operation::Split)),
            ]
            .into_iter()
            .enumerate()
            {
                let enabled = admitted(editor)
                    && (!matches!(action, Request::Edit(Operation::Split))
                        || editor.selection_count() == 1);
                let response = ui.add_enabled(
                    enabled,
                    egui::Button::new(tr(key))
                        .min_size(Vec2::new(110., ui.spacing().interact_size.y)),
                );
                let response = match action {
                    Request::Edit(Operation::InsertMidpoints) => {
                        response.on_hover_text(tr("node.insert_help"))
                    }
                    Request::Edit(Operation::Delete) => {
                        response.on_hover_text(tr("node.bulk.delete_hint"))
                    }
                    Request::Edit(Operation::Split) => response
                        .on_hover_text(tr("node.bulk.split_hint"))
                        .on_disabled_hover_text(tr("node.bulk.split_hint")),
                    _ => response,
                };
                if response.clicked() {
                    request = Some(action);
                    ui.memory_mut(|m| m.close_popup());
                }
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    request
}

pub(super) fn start(app: &mut Studio, request: Request) {
    let result = match request {
        Request::Kind(kind) => {
            arrangement::job::start_handles(app, crate::nodes::handles::Operation::Coupling(kind))
        }
        Request::Edit(operation) => arrangement::job::start_bulk(app, operation),
        // The two reductions show their result before the one publication.
        Request::Refine(
            operation @ (Refine::Simplify { tolerance } | Refine::RemoveKeepingShape { tolerance }),
        ) => {
            let kind = if matches!(operation, Refine::Simplify { .. }) {
                reducing::Kind::Simplify
            } else {
                reducing::Kind::Remove
            };
            if app
                .node_editor
                .as_mut()
                .is_some_and(|editor| reducing::begin(editor, kind, tolerance))
            {
                Ok(())
            } else {
                Err("node.arrange.finish_gesture")
            }
        }
        Request::Refine(operation) => arrangement::job::start_refine(app, operation),
    };
    if let Err(key) = result {
        app.notice = app.notice_text(key);
    }
}

/// Smallest side of the area framed around found defects, in millimetres.
const FOCUS_MINIMUM_MM: f64 = 10.;

impl Studio {
    /// Brings the view onto an area of the active Page, with a margin and a
    /// minimum size so that one point does not zoom without limit.
    pub(in crate::app) fn frame_page_area(&mut self, area: kurbo::Rect) {
        let side = |length: f64| (length * 1.3).max(FOCUS_MINIMUM_MM);
        let (centre, width, height) = (area.center(), side(area.width()), side(area.height()));
        self.fit_area = Some(kurbo::Rect::from_center_size(centre, (width, height)));
        self.fit = true;
    }

    /// Diagnostic entry: node mode on one object with every node selected and
    /// the selection menu open; `section` starts one refinement through the
    /// menu's own request path; `nodes` keeps only those indices of the first
    /// contour selected.
    pub(in crate::app) fn reveal_node_refine(
        &mut self,
        ctx: &egui::Context,
        id: u64,
        section: Option<&str>,
        nodes: Option<&[usize]>,
    ) -> bool {
        if !self.doc.objects.iter().any(|o| o.id == id) {
            return false;
        }
        if section == Some("apply") {
            // Apply on the open reduction preview, through the panel's own flag.
            return self.node_editor.as_mut().is_some_and(reducing::press_apply);
        }
        self.select_single(Some(id));
        self.open_node_editor();
        let Some(editor) = self.node_editor.as_mut() else {
            return false;
        };
        editor.each_object(|e| {
            e.selected = e
                .model
                .subpaths()
                .iter()
                .enumerate()
                .flat_map(|(subpath, path)| {
                    (0..path.nodes.len()).map(move |index| NodeId { subpath, index })
                })
                .filter(|id| nodes.is_none_or(|only| id.subpath == 0 && only.contains(&id.index)))
                .collect()
        });
        let operation = match section {
            None => {
                ctx.memory_mut(|m| m.open_popup(selection_popup::id()));
                return true;
            }
            Some("auto_smooth") => Refine::AutoSmooth,
            Some("simplify") => Refine::Simplify {
                tolerance: DEFAULT_TOLERANCE_MM,
            },
            Some("remove") => Refine::RemoveKeepingShape {
                tolerance: DEFAULT_TOLERANCE_MM,
            },
            Some("mirror_horizontal") => Refine::MirrorHorizontal,
            Some("find_defects") => Refine::FindDefects,
            Some("crossing_nodes") => Refine::Crossings { divide: false },
            Some("crossing_divide") => Refine::Crossings { divide: true },
            Some("span_duplicate") => Refine::DuplicateSpans,
            Some("span_extract") => Refine::ExtractSpans,
            Some("soft_move") => Refine::SoftMove {
                offset: [0., -5.],
                radius: 20.,
            },
            Some(_) => return false,
        };
        start(self, Request::Refine(operation));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::node_editor::arrangement::tests::{fixture, selected, wait};
    #[test]
    fn selected_action_popup_closes_with_intent_only_and_disabled_actions_cannot_mutate() {
        for enabled in [false, true] {
            let mut app = fixture();
            if enabled {
                selected(&mut app, &[(0, 0), (0, 2), (1, 0), (1, 2)]);
            }
            let before = app.doc.clone();
            let ctx = egui::Context::default();
            let popup = egui::Id::new("bulk-popup-test");
            let mut requested = None;
            let mut draw = |events| {
                ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let anchor = ui.button("Selection");
                            egui::popup::popup_below_widget(
                                ui,
                                popup,
                                &anchor,
                                egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                                |ui| {
                                    requested = menu(app.node_editor.as_ref().unwrap(), ui);
                                },
                            );
                        });
                    },
                )
            };
            ctx.memory_mut(|m| m.open_popup(popup));
            draw(Vec::new());
            let output = draw(Vec::new());
            let label = super::super::super::localization::text(&ctx, "node.bulk.midpoints");
            let pos = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.pos + t.galley.size() / 2.)
                    }
                    _ => None,
                })
                .expect("bulk action remains visible");
            draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            draw(vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert_eq!(ctx.memory(|m| m.is_popup_open(popup)), !enabled);
            if enabled {
                assert!(matches!(
                    requested,
                    Some(Request::Edit(Operation::InsertMidpoints))
                ));
                start(&mut app, requested.unwrap());
                wait(&mut app);
                assert_eq!(app.history.undo.len(), 1);
                assert!(app
                    .node_editor
                    .as_ref()
                    .unwrap()
                    .objects()
                    .all(|(_, m, _)| m.subpaths()[0].nodes.len() == 6));
            } else {
                assert!(requested.is_none());
            }
        }
    }
}
