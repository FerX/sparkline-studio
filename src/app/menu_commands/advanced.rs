//! Complete menu map of existing tools. This module never implements geometry.
use super::editor_actions::code_generator_kind;
use super::*;
use crate::app::selection_transform::{MIRROR_HORIZONTAL, MIRROR_VERTICAL, PRECISE_MOVE};
use crate::commands::{Alignment, ArtworkCommand as Command, Axis};

fn leaf(ctx: &egui::Context, action: Action, key: &str, enabled: bool) -> Item {
    let (icon, creation) = action_icon(action);
    Item {
        action: Some(action),
        target: None,
        revision: None,
        title: localization::text(ctx, key),
        enabled,
        checked: None,
        key: "",
        shift: false,
        separator_before: false,
        submenu: None,
        icon_png: Some(icons::menu_png(ctx, icon, creation)),
    }
}
fn group(ctx: &egui::Context, key: &'static str, icon: &'static str, items: Vec<Item>) -> Item {
    let title = localization::text(ctx, key);
    Item {
        action: None,
        target: None,
        revision: None,
        title: title.clone(),
        enabled: items.iter().any(|i| i.enabled),
        checked: None,
        key: "",
        shift: false,
        separator_before: false,
        icon_png: Some(icons::menu_png(ctx, icon, false)),
        submenu: Some(Section { key, title, items }),
    }
}

impl Studio {
    pub(super) fn advanced_menu_items(&self, ctx: &egui::Context, state: &MenuKey) -> Vec<Item> {
        use crate::app::artwork_context::Action as Context;
        let document = state.editing.document;
        let editor_input = state.editing.editor_input;
        let editors_idle = editor_input.admits(EditorAction::Open);
        let selection_action = |action| state.selection_actions.disabled_hint(action).is_none();
        let processing_layer = selection_action(SelectionAction::ProcessingLayer);
        let boolean = selection_action(SelectionAction::Boolean);
        let modifier = selection_action(SelectionAction::Modifier);
        let nudge = selection_action(SelectionAction::Nudge);
        let ids = &state.ids;
        let objects: Vec<_> = self
            .editable_objects()
            .filter(|o| ids.contains(&o.id) && self.doc.artwork_visible(o))
            .collect();
        let count = objects.len();
        let selected =
            document && !ids.is_empty() && count == ids.len() && self.context_available();
        let rotation = selected
            && state.selection_controls
            && self
                .numeric_selection()
                .is_some_and(|selection| selection.common_orientation(&self.doc).is_some());
        let vector = editors_idle
            && selected
            && objects.iter().all(|o| {
                !matches!(o.geometry, Geometry::Image { .. })
                    && crate::reference_points::reference_point(o).is_none()
            });
        let one = vector && count == 1;
        let smooth_curve = self.smooth_curve_review.is_none()
            && self.smooth_curve_job.is_none()
            && vector
            && !objects.is_empty()
            && objects.iter().all(|object| {
                crate::commands::smooth_curve_conversion_reason(object).is_none()
                    && !self
                        .doc
                        .linked_artwork
                        .iter()
                        .any(|link| link.output_id == object.id)
            });
        let context = self.context_actions();
        let can = |action| selected && context.iter().any(|(a, enabled)| *a == action && *enabled);
        let can_edit = |action| editors_idle && can(action);
        // These role commands hand a finished drawing tool over to Select.
        let role_selected = editors_idle && !ids.is_empty() && count == ids.len();
        let can_role =
            |action| role_selected && context.iter().any(|(a, enabled)| *a == action && *enabled);
        let editors = self.editor_actions(editor_input);
        let linked = ids
            .iter()
            .filter_map(|id| {
                self.doc
                    .linked_artwork
                    .iter()
                    .find(|link| link.output_id == *id)
            })
            .collect::<Vec<_>>();
        let path_link = selected
            && linked
                .iter()
                .any(|link| matches!(link.kind, crate::linked_artwork::LinkKind::PathArray(_)));
        let align = (document || (state.view && state.node_arrange.0))
            && self.arrangement_reason(2).is_none();
        let distribute = (document || (state.view && state.node_arrange.1))
            && self.arrangement_reason(3).is_none();
        let entry = |action, key, enabled| {
            leaf(
                ctx,
                action,
                super::super::arrangement_controls::alignment_label(
                    self.node_editor.is_some(),
                    key,
                ),
                enabled,
            )
        };
        let editor = |action, key| {
            let kind = EditorAction::for_action(action).expect("editor action");
            entry(action, key, editors.disabled_hint(kind).is_none())
        };
        let generator = |action, key| {
            let kind = EditorAction::for_action(action).expect("generator action");
            entry(action, key, self.editor_input_admits(editor_input, kind))
        };
        let mut select = entry(Action::SelectTool, "select_shortcut", state.tool_switch);
        select.checked = Some(self.tool == Tool::Select && self.scissors_editor.is_none());
        let mut pan = entry(Action::PanTool, "pan_shortcut", state.tool_switch);
        pan.checked = Some(self.tool == Tool::Pan);
        let mut rotate = entry(Action::RotationHandles, "rotation.interactive", rotation);
        rotate.checked = Some(self.rotation_handles.enabled);
        vec![
            select,
            pan,
            entry(
                Action::ContinuousScissors,
                "trim_shapes",
                self.selection_commands_idle(document) && self.continuous_scissors_available(),
            ),
            rotate,
            entry(
                Action::ResetRotationCentre,
                "rotation.reset_centre",
                rotation,
            ),
            group(
                ctx,
                "menu.processing_layer",
                "layer-output",
                vec![
                    entry(
                        Action::SelectLayerArtwork,
                        "select_active_layer_artwork",
                        document,
                    ),
                    entry(
                        Action::AssignActiveLayer,
                        "assign_selected",
                        processing_layer,
                    ),
                    entry(
                        Action::UnassignProcessing,
                        "remove_processing",
                        processing_layer,
                    ),
                    entry(
                        Action::CopyLayerSettings,
                        "menu.copy_layer_settings",
                        document && state.copy_settings,
                    ),
                    entry(
                        Action::PasteLayerSettings,
                        "menu.paste_layer_settings",
                        document && state.clipboard,
                    ),
                ],
            ),
            group(
                ctx,
                "artwork.draw",
                "rectangle",
                vec![
                    entry(Action::DrawRectangle, "rectangle", state.tool_switch),
                    entry(Action::DrawCircle, "circle", state.tool_switch),
                    entry(Action::DrawEllipse, "ellipse", state.tool_switch),
                    entry(
                        Action::DrawTriangle,
                        "artwork.draw_triangle",
                        state.tool_switch,
                    ),
                    entry(
                        Action::DrawPentagon,
                        "artwork.draw_pentagon",
                        state.tool_switch,
                    ),
                    entry(
                        Action::DrawHexagon,
                        "artwork.draw_hexagon",
                        state.tool_switch,
                    ),
                    entry(Action::DrawStar, "rail.star", state.tool_switch),
                    entry(Action::DrawDualStar, "rail.dual_star", state.tool_switch),
                    entry(Action::DrawLine, "artwork.draw_line", state.tool_switch),
                    entry(
                        Action::DrawPolyline,
                        "artwork.draw_polyline",
                        state.tool_switch,
                    ),
                    entry(
                        Action::DrawArcThree,
                        "artwork.draw_arc_three",
                        state.tool_switch,
                    ),
                    entry(
                        Action::DrawArcCenter,
                        "artwork.draw_arc_center",
                        state.tool_switch,
                    ),
                    entry(Action::DrawBezier, "artwork.draw_bezier", state.tool_switch),
                    entry(
                        Action::DrawBSpline,
                        "artwork.draw_bspline",
                        state.tool_switch,
                    ),
                    entry(
                        Action::DrawPeriodicBSpline,
                        "artwork.draw_periodic_bspline",
                        state.tool_switch,
                    ),
                ],
            ),
            group(
                ctx,
                "menu.text",
                "text",
                vec![
                    editor(Action::CreateText, "artwork.create_text"),
                    editor(Action::EditText, "artwork.edit_text"),
                    editor(Action::VariableText, "artwork.variable_text"),
                    editor(Action::TextOnPath, "text_on_path"),
                    editor(Action::DetachText, "text_path.detach_command"),
                ],
            ),
            group(
                ctx,
                "menu.image",
                "import-image",
                vec![
                    editor(Action::EditImage, "artwork.edit_image"),
                    editor(Action::TraceImage, "artwork.vectorize_image"),
                ],
            ),
            group(
                ctx,
                "artwork.paths",
                "nodes",
                vec![
                    entry(
                        Action::EditNodes,
                        "artwork.edit_nodes",
                        selection_action(SelectionAction::Nodes),
                    ),
                    entry(Action::EditGeometry, "artwork.edit_points", one),
                    entry(
                        Action::ConvertPath,
                        "artwork.convert_path",
                        selection_action(SelectionAction::Convert),
                    ),
                    entry(
                        Action::SeparateContours,
                        "artwork.separate_contours",
                        selection_action(SelectionAction::Convert),
                    ),
                    entry(
                        Action::ConvertSmoothCurve,
                        "artwork.convert_smooth_curve",
                        smooth_curve,
                    ),
                    entry(
                        Action::JoinPaths,
                        "artwork.join_paths",
                        vector && count >= 2,
                    ),
                    entry(Action::SplitPath, "artwork.split_path", one),
                    entry(Action::StretchPath, "artwork.stretch_path", one),
                    entry(
                        Action::TrimContours,
                        "artwork.trim_contours",
                        can_edit(Context::Trim),
                    ),
                    entry(
                        Action::TrimExtend,
                        "artwork.trim_extend",
                        vector && count == 2,
                    ),
                    entry(
                        Action::ManualBridges,
                        "artwork.manual_bridges",
                        can_edit(Context::Bridges),
                    ),
                ],
            ),
            group(
                ctx,
                "artwork.copies_links",
                "clone",
                vec![
                    entry(
                        Action::Clone,
                        "copy_editor.clone_menu",
                        can_edit(Context::Clone),
                    ),
                    entry(
                        Action::LinearArray,
                        "copy_editor.linear_menu",
                        can_edit(Context::Array),
                    ),
                    entry(
                        Action::RadialArray,
                        "copy_editor.radial_menu",
                        can_edit(Context::Array),
                    ),
                    entry(Action::PathArray, "path_array.menu", one),
                    entry(Action::LinkedOffset, "copy_editor.offset_menu", one),
                    entry(
                        Action::EditLink,
                        "copy_editor.edit_link",
                        can_edit(Context::EditLink),
                    ),
                    entry(
                        Action::SelectSource,
                        "copy_editor.select_source",
                        can(Context::Original),
                    ),
                    entry(Action::SelectGuide, "copy_editor.select_guide", path_link),
                    entry(
                        Action::MakeIndependent,
                        "copy_editor.independent",
                        can_edit(Context::Independent),
                    ),
                ],
            ),
            group(
                ctx,
                "menu.geometry",
                "edit",
                vec![
                    group(
                        ctx,
                        "boolean_tools",
                        "boolean",
                        vec![
                            entry(Action::BooleanUnion, "artwork.boolean_union", boolean),
                            entry(
                                Action::BooleanDifference,
                                "artwork.boolean_difference",
                                boolean,
                            ),
                            entry(
                                Action::BooleanIntersection,
                                "artwork.boolean_intersection",
                                boolean,
                            ),
                            entry(Action::BooleanXor, "artwork.boolean_xor", boolean),
                        ],
                    ),
                    entry(Action::Offset, "context.offset", modifier),
                    entry(Action::Corners, "context.corners", modifier),
                    entry(Action::Blend, "context.blend", modifier && ids.len() == 2),
                    entry(
                        Action::PatternAlongPath,
                        "context.pattern",
                        modifier && ids.len() == 2,
                    ),
                    entry(
                        Action::Effects,
                        "artwork.effects",
                        can_edit(Context::Effects),
                    ),
                ],
            ),
            group(
                ctx,
                "menu.transform",
                "move",
                vec![
                    entry(
                        PRECISE_MOVE.action,
                        PRECISE_MOVE.title,
                        state
                            .transform_actions
                            .disabled_hint(PRECISE_MOVE)
                            .is_none(),
                    ),
                    entry(
                        Action::RotateClockwise,
                        "artwork.rotate_clockwise",
                        rotation,
                    ),
                    entry(
                        Action::RotateCounterclockwise,
                        "artwork.rotate_counterclockwise",
                        rotation,
                    ),
                    entry(
                        MIRROR_HORIZONTAL.action,
                        MIRROR_HORIZONTAL.title,
                        state
                            .transform_actions
                            .disabled_hint(MIRROR_HORIZONTAL)
                            .is_none(),
                    ),
                    entry(
                        MIRROR_VERTICAL.action,
                        MIRROR_VERTICAL.title,
                        state
                            .transform_actions
                            .disabled_hint(MIRROR_VERTICAL)
                            .is_none(),
                    ),
                    entry(Action::NudgeLeft, "artwork.nudge_left", nudge),
                    entry(Action::NudgeRight, "artwork.nudge_right", nudge),
                    entry(Action::NudgeUp, "artwork.nudge_up", nudge),
                    entry(Action::NudgeDown, "artwork.nudge_down", nudge),
                ],
            ),
            group(
                ctx,
                "menu.arrange",
                "align",
                vec![
                    entry(
                        Action::Group,
                        "arrange.group",
                        document && self.grouping_available(false),
                    ),
                    entry(
                        Action::Ungroup,
                        "arrange.ungroup",
                        document && self.grouping_available(true),
                    ),
                    group(
                        ctx,
                        "arrange.align",
                        "align",
                        vec![
                            entry(Action::AlignLeft, "arrange.left", align),
                            entry(Action::AlignHCenter, "arrange.center_x", align),
                            entry(Action::AlignRight, "arrange.right", align),
                            entry(Action::AlignTop, "arrange.top", align),
                            entry(Action::AlignVCenter, "arrange.center_y", align),
                            entry(Action::AlignBottom, "arrange.bottom", align),
                            entry(Action::AlignCenters, "arrange.centers", align),
                        ],
                    ),
                    group(
                        ctx,
                        "arrange.distribute",
                        "distribute",
                        vec![
                            entry(Action::DistributeH, "arrange.distribute_x", distribute),
                            entry(Action::DistributeV, "arrange.distribute_y", distribute),
                        ],
                    ),
                    group(
                        ctx,
                        "arrange.equal_size",
                        "match-size",
                        vec![
                            entry(Action::EqualWidth, "arrange.match_width", align),
                            entry(Action::EqualHeight, "arrange.match_height", align),
                        ],
                    ),
                ],
            ),
            group(
                ctx,
                "menu.generate",
                "codes",
                vec![
                    group(
                        ctx,
                        "codes",
                        "codes",
                        vec![
                            generator(Action::CodeGenerator, "code.title_qr"),
                            generator(Action::CodeGeneratorBarcode, "code.title_barcode"),
                        ],
                    ),
                    generator(Action::Calibration, "tests_calibration"),
                    generator(Action::BoxDesigner, "box.title"),
                    entry(
                        Action::Nesting,
                        "nesting.title",
                        editors_idle && state.editing.artwork,
                    ),
                    entry(
                        Action::CreateUsableCutout,
                        "nesting.cutout.make",
                        can_role(Context::UsableCutout),
                    ),
                    entry(
                        Action::MakeNoGo,
                        "nesting.zone.make",
                        can_role(Context::NoGo),
                    ),
                    entry(
                        Action::RestoreNoGoArtwork,
                        "nesting.zone.restore",
                        can_role(Context::RestoreArtwork),
                    ),
                    editor(Action::Symbols, "symbols"),
                ],
            ),
        ]
    }

    pub(super) fn dispatch_advanced_menu(
        &mut self,
        ctx: &egui::Context,
        action: Action,
        nudge_step: f64,
    ) -> bool {
        use crate::drawing::{ArcDirection, DrawingKind as Draw};
        use crate::geometry_services::BooleanOperation as Boolean;
        use copy_editor::CopyEditorKind as Copy;
        use modifiers::ModifierKind as Modifier;
        use path_editing_editor::PathEditorKind as Path;
        if action == Action::ConvertSmoothCurve {
            self.open_smooth_curve_review();
            return true;
        }
        if let Some(kind) = code_generator_kind(action) {
            self.open_code_editor(kind);
            return true;
        }
        if let Some(command) = artwork_command(action, nudge_step) {
            self.apply_artwork(command);
            return true;
        }
        match action {
            Action::SelectTool => self.activate_tool(Tool::Select),
            Action::PanTool => self.activate_tool(Tool::Pan),
            Action::ContinuousScissors => self.open_scissors(),
            Action::RotateClockwise => return self.apply_rotation_clockwise(90.),
            Action::RotateCounterclockwise => return self.apply_rotation_clockwise(-90.),
            Action::RotationHandles => {
                if self.rotation_context().is_none() {
                    return false;
                }
                self.rotation_handles.enabled = !self.rotation_handles.enabled;
            }
            Action::ResetRotationCentre => {
                if self.rotation_context().is_none() {
                    return false;
                }
                self.rotation_pivot.reset();
            }
            Action::SelectLayerArtwork => self.select_active_layer_artwork(),
            Action::AssignActiveLayer => {
                self.assign_selection_processing(Some(self.doc.active_layer_id()))
            }
            Action::UnassignProcessing => self.assign_selection_processing(None),
            Action::CopyLayerSettings => {
                return self.copy_layer_settings();
            }
            Action::PasteLayerSettings => {
                return self.paste_layer_settings();
            }
            Action::DrawRectangle => self.activate_tool(Tool::Rectangle),
            Action::DrawCircle => self.activate_tool(Tool::Circle),
            Action::DrawEllipse => self.activate_tool(Tool::Ellipse),
            Action::DrawTriangle => self.start_drawing(Draw::RegularPolygon { sides: 3 }),
            Action::DrawPentagon => self.start_drawing(Draw::RegularPolygon { sides: 5 }),
            Action::DrawHexagon => self.start_drawing(Draw::RegularPolygon { sides: 6 }),
            Action::DrawStar => self.start_drawing(Draw::Star {
                tips: 5,
                inner_ratio: 0.5,
            }),
            Action::DrawDualStar => self.start_drawing(Draw::DualStar {
                pairs: 5,
                inner_ratio: 0.35,
                secondary_ratio: 0.7,
            }),
            Action::DrawLine => self.start_drawing(Draw::Line),
            Action::DrawPolyline => self.start_drawing(Draw::Polyline),
            Action::DrawArcThree => self.start_drawing(Draw::ArcThreePoint),
            Action::DrawArcCenter => self.start_drawing(Draw::ArcCenterStartEnd {
                direction: ArcDirection::Clockwise,
            }),
            Action::DrawBezier => self.start_drawing(Draw::BezierPath),
            Action::DrawBSpline => self.start_drawing(Draw::BSpline { periodic: false }),
            Action::DrawPeriodicBSpline => self.start_drawing(Draw::BSpline { periodic: true }),
            Action::EditNodes => self.open_node_editor(),
            Action::PreciseMove => return self.open_precise_move(ctx),
            Action::EditGeometry => {
                if self.require_editable_selection() {
                    self.edit_selected_drawing();
                }
            }
            Action::CreateText => self.open_text_editor(false),
            Action::EditText => self.open_text_editor(true),
            Action::VariableText => self.open_variable_text_editor(),
            Action::TextOnPath => self.open_text_path_editor(),
            Action::DetachText => self.open_text_path_detach_editor(),
            Action::EditImage => self.open_image_editor(false),
            Action::TraceImage => self.open_image_editor(true),
            Action::Symbols => self.open_symbol_browser(),
            Action::JoinPaths => self.open_path_editing(Path::Join),
            Action::SplitPath => self.open_path_editing(Path::Split),
            Action::StretchPath => self.open_path_editing(Path::Stretch),
            Action::TrimContours => self.open_path_editing(Path::Trim),
            Action::TrimExtend => self.open_path_editing(Path::TrimExtend),
            Action::ManualBridges => self.open_path_editing(Path::ManualBridges),
            Action::Clone => self.open_copy_editor(Copy::Clone),
            Action::LinearArray => self.open_copy_editor(Copy::LinearArray),
            Action::RadialArray => self.open_copy_editor(Copy::RadialArray),
            Action::PathArray => self.open_copy_editor(Copy::PathArray),
            Action::LinkedOffset => self.open_copy_editor(Copy::LinkedOffset),
            Action::EditLink => self.open_selected_link_editor(),
            Action::SelectSource => self.select_link_input(false),
            Action::SelectGuide => self.select_link_input(true),
            Action::MakeIndependent => self.start_independence(ctx),
            Action::Effects => self.open_effect_editor(),
            Action::BooleanUnion => self.open_modifier(Modifier::Boolean(Boolean::Union)),
            Action::BooleanDifference => self.open_modifier(Modifier::Boolean(Boolean::Difference)),
            Action::BooleanIntersection => {
                self.open_modifier(Modifier::Boolean(Boolean::Intersection))
            }
            Action::BooleanXor => self.open_modifier(Modifier::Boolean(Boolean::Xor)),
            Action::Offset => self.open_modifier(Modifier::Offset),
            Action::Corners => self.open_modifier(Modifier::Corners),
            Action::Blend => self.open_modifier(Modifier::Blend),
            Action::PatternAlongPath => self.open_modifier(Modifier::Pattern),
            Action::Calibration => self.open_calibration_editor(),
            Action::BoxDesigner => self.begin_box_editor(ctx),
            Action::Nesting => self.begin_nesting_editor(ctx),
            Action::CreateUsableCutout => {
                self.apply_artwork(crate::commands::ArtworkCommand::CreateUsableCutout)
            }
            Action::MakeNoGo => {
                self.apply_artwork(crate::commands::ArtworkCommand::SetNoGo { enabled: true })
            }
            Action::RestoreNoGoArtwork => {
                self.apply_artwork(crate::commands::ArtworkCommand::SetNoGo { enabled: false })
            }
            Action::Measurement => self.open_measure(),
            Action::Preview => self.start_preview(ctx),
            Action::Devices => self.open_devices_localized(ctx),
            Action::Optimization => self.open_optimization(),
            _ => return false,
        }
        true
    }
}

fn artwork_command(action: Action, nudge_step: f64) -> Option<Command> {
    Some(match action {
        Action::ConvertPath => Command::ConvertToPath,
        Action::SeparateContours => Command::SeparateContours,
        Action::MirrorHorizontal => Command::Mirror {
            axis: Axis::Horizontal,
        },
        Action::MirrorVertical => Command::Mirror {
            axis: Axis::Vertical,
        },
        Action::Group => Command::Group,
        Action::Ungroup => Command::Ungroup,
        Action::AlignLeft => Command::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::Start,
        },
        Action::AlignHCenter => Command::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::Center,
        },
        Action::AlignRight => Command::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::End,
        },
        Action::AlignTop => Command::Align {
            axis: Axis::Vertical,
            alignment: Alignment::Start,
        },
        Action::AlignVCenter => Command::Align {
            axis: Axis::Vertical,
            alignment: Alignment::Center,
        },
        Action::AlignBottom => Command::Align {
            axis: Axis::Vertical,
            alignment: Alignment::End,
        },
        Action::AlignCenters => Command::AlignCenters,
        Action::DistributeH => Command::Distribute {
            axis: Axis::Horizontal,
        },
        Action::DistributeV => Command::Distribute {
            axis: Axis::Vertical,
        },
        Action::EqualWidth => Command::MatchSize {
            axis: Axis::Horizontal,
        },
        Action::EqualHeight => Command::MatchSize {
            axis: Axis::Vertical,
        },
        Action::NudgeLeft => Command::Translate {
            delta: [-nudge_step, 0.],
        },
        Action::NudgeRight => Command::Translate {
            delta: [nudge_step, 0.],
        },
        Action::NudgeUp => Command::Translate {
            delta: [0., -nudge_step],
        },
        Action::NudgeDown => Command::Translate {
            delta: [0., nudge_step],
        },
        _ => return None,
    })
}

pub(super) fn action_icon(action: Action) -> (&'static str, bool) {
    use Action::*;
    let key = match action {
        SelectTool => "select",
        PanTool => "pan",
        ContinuousScissors => "trim",
        RotationHandles | ResetRotationCentre => "rotate-cw",
        SelectLayerArtwork => "select-all",
        AssignActiveLayer | UnassignProcessing => "layer-output",
        CopyLayerSettings => "copy",
        PasteLayerSettings => "paste",
        New => "new",
        OpenRecent | ClearRecentProjects => "open",
        CloseWindow => "close",
        Open => "open",
        Save | SaveAs => "save",
        ImportSvg => "import-svg",
        ImportImage => "import-image",
        ExportSvg | ExportPdf => "export",
        ReviewGcode => "gcode",
        Undo => "undo",
        Redo => "redo",
        SelectAll => "select-all",
        Duplicate => "duplicate",
        AdvancedDuplicate => "duplicate-advanced",
        Delete => "delete",
        Cut => "cut",
        Copy => "copy",
        Paste => "paste",
        FitPage => "fit-page",
        ZoomIn => "zoom-in",
        ZoomOut => "zoom-out",
        ToggleGrid => "grid",
        ToggleFileFills | ToggleEngravingAreas => "file-fills",
        ToggleSnap => "snap",
        Settings => "settings",
        Help => "help",
        SoftwareUpdates => "rotate-cw",
        About | Feedback => "info",
        DrawRectangle => "rectangle",
        DrawCircle => "circle",
        DrawEllipse => "ellipse",
        DrawTriangle => "triangle",
        DrawPentagon => "pentagon",
        DrawHexagon => "hexagon",
        DrawStar => "star",
        DrawDualStar => "dual-star",
        DrawLine => "line",
        DrawPolyline => "polyline",
        DrawArcThree => "arc",
        DrawArcCenter => "arc-center",
        DrawBezier => "bezier",
        DrawBSpline => "bspline",
        DrawPeriodicBSpline => "bspline-periodic",
        EditNodes => "nodes",
        PreciseMove => PRECISE_MOVE.icon,
        EditGeometry => "edit-geometry",
        CreateText => "text",
        EditText => "text-edit",
        VariableText => "codes-variable",
        TextOnPath => "text-path",
        DetachText => "text-detach",
        EditImage => "image-edit",
        TraceImage => "image-trace",
        Symbols => "symbols",
        JoinPaths => "path-join",
        SplitPath => "path-split",
        StretchPath => "path-stretch",
        TrimContours => "trim",
        TrimExtend => "trim-extend",
        ManualBridges => "bridges",
        Clone => "clone",
        LinearArray => "array-linear",
        RadialArray => "array-radial",
        PathArray => "array-path",
        LinkedOffset => "offset-linked",
        EditLink => "link-edit",
        SelectSource => "link-source",
        SelectGuide => "link-guide",
        MakeIndependent => "link-detach",
        Effects => "deform",
        BooleanUnion => "boolean-union",
        BooleanDifference => "boolean-difference",
        BooleanIntersection => "boolean-intersection",
        BooleanXor => "boolean-xor",
        Offset => "offset",
        Corners => "corners",
        Blend => "boolean",
        PatternAlongPath => "array-path",
        ConvertPath => "convert-path",
        SeparateContours => "separate-contours",
        ConvertSmoothCurve => "bspline",
        RotateClockwise => "rotate-cw",
        RotateCounterclockwise => "rotate-ccw",
        MirrorHorizontal => MIRROR_HORIZONTAL.icon,
        MirrorVertical => MIRROR_VERTICAL.icon,
        Group => "group",
        Ungroup => "ungroup",
        AlignLeft => "align-left",
        AlignHCenter => "align-hcenter",
        AlignRight => "align-right",
        AlignTop => "align-top",
        AlignVCenter => "align-vcenter",
        AlignBottom => "align-bottom",
        AlignCenters => "align-centers",
        DistributeH => "distribute-h",
        DistributeV => "distribute-v",
        EqualWidth => "equal-width",
        EqualHeight => "equal-height",
        NudgeLeft => "nudge-left",
        NudgeRight => "nudge-right",
        NudgeUp => "nudge-up",
        NudgeDown => "nudge-down",
        Calibration => "test",
        BoxDesigner => "box",
        Nesting => "nesting",
        CreateUsableCutout => "nesting",
        MakeNoGo | RestoreNoGoArtwork => "nesting",
        CodeGenerator | CodeGeneratorBarcode => "codes",
        Measurement => "measure",
        Preview => "preview",
        Devices => "devices",
        Optimization => "optimization",
        SelectPage | AddPage | DividePage => "pages",
        SelectUnplaced | DetachSelectionPage => "unplaced",
        NewJob => "new",
        JobPageDefaults => "settings",
        CopyJob | CopyPage => "duplicate",
        ImportJobs => "open",
        ExportJob => "export",
        DeleteJob | DeletePage => "delete",
        JobUp => "layer-up",
        JobDown => "layer-down",
        PageLeft => "nudge-left",
        PageRight => "nudge-right",
        PageSettings => "settings",
        ArrangeWorkspace => "arrange-pages",
        MoveSelectionPage => "move",
        PageSize400 | PageSize300 | PageSizeA4Landscape | PageSizeA4Portrait => "pages",
        FitUnplaced => "fit-all",
        ReferenceSheets => "pages",
    };
    let creation = matches!(
        action,
        DrawRectangle
            | DrawCircle
            | DrawEllipse
            | DrawTriangle
            | DrawPentagon
            | DrawHexagon
            | DrawStar
            | DrawDualStar
            | DrawLine
            | DrawPolyline
            | DrawArcThree
            | DrawArcCenter
            | DrawBezier
            | DrawBSpline
            | DrawPeriodicBSpline
            | CreateText
            | VariableText
            | ImportImage
            | ImportSvg
            | Symbols
            | Calibration
            | BoxDesigner
            | CodeGenerator
            | CodeGeneratorBarcode
    );
    (key, creation)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, item};
    use super::*;

    fn finish_smooth_curve_job(app: &mut Studio, ctx: &egui::Context) {
        for _ in 0..1_000 {
            app.poll_smooth_curve_review(ctx);
            if app.smooth_curve_job.is_none() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("smooth-curve conversion worker did not finish");
    }

    #[test]
    fn circle_tool_menu_can_designate_no_go_and_dispatches_one_transaction() {
        let (ctx, mut app) = fixture();
        app.doc.objects[0].geometry = Geometry::Ellipse;
        app.select_single(Some(1));
        app.set_tool(Tool::Circle);
        let menu = app.menu_snapshot(&ctx);
        assert!(item(&menu, Action::MakeNoGo).enabled);
        assert!(!item(&menu, Action::RestoreNoGoArtwork).enabled);
        assert!(app.dispatch_menu(&ctx, Action::MakeNoGo));
        assert!(app.arrangement_job.is_some());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.arrangement_job.is_some() && std::time::Instant::now() < deadline {
            app.poll_arrangement(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.arrangement_job.is_none());
        assert!(app.doc.objects[0].is_no_go());
        assert_eq!(app.history.undo.len(), 1);
        assert!(item(&app.menu_snapshot(&ctx), Action::RestoreNoGoArtwork).enabled);
    }

    #[test]
    fn complete_action_tree_has_every_stable_id_and_cached_transparent_icon() {
        let (ctx, mut app) = fixture();
        // "Open recent" has one row per listed project.
        app.recent.seed("listed.spark".into());
        let before = app.doc.clone();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for dark in [false, true] {
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let first = app.menu_snapshot(&ctx);
                let second = app.menu_snapshot(&ctx);
                let actions = first.actions();
                assert_eq!(actions.len(), Action::ALL.len());
                let ids = actions
                    .iter()
                    .map(|i| i.action.unwrap() as isize)
                    .collect::<BTreeSet<_>>();
                assert_eq!(ids, Action::ALL.iter().map(|a| *a as isize).collect());
                for (a, b) in actions.iter().zip(second.actions()) {
                    assert!(!a.title.contains("[missing:"), "{}", a.title);
                    let png = a.icon_png.as_ref().unwrap();
                    assert!(Arc::ptr_eq(png, b.icon_png.as_ref().unwrap()));
                    let image = image::load_from_memory(png).unwrap().into_rgba8();
                    assert_eq!(image.dimensions(), (48, 48));
                    assert!(image.pixels().any(|p| p.0[3] == 0));
                    assert!(image.pixels().any(|p| p.0[3] > 0));
                }
            }
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn code_menu_children_open_their_explicit_generator_kind() {
        assert_eq!(
            code_generator_kind(Action::CodeGenerator),
            Some(crate::generators::CodeKind::Qr)
        );
        assert_eq!(
            code_generator_kind(Action::CodeGeneratorBarcode),
            Some(crate::generators::CodeKind::Code128)
        );
        assert_eq!(code_generator_kind(Action::Calibration), None);
    }

    #[test]
    fn related_variants_have_distinct_owned_glyphs() {
        let (ctx, app) = fixture();
        let map = app.menu_snapshot(&ctx);
        for family in [
            vec![
                Action::DrawRectangle,
                Action::DrawCircle,
                Action::DrawEllipse,
                Action::DrawTriangle,
                Action::DrawPentagon,
                Action::DrawHexagon,
            ],
            vec![
                Action::CreateText,
                Action::EditText,
                Action::VariableText,
                Action::TextOnPath,
                Action::DetachText,
            ],
            vec![
                Action::JoinPaths,
                Action::SplitPath,
                Action::StretchPath,
                Action::TrimContours,
                Action::TrimExtend,
                Action::ManualBridges,
            ],
            vec![
                Action::Clone,
                Action::LinearArray,
                Action::RadialArray,
                Action::PathArray,
                Action::LinkedOffset,
            ],
            vec![
                Action::BooleanUnion,
                Action::BooleanDifference,
                Action::BooleanIntersection,
                Action::BooleanXor,
            ],
        ] {
            for (i, a) in family.iter().enumerate() {
                for b in &family[i + 1..] {
                    assert_ne!(
                        item(&map, *a).icon_png,
                        item(&map, *b).icon_png,
                        "{a:?}/{b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn native_content_admission_matches_sidebar_for_image_and_mixed_selection() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let _ = ctx.run(Default::default(), |_| {});
        let image = app
            .doc
            .objects
            .iter()
            .find(|o| matches!(o.geometry, Geometry::Image { .. }))
            .unwrap()
            .id;
        app.select_single(Some(image));
        let sidebar = app.editor_actions(app.editor_input(&ctx));
        let menu = app.menu_snapshot(&ctx);
        assert_eq!(
            item(&menu, Action::EditImage).enabled,
            sidebar.disabled_hint(EditorAction::Image).is_none()
        );
        assert!(item(&menu, Action::TraceImage).enabled);
        assert!(!item(&menu, Action::EditText).enabled);
        let other = app.doc.objects.iter().find(|o| o.id != image).unwrap().id;
        app.selection.insert(other);
        assert!(!item(&app.menu_snapshot(&ctx), Action::EditImage).enabled);
        assert!(!app.dispatch_menu(&ctx, Action::TraceImage));
        assert!(app.image_editor.is_none());
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn grouped_arrangement_menu_matches_command_and_inverse_transaction() {
        let (ctx, mut app) = fixture();
        let (_, mut canonical) = fixture();
        app.select_hit(Some(1), false);
        app.select_hit(Some(2), true);
        canonical.select_hit(Some(1), false);
        canonical.select_hit(Some(2), true);
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::Group));
        canonical.apply_artwork(Command::Group);
        assert_eq!(app.doc, canonical.doc);
        assert!(!item(&app.menu_snapshot(&ctx), Action::Group).enabled);
        assert!(item(&app.menu_snapshot(&ctx), Action::Ungroup).enabled);
        assert!(app.dispatch_menu(&ctx, Action::Undo));
        assert_eq!(app.doc, before);
        assert!(app.dispatch_menu(&ctx, Action::AlignLeft));
        canonical.undo_action();
        canonical.apply_artwork(artwork_command(Action::AlignLeft, 1.).unwrap());
        assert_eq!(app.doc, canonical.doc);
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn smooth_curve_review_is_explicit_cancel_safe_and_one_undoable_transaction() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        assert!(item(&app.menu_snapshot(&ctx), Action::ConvertSmoothCurve).enabled);
        assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        assert!(app.smooth_curve_review.is_some());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        app.resolve_smooth_curve_review(false);
        assert!(app.smooth_curve_review.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        app.resolve_smooth_curve_review(true);
        assert!(app.smooth_curve_job.is_some());
        app.resolve_smooth_curve_review(false);
        assert!(app.smooth_curve_job.is_some());
        assert!(app.smooth_curve_review.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(!item(&app.menu_snapshot(&ctx), Action::ConvertSmoothCurve).enabled);
        assert!(!app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        assert!(app.smooth_curve_review.is_none());
        assert!(app.smooth_curve_job.is_some());
        finish_smooth_curve_job(&mut app, &ctx);
        assert!(app.smooth_curve_job.is_none());

        assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        app.resolve_smooth_curve_review(true);
        finish_smooth_curve_job(&mut app, &ctx);
        assert!(app.smooth_curve_review.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.doc.objects[0]
            .local_path()
            .elements()
            .iter()
            .any(|element| matches!(element, kurbo::PathEl::CurveTo(..))));
        let converted = app.doc.clone();
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
        app.history.redo(&mut app.doc);
        assert_eq!(app.doc, converted);
    }

    #[test]
    fn smooth_curve_menu_refuses_existing_curves_and_stale_review_is_atomic() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        app.revision += 1;
        app.resolve_smooth_curve_review(true);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        app.resolve_smooth_curve_review(true);
        assert!(app.smooth_curve_job.is_some());
        app.revision += 1;
        finish_smooth_curve_job(&mut app, &ctx);
        assert!(app.smooth_curve_job.is_none());
        assert!(app.smooth_curve_review.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        app.doc.objects[0].geometry = Geometry::Ellipse;
        app.revision += 1;
        assert!(!item(&app.menu_snapshot(&ctx), Action::ConvertSmoothCurve).enabled);
        assert!(!app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        assert!(app.smooth_curve_review.is_none());
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn repeated_smooth_curve_cancellation_keeps_only_one_live_worker() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        for _ in 0..8 {
            assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
            app.resolve_smooth_curve_review(true);
            assert!(app.smooth_curve_job.is_some());
            app.resolve_smooth_curve_review(false);
            assert!(app.smooth_curve_job.is_some());
            assert!(!item(&app.menu_snapshot(&ctx), Action::ConvertSmoothCurve).enabled);
            assert!(!app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
            finish_smooth_curve_job(&mut app, &ctx);
            assert!(app.smooth_curve_job.is_none());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn smooth_curve_review_commits_continuous_numeric_edit_as_separate_history() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let original = app.doc.clone();
        let edited = crate::commands::propose(
            &original,
            &[1],
            crate::commands::ArtworkCommand::Translate { delta: [7.5, 0.] },
        )
        .unwrap()
        .document;
        assert!(app.stage_test_translation(7.5));
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());

        app.open_smooth_curve_review();
        assert!(app.smooth_curve_review.is_some());
        assert!(app.numeric_draft().is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(
            app.smooth_curve_review.as_ref().unwrap().revision,
            app.revision
        );
        assert!(!item(&app.menu_snapshot(&ctx), Action::ConvertSmoothCurve).enabled);
        assert!(!app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));

        app.resolve_smooth_curve_review(true);
        finish_smooth_curve_job(&mut app, &ctx);
        assert_eq!(app.history.undo.len(), 2);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, edited);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, original);
    }

    #[test]
    fn smooth_curve_escape_closes_review_without_mutation_or_history() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::ConvertSmoothCurve));
        let _ = ctx.run(Default::default(), |ctx| app.smooth_curve_review_modal(ctx));
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                app.shortcuts(ctx);
                app.smooth_curve_review_modal(ctx);
            },
        );
        assert!(app.smooth_curve_review.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn direct_drawing_and_modifier_entrypoints_preserve_sources_until_apply() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        for (action, tool) in [
            (Action::DrawRectangle, Tool::Rectangle),
            (Action::DrawCircle, Tool::Circle),
            (Action::DrawEllipse, Tool::Ellipse),
        ] {
            assert!(app.dispatch_menu(&ctx, action));
            assert_eq!(app.tool, tool);
        }
        assert!(app.dispatch_menu(&ctx, Action::DrawPolyline));
        assert!(app.drawing_session.is_some());
        app.activate_tool(Tool::Select);
        app.select_single(Some(1));
        assert!(app.dispatch_menu(&ctx, Action::Offset));
        assert!(app.modifier.is_some());
        assert!(!app.dispatch_menu(&ctx, Action::MirrorHorizontal));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn selection_revision_and_appearance_changes_invalidate_projection_key() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let first = app.menu_key(&ctx);
        app.select_single(Some(2));
        assert_ne!(first, app.menu_key(&ctx));
        let second = app.menu_key(&ctx);
        app.revision += 1;
        assert_ne!(second, app.menu_key(&ctx));
        let third = app.menu_key(&ctx);
        ctx.set_visuals(egui::Visuals::light());
        if third.dark {
            assert_ne!(third, app.menu_key(&ctx));
        }
    }

    #[test]
    fn modal_snapshot_rejects_every_advanced_leaf_without_mutation() {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        app.about_open = true;
        for action in Action::ALL.iter().skip(24) {
            assert!(!app.dispatch_menu(&ctx, *action), "{action:?}");
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn artwork_success_notice_uses_active_preferences_language() {
        let (_, mut app) = fixture();
        app.preferences.display.language = crate::preferences::LanguagePreference::Italian;
        app.select_single(Some(1));
        app.apply_artwork(Command::Translate { delta: [1., 0.] });
        assert_eq!(app.notice, "Disegno aggiornato");
        app.adopt_project(Document::default(), None);
        assert_eq!(app.notice, "Progetto pronto");
    }
    #[test]
    fn star_discovery_uses_shapes_group_and_existing_drawing_dispatch() {
        let (ctx, mut app) = fixture();
        let before = app.doc.clone();
        let snapshot = app.menu_snapshot(&ctx);
        let group = snapshot
            .sections
            .iter()
            .flat_map(|s| &s.items)
            .filter_map(|item| item.submenu.as_ref())
            .find(|s| s.key == "menu.shapes")
            .unwrap();
        assert!(group
            .items
            .iter()
            .any(|item| item.action == Some(Action::DrawStar)));
        assert!(group
            .items
            .iter()
            .any(|item| item.action == Some(Action::DrawDualStar)));
        assert!(app.dispatch_menu(&ctx, Action::DrawStar));
        assert!(matches!(
            app.tool,
            Tool::Drawing(crate::drawing::DrawingKind::Star {
                tips: 5,
                inner_ratio: 0.5
            })
        ));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
