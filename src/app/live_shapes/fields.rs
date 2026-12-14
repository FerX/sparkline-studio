//! Sidebar controls for the bound shape and its transient numeric input.
use super::*;

use super::live_shapes::corners;
use super::numeric_stepper::FieldEdits;

impl Studio {
    pub(in crate::app) fn live_shape_sidebar(&mut self, ctx: &egui::Context) -> bool {
        if !self.live_shape_current() {
            return false;
        }
        if let Some(field) = self.live_shapes.field.filter(|_| self.live_shapes.typing) {
            if ctx.read_response(field).is_some_and(|response| {
                ctx.input(|input| input.events.iter().any(|event| {
                    matches!(event, egui::Event::PointerButton {pos, pressed: true, ..} if !response.rect.contains(*pos))
                }))
            }) {
                // End keyboard editing before DragValue processes the press.
                // Its stored text is applied using the usual focus-loss path.
                ctx.memory_mut(|memory| memory.surrender_focus(field));
            }
        }
        let binding = self.live_shapes.binding.as_ref().unwrap();
        let field_scope = (binding.project_epoch, binding.id);
        let mut parameters = self
            .live_shapes
            .draft
            .as_ref()
            .map_or(binding.parameters, |draft| draft.parameters);
        let mut edits = FieldEdits::default();
        let mut memory = self.live_shapes.rounding_memory;
        let mut circle_memory = self.live_shapes.variant_memory;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(
                ui,
                &localization::text(
                    ctx,
                    match parameters {
                        Parameters::Rectangle { .. } | Parameters::RoundedRectangle { .. } => {
                            "rail.rectangle"
                        }
                        Parameters::Circle { .. }
                        | Parameters::Ring { .. }
                        | Parameters::Sector { .. }
                        | Parameters::Spiral { .. }
                        | Parameters::Rosette { .. }
                        | Parameters::Gear { .. } => "rail.circle",
                        Parameters::Ellipse { .. } => "rail.ellipse",
                        Parameters::Polygon { .. }
                        | Parameters::RoundedPolygon { .. }
                        | Parameters::StepStar { .. } => "rail.polygon",
                        Parameters::Star { .. } => "rail.star",
                        Parameters::DualStar { .. } => "rail.dual_star",
                    },
                ),
            );
            ui.small(localization::text(ctx, "drawing.live.help"));
            ui.add_space(12.);
            ui.push_id(field_scope, |ui| {
                // One label column for the rows above and below the rounding switch.
                let rows: &[&str] = match parameters {
                    Parameters::Rectangle { .. } | Parameters::RoundedRectangle { .. } => &[
                        "common.width",
                        "common.height",
                        "drawing.live.corner_radius",
                    ],
                    Parameters::Polygon { .. } | Parameters::RoundedPolygon { .. } => &[
                        "journey.drawing.sides",
                        "drawing.live.side_length",
                        "drawing.live.corner_radius",
                    ],
                    Parameters::StepStar { .. } => &[
                        "journey.drawing.sides",
                        "drawing.live.side_length",
                        "drawing.live.star_step",
                    ],
                    Parameters::Circle { .. }
                    | Parameters::Ring { .. }
                    | Parameters::Sector { .. }
                    | Parameters::Spiral { .. }
                    | Parameters::Rosette { .. }
                    | Parameters::Gear { .. } => &[
                        "modifier.radius",
                        "drawing.live.diameter",
                        "drawing.live.ring_inner_diameter",
                        "drawing.live.ring_thickness",
                        "drawing.live.sector_start",
                        "drawing.live.sector_sweep",
                        "drawing.live.spiral_turns",
                        "drawing.live.rosette_petals",
                        "drawing.live.gear_teeth",
                        "drawing.live.gear_root_diameter",
                    ],
                    _ => &[],
                };
                let column = if rows.is_empty() {
                    ui.spacing().interact_size.x
                } else {
                    let labels: Vec<_> = rows
                        .iter()
                        .map(|key| localization::text(ctx, key))
                        .collect();
                    let labels: Vec<_> = labels.iter().map(String::as_str).collect();
                    super::form_controls::label_column_width(ui, &labels)
                };
                egui::Grid::new("live-created-shape")
                    .num_columns(2)
                    .min_col_width(column)
                    .spacing([12., 10.])
                    .show(ui, |ui| {
                        let mut field =
                            |ui: &mut egui::Ui, label: &str, value: &mut f64, integer: bool| {
                                ui.label(localization::text(ctx, label));
                                let response = super::form_controls::numeric_field(
                                    ui,
                                    super::numeric_stepper::DragValue::new(value)
                                        .update_while_editing(false)
                                        .clamp_existing_to_range(false)
                                        .preserve_unedited_value()
                                        .speed(if integer { 1. } else { 0.1 })
                                        .range(if integer {
                                            3.0..=1024.0
                                        } else {
                                            0.000001..=1_000_000.0
                                        }),
                                    150.,
                                );
                                edits.include(&response);
                                #[cfg(test)]
                                ctx.data_mut(|data| {
                                    data.insert_temp(
                                        egui::Id::new(("live-shape-field", label)),
                                        response.id,
                                    )
                                });
                                ui.end_row();
                            };
                        match &mut parameters {
                            Parameters::DualStar {
                                pairs,
                                inner_ratio,
                                secondary_ratio,
                            } => {
                                edits = super::drawing_options::dual_star_rows(
                                    ui,
                                    pairs,
                                    inner_ratio,
                                    secondary_ratio,
                                );
                            }
                            Parameters::Rectangle { size } | Parameters::Ellipse { axes: size } => {
                                field(ui, "common.width", &mut size[0], false);
                                field(ui, "common.height", &mut size[1], false);
                            }
                            Parameters::RoundedRectangle {
                                size,
                                radius,
                                corners,
                            } => {
                                let capsule = is_capsule(*size, *radius, *corners);
                                field(ui, "common.width", &mut size[0], false);
                                field(ui, "common.height", &mut size[1], false);
                                if capsule {
                                    // A capsule keeps its ends round when a side changes.
                                    *radius = size[0].min(size[1]) * 0.5;
                                }
                            }
                            Parameters::Circle { radius }
                            | Parameters::Ring { radius, .. }
                            | Parameters::Sector { radius, .. }
                            | Parameters::Spiral { radius, .. }
                            | Parameters::Rosette { radius, .. }
                            | Parameters::Gear { radius, .. } => {
                                field(ui, "modifier.radius", radius, false);
                                let mut diameter = *radius * 2.;
                                field(ui, "drawing.live.diameter", &mut diameter, false);
                                if diameter != *radius * 2. {
                                    *radius = diameter * 0.5;
                                }
                            }
                            Parameters::Polygon { sides, side_length }
                            | Parameters::RoundedPolygon {
                                sides, side_length, ..
                            }
                            | Parameters::StepStar {
                                sides, side_length, ..
                            } => {
                                edits = super::polygon_dimensions::rows(
                                    ui,
                                    sides,
                                    side_length.as_mut(),
                                    "drawing.polygon.unequal_sides",
                                );
                            }
                            Parameters::Star { tips, inner_ratio } => {
                                let mut count = f64::from(*tips);
                                field(ui, "journey.drawing.star_tips", &mut count, true);
                                *tips = count.round() as u16;
                                ui.label(localization::text(ctx, "journey.drawing.star_inner"));
                                let mut percentage = *inner_ratio * 100.;
                                let response = super::form_controls::numeric_field(
                                    ui,
                                    super::numeric_stepper::DragValue::new(&mut percentage)
                                        .update_while_editing(false)
                                        .clamp_existing_to_range(false)
                                        .preserve_unedited_value()
                                        .range(0.0001..=99.9999)
                                        .suffix(" %"),
                                    150.,
                                );
                                edits.include(&response);
                                if response.changed() {
                                    *inner_ratio = percentage / 100.;
                                }
                                ui.end_row();
                            }
                        }
                    });
                corner_controls(ui, &mut parameters, &mut memory, &mut edits, column);
                step_star_controls(ui, &mut parameters, &mut circle_memory, &mut edits, column);
                circle_variants(ui, &mut parameters, &mut circle_memory, &mut edits, column);
            });
            if self.live_shapes.draft.is_some() && self.live_shapes.busy() {
                ui.label(localization::text(ctx, "drawing.live.updating"));
            }
        });
        self.live_shapes.rounding_memory = memory;
        self.live_shapes.variant_memory = circle_memory;
        self.live_shapes.update_field(edits.active, edits.typing);
        if edits.changed {
            self.request_live_shape(parameters, edits.changed_active);
            ctx.request_repaint();
        }
        self.finish_live_shape_transaction();
        true
    }
}

/// All four corners rounded by exactly half the shorter side.
fn is_capsule(size: [f64; 2], radius: f64, corners: [bool; 4]) -> bool {
    corners == [true; 4] && radius == size[0].min(size[1]) * 0.5
}

/// Last values chosen in this session for the variants of circle and polygon.
#[derive(Clone, Copy, Default)]
pub(in crate::app) struct VariantMemory {
    ring_inner: Option<f64>,
    sector: Option<(f64, f64)>,
    spiral: Option<(f64, f64)>,
    rosette: Option<(f64, u16)>,
    gear: Option<(f64, u16)>,
    star_step: Option<u16>,
}

/// One labelled numeric row of a variant grid.
fn number_row(
    ui: &mut egui::Ui,
    edits: &mut FieldEdits,
    label: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
) {
    ui.label(localization::text(ui.ctx(), label));
    let response = super::form_controls::numeric_field(
        ui,
        super::numeric_stepper::DragValue::new(value)
            .update_while_editing(false)
            .clamp_existing_to_range(false)
            .preserve_unedited_value()
            .speed(speed)
            .range(range),
        150.,
    );
    edits.include(&response);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new(("live-shape-field", label)), response.id));
    ui.end_row();
}

/// The step-star switch of a regular polygon and, when on, its step.
fn step_star_controls(
    ui: &mut egui::Ui,
    parameters: &mut Parameters,
    memory: &mut VariantMemory,
    edits: &mut FieldEdits,
    column: f32,
) {
    let (sides, side_length, mut step) = match *parameters {
        Parameters::Polygon { sides, side_length }
        | Parameters::RoundedPolygon {
            sides, side_length, ..
        } => (sides, side_length, None),
        Parameters::StepStar {
            sides,
            side_length,
            step,
        } => (sides, side_length, Some(step)),
        _ => return,
    };
    let largest = crate::commands::live_shapes::max_star_step(sides);
    let mut enabled = step.is_some();
    ui.add_space(10.);
    let switch = ui.add_enabled(
        enabled || largest >= 2,
        egui::Checkbox::new(
            &mut enabled,
            localization::text(ui.ctx(), "drawing.live.star_step_switch"),
        ),
    );
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("live-shape-star-step"), switch.rect);
    });
    if switch.changed() {
        edits.changed = true;
        step = enabled.then(|| memory.star_step.unwrap_or(2).clamp(2, largest.max(2)));
    }
    let Some(step) = step else {
        if switch.changed() {
            *parameters = Parameters::Polygon { sides, side_length };
        }
        return;
    };
    let mut value = f64::from(step);
    ui.add_space(10.);
    egui::Grid::new("live-shape-star-step")
        .num_columns(2)
        .min_col_width(column)
        .spacing([12., 10.])
        .show(ui, |ui| {
            number_row(
                ui,
                edits,
                "drawing.live.star_step",
                &mut value,
                2.0..=f64::from(largest.max(2)),
                1.,
            );
        });
    ui.add_space(4.);
    super::form_controls::note(
        ui,
        localization::text(ui.ctx(), "drawing.live.star_step_hint"),
    );
    let step = value.round().clamp(0., f64::from(u16::MAX)) as u16;
    memory.star_step = Some(step);
    *parameters = Parameters::StepStar {
        sides,
        side_length,
        step,
    };
}

/// The variant of a just-drawn circle — plain, ring, sector, spiral or
/// rosette or gear — and the fields of the chosen one.
fn circle_variants(
    ui: &mut egui::Ui,
    parameters: &mut Parameters,
    memory: &mut VariantMemory,
    edits: &mut FieldEdits,
    column: f32,
) {
    let radius = match *parameters {
        Parameters::Circle { radius }
        | Parameters::Ring { radius, .. }
        | Parameters::Sector { radius, .. }
        | Parameters::Spiral { radius, .. }
        | Parameters::Rosette { radius, .. }
        | Parameters::Gear { radius, .. } => radius,
        _ => return,
    };
    // A remembered hole is offered again only while it still fits.
    let hole = |inner: Option<f64>, least: f64| {
        inner
            .filter(|inner| *inner >= least && *inner < radius)
            .unwrap_or(radius * 0.5)
    };
    let choices: [(&str, &str, Parameters); 6] = [
        ("circle", "rail.circle", Parameters::Circle { radius }),
        (
            "ring",
            "drawing.live.ring",
            Parameters::Ring {
                radius,
                inner_radius: hole(memory.ring_inner, f64::MIN_POSITIVE),
            },
        ),
        (
            "sector",
            "drawing.live.sector",
            Parameters::Sector {
                radius,
                start_degrees: memory.sector.map_or(0., |(start, _)| start),
                sweep_degrees: memory.sector.map_or(90., |(_, sweep)| sweep),
            },
        ),
        (
            "spiral",
            "drawing.live.spiral",
            Parameters::Spiral {
                radius,
                inner_radius: memory
                    .spiral
                    .map(|(inner, _)| inner)
                    .filter(|inner| *inner < radius)
                    .unwrap_or(0.),
                turns: memory.spiral.map_or(3., |(_, turns)| turns),
            },
        ),
        (
            "rosette",
            "drawing.live.rosette",
            Parameters::Rosette {
                radius,
                inner_radius: hole(memory.rosette.map(|(inner, _)| inner), f64::MIN_POSITIVE),
                petals: memory.rosette.map_or(6, |(_, petals)| petals),
            },
        ),
        (
            "gear",
            "drawing.live.gear",
            Parameters::Gear {
                radius,
                inner_radius: memory
                    .gear
                    .map(|(inner, _)| inner)
                    .filter(|inner| *inner > 0. && *inner < radius)
                    .unwrap_or(radius * 0.8),
                teeth: memory.gear.map_or(12, |(_, teeth)| teeth),
            },
        ),
    ];
    let current = std::mem::discriminant(parameters);
    ui.add_space(10.);
    ui.horizontal_wrapped(|ui| {
        for (name, label, choice) in choices {
            let selected = std::mem::discriminant(&choice) == current;
            let button = ui.radio(selected, localization::text(ui.ctx(), label));
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::new(("live-shape-variant", name)), button.rect);
            });
            #[cfg(not(test))]
            let _ = name;
            if button.clicked() && !selected {
                edits.changed = true;
                *parameters = choice;
            }
        }
    });
    if matches!(parameters, Parameters::Circle { .. }) {
        return;
    }
    ui.add_space(10.);
    egui::Grid::new("live-shape-variant")
        .num_columns(2)
        .min_col_width(column)
        .spacing([12., 10.])
        .show(ui, |ui| {
            let lengths = 0.000001..=1_000_000.0;
            match parameters {
                Parameters::Ring { inner_radius, .. } => {
                    let mut diameter = *inner_radius * 2.;
                    number_row(
                        ui,
                        edits,
                        "drawing.live.ring_inner_diameter",
                        &mut diameter,
                        lengths.clone(),
                        0.1,
                    );
                    if diameter != *inner_radius * 2. {
                        *inner_radius = diameter * 0.5;
                    }
                    let mut thickness = radius - *inner_radius;
                    number_row(
                        ui,
                        edits,
                        "drawing.live.ring_thickness",
                        &mut thickness,
                        lengths,
                        0.1,
                    );
                    if thickness != radius - *inner_radius {
                        *inner_radius = radius - thickness;
                    }
                    memory.ring_inner = Some(*inner_radius);
                }
                Parameters::Sector {
                    start_degrees,
                    sweep_degrees,
                    ..
                } => {
                    number_row(
                        ui,
                        edits,
                        "drawing.live.sector_start",
                        start_degrees,
                        -360.0..=360.0,
                        1.,
                    );
                    number_row(
                        ui,
                        edits,
                        "drawing.live.sector_sweep",
                        sweep_degrees,
                        0.001..=359.999,
                        1.,
                    );
                    memory.sector = Some((*start_degrees, *sweep_degrees));
                }
                Parameters::Spiral {
                    inner_radius,
                    turns,
                    ..
                } => {
                    let mut diameter = *inner_radius * 2.;
                    number_row(
                        ui,
                        edits,
                        "drawing.live.ring_inner_diameter",
                        &mut diameter,
                        0.0..=1_000_000.0,
                        0.1,
                    );
                    if diameter != *inner_radius * 2. {
                        *inner_radius = diameter * 0.5;
                    }
                    number_row(
                        ui,
                        edits,
                        "drawing.live.spiral_turns",
                        turns,
                        0.01..=crate::commands::live_shapes::MAX_SPIRAL_TURNS,
                        0.1,
                    );
                    memory.spiral = Some((*inner_radius, *turns));
                }
                Parameters::Rosette {
                    inner_radius,
                    petals,
                    ..
                } => {
                    let mut count = f64::from(*petals);
                    number_row(
                        ui,
                        edits,
                        "drawing.live.rosette_petals",
                        &mut count,
                        2.0..=f64::from(crate::commands::live_shapes::MAX_ROSETTE_PETALS),
                        1.,
                    );
                    *petals = count.round().clamp(0., f64::from(u16::MAX)) as u16;
                    let mut diameter = *inner_radius * 2.;
                    number_row(
                        ui,
                        edits,
                        "drawing.live.ring_inner_diameter",
                        &mut diameter,
                        lengths,
                        0.1,
                    );
                    if diameter != *inner_radius * 2. {
                        *inner_radius = diameter * 0.5;
                    }
                    memory.rosette = Some((*inner_radius, *petals));
                }
                Parameters::Gear {
                    inner_radius,
                    teeth,
                    ..
                } => {
                    let mut count = f64::from(*teeth);
                    number_row(
                        ui,
                        edits,
                        "drawing.live.gear_teeth",
                        &mut count,
                        3.0..=f64::from(crate::commands::live_shapes::MAX_GEAR_TEETH),
                        1.,
                    );
                    *teeth = count.round().clamp(0., f64::from(u16::MAX)) as u16;
                    let mut diameter = *inner_radius * 2.;
                    number_row(
                        ui,
                        edits,
                        "drawing.live.gear_root_diameter",
                        &mut diameter,
                        lengths,
                        0.1,
                    );
                    if diameter != *inner_radius * 2. {
                        *inner_radius = diameter * 0.5;
                    }
                    memory.gear = Some((*inner_radius, *teeth));
                }
                _ => {}
            }
        });
    ui.add_space(4.);
    let hint = match parameters {
        Parameters::Ring { .. } => "drawing.live.ring_hint",
        Parameters::Sector { .. } => "drawing.live.sector_hint",
        Parameters::Spiral { .. } => "drawing.live.spiral_hint",
        Parameters::Gear { .. } => "drawing.live.gear_hint",
        _ => "drawing.live.rosette_hint",
    };
    super::form_controls::note(ui, localization::text(ui.ctx(), hint));
}

#[derive(Clone, Copy)]
enum Rounded {
    Rectangle([f64; 2]),
    Polygon(u16, Option<f64>),
}

/// The rounding switch of a rectangle or polygon and, when on, its radius; a
/// rectangle also shows the plan of its corners. `column` is the label column
/// shared with the rows above.
fn corner_controls(
    ui: &mut egui::Ui,
    parameters: &mut Parameters,
    memory: &mut Option<(f64, [bool; 4])>,
    edits: &mut FieldEdits,
    column: f32,
) {
    let (shape, mut rounding) = match *parameters {
        Parameters::Rectangle { size } => (Rounded::Rectangle(size), None),
        Parameters::RoundedRectangle {
            size,
            radius,
            corners,
        } => (Rounded::Rectangle(size), Some((radius, corners))),
        Parameters::Polygon { sides, side_length } => (Rounded::Polygon(sides, side_length), None),
        Parameters::RoundedPolygon {
            sides,
            side_length,
            radius,
        } => (
            Rounded::Polygon(sides, side_length),
            Some((radius, memory.map_or([true; 4], |(_, corners)| corners))),
        ),
        _ => return,
    };
    let mut enabled = rounding.is_some();
    ui.add_space(10.);
    let switch = ui.checkbox(
        &mut enabled,
        localization::text(ui.ctx(), "drawing.live.round_corners"),
    );
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(egui::Id::new("live-shape-round-corners"), switch.rect);
    });
    if switch.changed() {
        edits.changed = true;
        rounding = enabled.then(|| {
            // Start from the last choice, no larger than this shape admits.
            let corners = memory.map_or([true; 4], |(_, corners)| corners);
            let (start, fits) = match shape {
                Rounded::Rectangle(size) => (
                    size[0].min(size[1]) * 0.2,
                    crate::commands::live_shapes::max_corner_radius(size, corners),
                ),
                Rounded::Polygon(sides, side) => (
                    side.map_or(1., |side| side * 0.2),
                    side.map_or(f64::INFINITY, |side| {
                        crate::commands::live_shapes::max_polygon_corner_radius(sides, side)
                    }),
                ),
            };
            (
                memory.map_or(start, |(radius, _)| radius).min(fits),
                corners,
            )
        });
    }
    if let Rounded::Rectangle(size) = shape {
        let half = size[0].min(size[1]) * 0.5;
        let mut capsule =
            rounding.is_some_and(|(radius, corners)| is_capsule(size, radius, corners));
        ui.add_space(6.);
        let switch = ui.checkbox(
            &mut capsule,
            localization::text(ui.ctx(), "drawing.live.capsule"),
        );
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new("live-shape-capsule"), switch.rect);
        });
        if switch.changed() {
            edits.changed = true;
            rounding = Some(if capsule {
                (half, [true; 4])
            } else {
                // Back to an ordinary rounding: the last radius that is not the capsule's.
                let corners = memory.map_or([true; 4], |(_, corners)| corners);
                let radius = memory
                    .map(|(radius, _)| radius)
                    .filter(|radius| *radius < half)
                    .unwrap_or(half * 0.4);
                (radius, corners)
            });
        }
    }
    if let Some((radius, corners)) = &mut rounding {
        ui.add_space(10.);
        egui::Grid::new("live-shape-rounding")
            .num_columns(2)
            .min_col_width(column)
            .spacing([12., 10.])
            .show(ui, |ui| {
                ui.label(localization::text(ui.ctx(), "drawing.live.corner_radius"));
                let response = super::form_controls::numeric_field(
                    ui,
                    super::numeric_stepper::DragValue::new(radius)
                        .update_while_editing(false)
                        .clamp_existing_to_range(false)
                        .preserve_unedited_value()
                        .speed(0.1)
                        .range(0.000001..=1_000_000.0),
                    150.,
                );
                edits.include(&response);
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(
                        egui::Id::new(("live-shape-field", "drawing.live.corner_radius")),
                        response.id,
                    )
                });
                ui.end_row();
            });
        ui.add_space(4.);
        let hint = match shape {
            Rounded::Rectangle(_) => {
                if corners::plan(ui, corners) {
                    edits.changed = true;
                }
                "drawing.live.corners_hint"
            }
            Rounded::Polygon(..) => "drawing.live.polygon_corners_hint",
        };
        super::form_controls::note(ui, localization::text(ui.ctx(), hint));
        // A capsule is not a choice of radius: keep the last ordinary one.
        if !matches!(shape, Rounded::Rectangle(size) if is_capsule(size, *radius, *corners)) {
            *memory = Some((*radius, *corners));
        }
    }
    *parameters = match (shape, rounding) {
        (Rounded::Rectangle(size), Some((radius, corners))) => Parameters::RoundedRectangle {
            size,
            radius,
            corners,
        },
        (Rounded::Rectangle(size), None) => Parameters::Rectangle { size },
        (Rounded::Polygon(sides, side_length), Some((radius, _))) => Parameters::RoundedPolygon {
            sides,
            side_length,
            radius,
        },
        (Rounded::Polygon(sides, side_length), None) => Parameters::Polygon { sides, side_length },
    };
}
