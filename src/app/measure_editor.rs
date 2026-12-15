mod dimensions;
use super::localization::text;
use super::ui::format_measurement;
use super::*;
use crate::measurement::{
    measure_object, measure_side, measure_two_objects, measure_two_points, MeasureError,
    ObjectMeasure, SideMeasure, TwoObjectMeasure,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MeasureMode {
    TwoPoints,
    Object,
    TwoObjects,
}

pub(super) struct MeasureEditor {
    dimensions: Option<dimensions::Edit>,
    mode: MeasureMode,
    points: Vec<Point>,
    hover: Option<Point>,
    object_result: Option<Result<ObjectMeasure, MeasureError>>,
    two_object_result: Option<Result<TwoObjectMeasure, MeasureError>>,
    two_object_rx: Option<std::sync::mpsc::Receiver<Result<TwoObjectMeasure, MeasureError>>>,
    source_revision: u64,
    /// Side under the pointer and where the pointer is, in Page millimetres.
    side_hover: Option<(SideMeasure, Point)>,
    /// Side kept by a click, in the modes where a click picks no point.
    side_pinned: Option<SideMeasure>,
    /// Outline of the artwork last hovered; the document is frozen meanwhile.
    side_path: Option<(u64, std::sync::Arc<kurbo::BezPath>, bool)>,
}

impl Studio {
    pub(super) fn open_measure(&mut self) {
        self.cancel_drag();
        self.finish_edit();
        self.begin_editor(EditorKind::Measure);
        self.snap_feedback = None;

        let selected_ids = self.selected_ids();
        let paths: Vec<_> = selected_ids
            .iter()
            .filter_map(|id| {
                self.doc
                    .objects
                    .iter()
                    .find(|object| object.id == *id)
                    .map(|object| object.path())
            })
            .collect();
        let mode = mode_for_selection(paths.len());
        let object_result = paths.first().map(measure_object);
        let two_object_rx = if paths.len() == 2 {
            let (sender, receiver) = std::sync::mpsc::channel();
            let first = paths[0].clone();
            let second = paths[1].clone();
            std::thread::spawn(move || {
                let _ = sender.send(measure_two_objects(&first, &second, 0.01));
            });
            Some(receiver)
        } else {
            None
        };

        self.measure_editor = Some(MeasureEditor {
            dimensions: match selected_ids.as_slice() {
                [id] => dimensions::Edit::new(&self.doc, *id),
                _ => None,
            },
            mode,
            points: Vec::new(),
            hover: None,
            object_result,
            two_object_result: None,
            two_object_rx,
            source_revision: self.revision,
            side_hover: None,
            side_pinned: None,
            side_path: None,
        });
        self.notice = if selected_ids.len() > 2 {
            super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "measure.selection_limit",
            )
        } else {
            super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "measure.ready",
            )
        };
    }

    pub(super) fn measure_pointer(&mut self, point: Point, click: bool) -> bool {
        let Some(editor) = self.measure_editor.as_mut() else {
            return false;
        };
        editor.hover = Some(point);
        if click && editor.mode == MeasureMode::TwoPoints {
            if editor.points.len() >= 2 {
                editor.points.clear();
            }
            editor.points.push(point);
        }
        true
    }

    /// Diagnostic: show the reading of a straight side that is not in the
    /// document, as if the pointer were on its middle. Measure only.
    pub(super) fn show_measure_sample_side(&mut self, ends: [[f64; 2]; 2]) -> bool {
        let Some(editor) = self.measure_editor.as_mut() else {
            return false;
        };
        let [start, end] = ends.map(|point| Point::new(point[0], point[1]));
        let mut path = kurbo::BezPath::new();
        path.move_to(start);
        path.line_to(end);
        let middle = start.midpoint(end);
        editor.side_hover =
            crate::measurement::measure_side(&path, middle, 1., false).map(|side| (side, middle));
        editor.side_hover.is_some()
    }

    /// Diagnostic: read the side at a Page point as a hover or a click would,
    /// optionally in another mode. Changes only what Measure shows.
    pub(super) fn show_measure_side(
        &mut self,
        at: [f64; 2],
        pin: bool,
        mode: Option<&str>,
    ) -> bool {
        let Some(editor) = self.measure_editor.as_mut() else {
            return false;
        };
        match mode {
            Some("two_points") => editor.mode = MeasureMode::TwoPoints,
            Some("object") => editor.mode = MeasureMode::Object,
            Some("two_objects") => editor.mode = MeasureMode::TwoObjects,
            Some(_) => return false,
            None => {}
        }
        let tolerance = 6. / f64::from(self.zoom.max(1e-3));
        self.measure_side_pointer(at, tolerance, pin);
        if pin {
            // The pointer is still there after the click.
            self.measure_side_pointer(at, tolerance, false);
        }
        true
    }

    /// Measure the side of the artwork under the pointer. A started two-point
    /// measure keeps the pointer for its second point. A click keeps the side
    /// on screen in the modes where it picks no point.
    pub(super) fn measure_side_pointer(&mut self, raw: [f64; 2], tolerance_mm: f64, click: bool) {
        let revision = self.revision;
        let Some(editor) = self.measure_editor.as_ref() else {
            return;
        };
        if editor.source_revision != revision {
            return;
        }
        let picking = editor.mode == MeasureMode::TwoPoints;
        if picking && (editor.points.len() == 1 || click) {
            if let Some(editor) = self.measure_editor.as_mut() {
                editor.side_hover = None;
            }
            return;
        }
        let point = Point::new(raw[0], raw[1]);
        let hit = self.hit(raw);
        let cached = editor
            .side_path
            .as_ref()
            .filter(|(id, _, _)| Some(*id) == hit)
            .cloned();
        let outline = cached.or_else(|| {
            let object = self.doc.objects.iter().find(|o| Some(o.id) == hit)?;
            Some((
                object.id,
                std::sync::Arc::new(object.path()),
                matches!(object.geometry, Geometry::Ellipse),
            ))
        });
        let side = outline
            .as_ref()
            .and_then(|(_, path, round)| measure_side(path, point, tolerance_mm, *round));
        let editor = self.measure_editor.as_mut().expect("checked above");
        if outline.is_some() {
            editor.side_path = outline;
        }
        if click && !picking {
            editor.side_pinned = side.clone();
        }
        editor.side_hover = side.map(|side| (side, point));
    }

    pub(super) fn measure_reference(&self) -> Option<Point> {
        self.measure_editor
            .as_ref()
            .filter(|editor| editor.mode == MeasureMode::TwoPoints && editor.points.len() == 1)
            .and_then(|editor| editor.points.first().copied())
    }

    pub(super) fn measure_snap_active(&self) -> bool {
        self.measure_editor.as_ref().is_some_and(|editor| {
            editor.mode == MeasureMode::TwoPoints && editor.source_revision == self.revision
        })
    }

    pub(super) fn measure_snap_pointer(
        &mut self,
        raw: [f64; 2],
        control: bool,
        click: bool,
    ) -> bool {
        if !self.measure_snap_active() {
            self.snap_feedback = None;
            return false;
        }
        let candidate =
            self.snap_result_with_control(raw, control && self.measure_reference().is_some());
        let accepted = candidate.map_or(Point::new(raw[0], raw[1]), |result| result.point);
        self.snap_feedback = candidate;
        // A completed result stays frozen while this cue previews the next first pick.
        if !click && self.measure_editor.as_ref().unwrap().points.len() >= 2 {
            return true;
        }
        self.measure_pointer(accepted, click)
    }

    pub(super) fn measure_sidebar(&mut self, ctx: &egui::Context) {
        if self
            .measure_editor
            .as_ref()
            .is_some_and(|editor| editor.source_revision != self.revision)
        {
            self.measure_editor = None;
            self.snap_feedback = None;
            self.notice = text(ctx, "measure.document_changed");
            return;
        }
        self.poll_measure_worker(ctx);

        let mut close = false;
        let mut update = None;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &text(ctx, "measure.title"));
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            let Some(editor) = self.measure_editor.as_mut() else {
                return;
            };
            ui.spacing_mut().item_spacing.y = 0.;
            let previous_mode = editor.mode;
            super::panel_tabs::strip(
                ui,
                "measure-modes",
                &mut editor.mode,
                &[
                    (MeasureMode::TwoPoints, text(ui.ctx(), "measure.two_points")),
                    (MeasureMode::Object, text(ui.ctx(), "measure.object")),
                    (
                        MeasureMode::TwoObjects,
                        text(ui.ctx(), "measure.two_objects"),
                    ),
                ],
            );
            if editor.mode != previous_mode {
                self.snap_feedback = None;
                editor.hover = None;
                editor.side_hover = None;
                editor.side_pinned = None;
            }
            super::panel_tabs::attached_content(ui, super::panel_tabs::Placement::Top, 8, |ui| {
                ui.spacing_mut().item_spacing.y = 8.;
                egui::ScrollArea::vertical()
                    .max_height((body_height - super::panel_tabs::HEIGHT - 16.).max(80.))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        match editor.mode {
                            MeasureMode::TwoPoints => two_point_result(ui, editor),
                            MeasureMode::Object => {
                                object_result(ui, editor);
                                if let Some(edit) = editor.dimensions.as_mut() {
                                    update = edit.controls(ui);
                                }
                            }
                            MeasureMode::TwoObjects => two_object_result(ui, editor),
                        }
                        side_result(ui, editor);
                    });
            });
            close = footer.close(ui);
        });
        if let Some((id, draft)) = update {
            self.commit_dimensions(id, draft);
            close = true;
        }
        if close {
            self.measure_editor = None;
            self.snap_feedback = None;
        }
    }

    fn poll_measure_worker(&mut self, ctx: &egui::Context) {
        let Some(editor) = self.measure_editor.as_mut() else {
            return;
        };
        let Some(receiver) = editor.two_object_rx.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Ok(result) => {
                editor.two_object_result = Some(result);
                editor.two_object_rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                editor.two_object_result = Some(Err(MeasureError::NonFinite));
                editor.two_object_rx = None;
            }
        }
    }

    pub(super) fn paint_measure_overlay(&self, painter: &egui::Painter, rect: Rect) {
        let Some(editor) = &self.measure_editor else {
            return;
        };
        if let Some(side) = &editor.side_pinned {
            self.paint_overlay_path_color(painter, rect, &side.outline, BLUE);
            self.paint_side_dimensions(painter, rect, side, BLUE);
        }
        if let Some((side, at)) = &editor.side_hover {
            self.paint_overlay_path_color(painter, rect, &side.outline, ORANGE);
            self.paint_side_dimensions(painter, rect, side, ORANGE);
            // The value sits beside the pointer, inside the canvas.
            let ctx = painter.ctx();
            let font = egui::TextStyle::Body.resolve(&ctx.style());
            let galley = painter.layout_no_wrap(
                side_label(ctx, side),
                font,
                ctx.style().visuals.strong_text_color(),
            );
            let size = galley.size() + Vec2::new(12., 8.);
            let mut corner = self.screen([at.x, at.y], rect) + Vec2::new(16., 18.);
            corner.x = corner
                .x
                .min(rect.right() - size.x - 4.)
                .max(rect.left() + 4.);
            corner.y = corner
                .y
                .min(rect.bottom() - size.y - 4.)
                .max(rect.top() + 4.);
            let plate = Rect::from_min_size(corner, size);
            painter.rect_filled(plate, 4., ctx.style().visuals.extreme_bg_color);
            painter.rect_stroke(plate, 4., Stroke::new(1., ORANGE), egui::StrokeKind::Inside);
            painter.galley(corner + Vec2::new(6., 4.), galley, Color32::PLACEHOLDER);
        }
        if editor.mode != MeasureMode::TwoPoints {
            return;
        }
        let Some(first) = editor.points.first().copied() else {
            return;
        };
        let Some(second) = editor.points.get(1).copied().or(editor.hover) else {
            return;
        };
        painter.line_segment(
            [
                self.screen([first.x, first.y], rect),
                self.screen([second.x, second.y], rect),
            ],
            Stroke::new(1.5, ORANGE),
        );
    }
}

/// Sides shorter than this on screen carry no writing along them.
const MIN_DIMENSIONED_SIDE: f32 = 24.;
/// Below this extent a side counts as horizontal or vertical.
const AXIS_ALIGNED_MM: f64 = 0.005;

/// A value on a small plate centred on `center`, turned by `angle`.
pub(super) fn paint_dimension(
    painter: &egui::Painter,
    center: Pos2,
    angle: f32,
    label: String,
    color: Color32,
) {
    let ctx = painter.ctx();
    let font = egui::TextStyle::Small.resolve(&ctx.style());
    let ink = ctx.style().visuals.strong_text_color();
    let galley = painter.layout_no_wrap(label, font, ink);
    let along = Vec2::angled(angle);
    // Screen y grows downwards.
    let down = Vec2::new(-along.y, along.x);
    let half = galley.size() / 2.;
    let pad = Vec2::new(4., 2.);
    let corner = |x: f32, y: f32| center + along * x + down * y;
    let (w, h) = (half.x + pad.x, half.y + pad.y);
    painter.add(egui::Shape::convex_polygon(
        vec![corner(-w, -h), corner(w, -h), corner(w, h), corner(-w, h)],
        ctx.style().visuals.extreme_bg_color,
        Stroke::new(1., color),
    ));
    painter
        .add(egui::epaint::TextShape::new(corner(-half.x, -half.y), galley, ink).with_angle(angle));
}

impl Studio {
    /// A straight side carries its length along itself; a slanted one also
    /// shows its horizontal and vertical extent on two dashed legs.
    fn paint_side_dimensions(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        side: &SideMeasure,
        color: Color32,
    ) {
        let (Some([start, end]), Some([x, y])) = (side.ends, side.span_mm()) else {
            return;
        };
        let ctx = painter.ctx().clone();
        let mm = |value: f64| format!("{} mm", format_measurement(&ctx, value));
        let mut a = self.screen([start.x, start.y], rect);
        let mut b = self.screen([end.x, end.y], rect);
        if (b - a).length() < MIN_DIMENSIONED_SIDE {
            return;
        }
        // Writing runs left to right, or upwards on a vertical side.
        if b.x < a.x || (b.x == a.x && b.y > a.y) {
            std::mem::swap(&mut a, &mut b);
        }
        let along = (b - a).normalized();
        let above = Vec2::new(along.y, -along.x);
        let lift = 12.;
        let slanted = x > AXIS_ALIGNED_MM && y > AXIS_ALIGNED_MM;
        if slanted {
            // The legs sit on the side opposite to the length.
            let corner = if along.y < 0. {
                Pos2::new(b.x, a.y)
            } else {
                Pos2::new(a.x, b.y)
            };
            let dashes = Stroke::new(1., color);
            for leg in [[a, corner], [corner, b]] {
                painter.extend(egui::Shape::dashed_line(&leg, dashes, 4., 3.));
            }
            let (horizontal, vertical) = if along.y < 0. {
                ([a, corner], [corner, b])
            } else {
                ([corner, b], [a, corner])
            };
            let middle = |leg: [Pos2; 2]| leg[0] + (leg[1] - leg[0]) / 2.;
            let below = if along.y < 0. { lift } else { -lift };
            let beside = if along.y < 0. { lift } else { -lift };
            paint_dimension(
                painter,
                middle(horizontal) + Vec2::new(0., below),
                0.,
                format!("X {}", mm(x)),
                color,
            );
            paint_dimension(
                painter,
                middle(vertical) + Vec2::new(beside, 0.),
                -std::f32::consts::FRAC_PI_2,
                format!("Y {}", mm(y)),
                color,
            );
        }
        paint_dimension(
            painter,
            a + (b - a) / 2. + above * lift,
            along.angle(),
            mm(side.length_mm),
            color,
        );
    }
}

fn side_rows(ctx: &egui::Context, side: &SideMeasure) -> Vec<(String, String)> {
    let mm = |value: f64| format!("{} mm", format_measurement(ctx, value));
    let mut rows = Vec::new();
    match side.diameter_mm {
        Some(diameter) => {
            rows.push((text(ctx, "measure.diameter"), mm(diameter)));
            rows.push((text(ctx, "measure.circumference"), mm(side.length_mm)));
        }
        None if side.whole_outline => {
            rows.push((text(ctx, "measure.perimeter"), mm(side.length_mm)))
        }
        None => rows.push((text(ctx, "measure.side_length"), mm(side.length_mm))),
    }
    if let Some([x, y]) = side.span_mm() {
        rows.push((text(ctx, "measure.side_x"), mm(x)));
        rows.push((text(ctx, "measure.side_y"), mm(y)));
    }
    if let Some(angle) = side.angle_degrees {
        rows.push((
            text(ctx, "measure.angle"),
            format!("{}°", format_measurement(ctx, angle)),
        ));
    }
    rows
}

/// One line for the plate beside the pointer.
fn side_label(ctx: &egui::Context, side: &SideMeasure) -> String {
    let mm = |value: f64| format!("{} mm", format_measurement(ctx, value));
    match (side.diameter_mm, side.angle_degrees) {
        (Some(diameter), _) => format!("Ø {} · {}", mm(diameter), mm(side.length_mm)),
        (None, Some(angle)) => format!(
            "{} · {}°",
            mm(side.length_mm),
            format_measurement(ctx, angle)
        ),
        (None, None) => mm(side.length_mm),
    }
}

/// Side under the pointer, and the one kept by a click, below the mode result.
fn side_result(ui: &mut egui::Ui, editor: &MeasureEditor) {
    let ctx = ui.ctx().clone();
    let hover = editor.side_hover.as_ref().map(|(side, _)| side);
    for (key, side) in [
        ("measure.side_hover", hover),
        ("measure.side_pinned", editor.side_pinned.as_ref()),
    ] {
        let Some(side) = side else { continue };
        ui.add_space(4.);
        super::form_controls::section(ui, key);
        ui.push_id(key, |ui| measurement_rows(ui, &side_rows(&ctx, side)));
    }
    if hover.is_none() && editor.side_pinned.is_none() {
        ui.add_space(4.);
        ui.small(text(
            &ctx,
            if editor.mode == MeasureMode::TwoPoints {
                "measure.side_hint_points"
            } else {
                "measure.side_hint"
            },
        ));
    }
}

fn mode_for_selection(count: usize) -> MeasureMode {
    match count {
        1 => MeasureMode::Object,
        2 => MeasureMode::TwoObjects,
        _ => MeasureMode::TwoPoints,
    }
}

fn measurement_rows(ui: &mut egui::Ui, rows: &[(String, String)]) {
    let available = ui.available_width();
    let label_width = rows
        .iter()
        .map(|(label, _)| {
            ui.painter()
                .layout_no_wrap(
                    label.clone(),
                    egui::TextStyle::Body.resolve(ui.style()),
                    ui.visuals().text_color(),
                )
                .size()
                .x
        })
        .fold(0., f32::max)
        .min(available * 0.45);
    let value_width = (available - label_width - 10.).max(20.);
    egui::Grid::new("measure-results")
        .num_columns(2)
        .spacing([10., 8.])
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.allocate_ui_with_layout(
                    egui::vec2(label_width, 20.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(egui::Label::new(label).wrap());
                    },
                );
                ui.allocate_ui_with_layout(
                    egui::vec2(value_width, 20.),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.add(egui::Label::new(super::typography::emphasis(ui, value)).wrap());
                    },
                );
                ui.end_row();
            }
        });
}

fn two_point_result(ui: &mut egui::Ui, editor: &MeasureEditor) {
    let second = editor.points.get(1).copied().or(editor.hover);
    match (editor.points.first().copied(), second) {
        (Some(first), Some(second)) => match measure_two_points(first, second) {
            Ok(measure) => {
                measurement_rows(
                    ui,
                    &[
                        (
                            text(ui.ctx(), "measure.distance"),
                            format!("{} mm", format_measurement(ui.ctx(), measure.distance_mm)),
                        ),
                        (
                            "Δ".into(),
                            format!(
                                "{}, {} mm",
                                format_measurement(ui.ctx(), measure.dx_mm),
                                format_measurement(ui.ctx(), measure.dy_mm)
                            ),
                        ),
                        (
                            text(ui.ctx(), "measure.angle"),
                            format!("{}°", format_measurement(ui.ctx(), measure.angle_degrees)),
                        ),
                    ],
                );
                if editor.points.len() == 2 {
                    ui.small(text(ui.ctx(), "measure.next_pair"));
                }
            }
            Err(_) => {
                ui.colored_label(Color32::RED, text(ui.ctx(), "measure.invalid_points"));
            }
        },
        _ => {
            ui.label(text(ui.ctx(), "measure.pick_points"));
        }
    }
}

fn object_result(ui: &mut egui::Ui, editor: &MeasureEditor) {
    match editor.object_result.as_ref() {
        Some(Ok(measure)) => {
            measurement_rows(
                ui,
                &[
                    (
                        text(ui.ctx(), "measure.size"),
                        format!(
                            "{} × {} mm",
                            format_measurement(ui.ctx(), measure.width_mm),
                            format_measurement(ui.ctx(), measure.height_mm)
                        ),
                    ),
                    (
                        text(ui.ctx(), "measure.length"),
                        format!(
                            "{} mm",
                            format_measurement(ui.ctx(), measure.path_length_mm)
                        ),
                    ),
                    (
                        text(ui.ctx(), "measure.area"),
                        measure.signed_area_mm2.map_or_else(
                            || text(ui.ctx(), "measure.open_path"),
                            |area| format!("{} mm²", format_measurement(ui.ctx(), area.abs())),
                        ),
                    ),
                ],
            );
        }
        Some(Err(_)) => {
            ui.colored_label(Color32::RED, text(ui.ctx(), "measure.invalid_object"));
        }
        None => {
            ui.label(text(ui.ctx(), "measure.select_one"));
        }
    }
}

fn two_object_result(ui: &mut egui::Ui, editor: &MeasureEditor) {
    match editor.two_object_result.as_ref() {
        Some(Ok(measure)) => {
            measurement_rows(
                ui,
                &[(
                    text(ui.ctx(), "measure.minimum_distance"),
                    format!("{} mm", format_measurement(ui.ctx(), measure.distance_mm)),
                )],
            );
            ui.small(format!(
                "{} ≤ {:.3} mm",
                text(ui.ctx(), "measure.geometry_error"),
                measure.geometry_error_mm
            ));
        }
        Some(Err(MeasureError::TooComplex)) => {
            ui.colored_label(Color32::RED, text(ui.ctx(), "measure.too_complex"));
        }
        Some(Err(_)) => {
            ui.colored_label(Color32::RED, text(ui.ctx(), "measure.invalid_objects"));
        }
        None if editor.two_object_rx.is_some() => {
            ui.spinner();
            ui.label(text(ui.ctx(), "measure.calculating"));
        }
        None => {
            ui.label(text(ui.ctx(), "measure.select_two"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_count_selects_expected_initial_tab() {
        assert_eq!(mode_for_selection(0), MeasureMode::TwoPoints);
        assert_eq!(mode_for_selection(1), MeasureMode::Object);
        assert_eq!(mode_for_selection(2), MeasureMode::TwoObjects);
        assert_eq!(mode_for_selection(3), MeasureMode::TwoPoints);
    }

    #[test]
    fn measurement_open_and_point_picks_do_not_dirty_or_add_history() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let document_before = app.doc.clone();
        let saved_before = app.saved.clone();
        let revision_before = app.revision;

        app.open_measure();
        assert!(app.measure_pointer(Point::new(2.25, 3.5), true));
        assert!(app.measure_pointer(Point::new(20.75, 40.125), true));

        assert_eq!(app.doc, document_before);
        assert_eq!(app.saved, saved_before);
        assert_eq!(app.revision, revision_before);
        assert!(app.history.undo.is_empty());
        assert!(app.history.redo.is_empty());
    }

    #[test]
    fn hovering_an_outline_reads_its_side_in_every_mode_and_a_click_pins_it() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.doc
            .add("Plate", Geometry::Rectangle, [10., 10.], [30., 40.]);
        app.doc
            .add("Hole", Geometry::Ellipse, [100., 100.], [20., 20.]);
        let before = app.doc.clone();
        app.open_measure();
        let hover = |app: &Studio| {
            app.measure_editor
                .as_ref()
                .unwrap()
                .side_hover
                .as_ref()
                .map(|(side, _)| side.clone())
        };
        // Two points, before the first pick: the side under the pointer.
        app.measure_side_pointer([20., 10.2], 1., false);
        let side = hover(&app).expect("top side");
        assert!((side.length_mm - 30.).abs() < 1e-6, "{side:?}");
        assert_eq!(side.angle_degrees, Some(0.));
        app.measure_side_pointer([40.1, 30.], 1., false);
        assert!((hover(&app).unwrap().length_mm - 40.).abs() < 1e-6);
        // Inside the shape, far from its outline, nothing is read.
        app.measure_side_pointer([25., 30.], 1., false);
        assert!(hover(&app).is_none());
        // A started two-point measure keeps the pointer for its second point.
        app.measure_side_pointer([20., 10.2], 1., true);
        app.measure_pointer(Point::new(20., 10.), true);
        app.measure_side_pointer([40.1, 30.], 1., false);
        assert!(hover(&app).is_none());
        assert!(app.measure_editor.as_ref().unwrap().side_pinned.is_none());
        // In the object modes a click keeps the side; a circle reads whole.
        for mode in [MeasureMode::Object, MeasureMode::TwoObjects] {
            let editor = app.measure_editor.as_mut().unwrap();
            editor.mode = mode;
            editor.side_pinned = None;
            app.measure_side_pointer([120., 110.], 1., true);
            let pinned = app
                .measure_editor
                .as_ref()
                .unwrap()
                .side_pinned
                .clone()
                .expect("circle pinned");
            assert!(
                (pinned.diameter_mm.unwrap() - 20.).abs() < 1e-3,
                "{pinned:?}"
            );
            assert!((pinned.length_mm - 20. * std::f64::consts::PI).abs() < 1e-3);
            // Moving away keeps the pinned value and clears the hover.
            app.measure_side_pointer([200., 200.], 1., false);
            assert!(hover(&app).is_none());
            assert!(app.measure_editor.as_ref().unwrap().side_pinned.is_some());
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    fn grid_fixture(context: &egui::Context, enabled: bool) -> Studio {
        let mut app = Studio::initialize(context, false, None);
        app.snap = enabled;
        app.doc.snapping = crate::preferences::SnapPreferences {
            enabled,
            endpoint: false,
            midpoint: false,
            center: false,
            intersections: false,
            perpendicular: false,
            tangent: false,
            nearest: false,
            grid: true,
            grid_step_mm: 10.,
            ..Default::default()
        };
        app.open_measure();
        app
    }

    #[test]
    fn measure_snap_cue_control_and_new_pair_share_exact_accepted_points() {
        for enabled in [false, true] {
            let context = egui::Context::default();
            let mut app = grid_fixture(&context, enabled);
            let before = app.doc.clone();
            let prefs = app.doc.snapping.clone();
            app.measure_snap_pointer([13., 17.], true, true);
            let first = if enabled {
                Point::new(10., 20.)
            } else {
                Point::new(13., 17.)
            };
            assert_eq!(app.measure_reference(), Some(first));
            app.measure_snap_pointer([33., 37.], true, false);
            let second = if enabled {
                Point::new(33., 37.)
            } else {
                Point::new(30., 40.)
            };
            assert_eq!(app.measure_editor.as_ref().unwrap().hover, Some(second));
            if enabled {
                assert!(app.snap_feedback.is_none());
            } else {
                assert_eq!(app.snap_feedback.unwrap().point, second);
            }
            app.measure_snap_pointer([33., 37.], true, true);
            assert_eq!(
                app.measure_editor.as_ref().unwrap().points,
                vec![first, second]
            );
            assert!(app.measure_reference().is_none());
            let frozen_hover = app.measure_editor.as_ref().unwrap().hover;
            app.measure_snap_pointer([83., 87.], false, false);
            assert_eq!(app.measure_editor.as_ref().unwrap().hover, frozen_hover);
            if enabled {
                assert_eq!(app.snap_feedback.unwrap().point, Point::new(80., 90.));
            } else {
                assert!(app.snap_feedback.is_none());
            }
            assert_eq!(
                app.measure_editor.as_ref().unwrap().points,
                vec![first, second]
            );
            app.measure_snap_pointer([83., 87.], true, true);
            let next = if enabled {
                Point::new(80., 90.)
            } else {
                Point::new(83., 87.)
            };
            assert_eq!(app.measure_reference(), Some(next));
            assert_eq!(app.measure_editor.as_ref().unwrap().points, vec![next]);
            assert_eq!(app.doc, before);
            assert_eq!(app.doc.snapping, prefs);
            assert_eq!(app.snap, enabled);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn measure_perpendicular_cue_uses_reference_and_object_mode_never_snaps() {
        let context = egui::Context::default();
        let mut app = grid_fixture(&context, true);
        app.doc.snapping.grid = false;
        app.doc.snapping.perpendicular = true;
        app.doc.add(
            "Horizontal",
            Geometry::Path {
                ops: vec![
                    crate::geometry::Op::M([0., 0.]),
                    crate::geometry::Op::L([1., 0.]),
                ],
            },
            [20., 20.],
            [20., 1.],
        );
        let before = app.doc.clone();
        app.measure_pointer(Point::new(30., 45.), true);
        assert!(app.measure_snap_pointer([30.1, 20.05], false, false));
        let cue = app.snap_feedback.unwrap();
        assert_eq!(cue.kind, crate::measurement::SnapKind::Perpendicular);
        assert_eq!(cue.point, Point::new(30., 20.));
        assert_eq!(app.measure_editor.as_ref().unwrap().hover, Some(cue.point));
        app.measure_snap_pointer([30.1, 20.05], false, true);
        assert_eq!(app.measure_editor.as_ref().unwrap().points[1], cue.point);
        app.measure_editor.as_mut().unwrap().mode = MeasureMode::Object;
        assert!(!app.measure_snap_pointer([30., 20.], false, false));
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn stale_measurement_is_closed_before_worker_result_can_be_shown() {
        for (locale, expected) in [
            (
                super::super::localization::UiLocale::English,
                "Measure closed because the document changed",
            ),
            (
                super::super::localization::UiLocale::Italian,
                "Misura chiusa perché il documento è cambiato",
            ),
        ] {
            let context = egui::Context::default();
            let mut app = Studio::initialize(&context, false, None);
            super::super::localization::set_locale(&context, locale);
            app.open_measure();
            app.revision += 1;
            let _ = context.run(Default::default(), |ctx| app.measure_sidebar(ctx));
            assert!(app.measure_editor.is_none());
            assert_eq!(app.notice, expected);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn consecutive_measure_pairs_rearm_first_point_snap_without_thawing_results_478() {
        for zoom in [0.75, 3.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            app.fit = false;
            app.zoom = zoom;
            app.offset = Vec2::ZERO;
            app.snap = true;
            app.doc.snapping = crate::preferences::SnapPreferences {
                enabled: true,
                endpoint: true,
                midpoint: false,
                center: false,
                intersections: false,
                perpendicular: false,
                tangent: false,
                nearest: false,
                grid: false,
                ..Default::default()
            };
            app.doc
                .add("Target", Geometry::Rectangle, [20., 20.], [40., 30.]);
            app.saved = app.doc.clone();
            app.open_measure();
            assert_eq!(
                app.measure_editor.as_ref().unwrap().mode,
                MeasureMode::TwoPoints
            );
            let before = app.doc.clone();
            let run = |app: &mut Studio, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 900.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.canvas(ctx),
                );
            };
            run(&mut app, vec![]);
            let rect = app.view_zoom_rect.unwrap();
            for (first, second) in [
                ([20., 20.], [60., 20.]),
                ([60., 50.], [20., 50.]),
                ([20., 20.], [60., 50.]),
            ] {
                for (index, point) in [first, second].into_iter().enumerate() {
                    let pos = app.screen([point[0] + 0.25, point[1] + 0.25], rect);
                    let frozen = app.measure_editor.as_ref().unwrap().points.clone();
                    let frozen_hover = app.measure_editor.as_ref().unwrap().hover;
                    run(&mut app, vec![egui::Event::PointerMoved(pos)]);
                    assert_eq!(
                        app.snap_feedback.unwrap().point,
                        Point::new(point[0], point[1])
                    );
                    if frozen.len() == 2 {
                        assert_eq!(app.measure_editor.as_ref().unwrap().points, frozen);
                        assert_eq!(app.measure_editor.as_ref().unwrap().hover, frozen_hover);
                        assert!(app.measure_reference().is_none());
                    }
                    run(
                        &mut app,
                        vec![
                            egui::Event::PointerButton {
                                pos,
                                button: PointerButton::Primary,
                                pressed: true,
                                modifiers: egui::Modifiers::NONE,
                            },
                            egui::Event::PointerButton {
                                pos,
                                button: PointerButton::Primary,
                                pressed: false,
                                modifiers: egui::Modifiers::NONE,
                            },
                        ],
                    );
                    if index == 0 {
                        assert_eq!(
                            app.measure_editor.as_ref().unwrap().points,
                            vec![Point::new(first[0], first[1])]
                        );
                        assert_eq!(
                            app.measure_reference(),
                            Some(Point::new(first[0], first[1]))
                        );
                    } else {
                        assert_eq!(
                            app.measure_editor.as_ref().unwrap().points,
                            vec![
                                Point::new(first[0], first[1]),
                                Point::new(second[0], second[1])
                            ]
                        );
                    }
                }
            }
            run(&mut app, vec![egui::Event::PointerGone]);
            assert!(app.snap_feedback.is_none());
            assert_eq!(app.doc, before);
            assert!(!app.dirty());
            assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        }
    }

    #[test]
    fn next_pair_hover_has_no_previous_perpendicular_reference_478() {
        let ctx = egui::Context::default();
        let mut app = grid_fixture(&ctx, true);
        app.doc.snapping.grid = false;
        app.doc.snapping.perpendicular = true;
        app.doc.add(
            "Horizontal",
            Geometry::Path {
                ops: vec![
                    crate::geometry::Op::M([0., 0.]),
                    crate::geometry::Op::L([1., 0.]),
                ],
            },
            [0., 20.],
            [100., 1.],
        );
        app.measure_pointer(Point::new(25., 50.), true);
        app.measure_pointer(Point::new(75., 80.), true);
        let frozen = app.measure_editor.as_ref().unwrap().points.clone();
        app.measure_snap_pointer([25.1, 20.1], false, false);
        assert!(app.measure_reference().is_none());
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.measure_editor.as_ref().unwrap().points, frozen);
        app.measure_snap_pointer([25.1, 20.1], false, true);
        assert_eq!(app.measure_reference(), Some(Point::new(25.1, 20.1)));
    }
}
