//! The openings of an inset lid, chosen on a plan of the lid.
use eframe::egui::{self, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use sparkline_box_design::{InsetOpening, SlotPlacement};

/// Widest plan; a narrower form shrinks it in proportion.
const WIDEST: f32 = 400.;
const PROPORTION: f32 = 0.58;

/// Openings by the place where the generated plate shows them, in reading
/// order. The plate is cut as seen from above with the front at the bottom
/// (`view_from_above` in the generator), so the opening stored as `Bottom`
/// lands at the top of the sheet and is the one named "top" here.
const PLACES: [(InsetOpening, &str, Place); 5] = [
    (InsetOpening::Bottom, "box.inset.top", Place::Top),
    (InsetOpening::Left, "box.inset.left", Place::Left),
    (InsetOpening::Center, "box.inset.center", Place::Center),
    (InsetOpening::Right, "box.inset.right", Place::Right),
    (InsetOpening::Top, "box.inset.bottom", Place::Bottom),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Top,
    Left,
    Center,
    Right,
    Bottom,
}

/// The drawn shape inside `plan`: a schematic, not to the entered sizes.
fn shape(plan: Rect, place: Place) -> Rect {
    let (w, h) = (plan.width(), plan.height());
    let flat = Vec2::new(w * 0.3, h * 0.13);
    let upright = Vec2::new(flat.y, h * 0.5);
    let edge = h * 0.15;
    let middle = plan.center();
    let (center, size) = match place {
        Place::Top => (Pos2::new(middle.x, plan.top() + edge), flat),
        Place::Bottom => (Pos2::new(middle.x, plan.bottom() - edge), flat),
        Place::Left => (Pos2::new(plan.left() + edge, middle.y), upright),
        Place::Right => (Pos2::new(plan.right() - edge, middle.y), upright),
        Place::Center => (middle, Vec2::splat(h * 0.3)),
    };
    Rect::from_center_size(center, size)
}

/// A slot cut on the edge: the drawn shape moved against its side of the plan.
fn notch(plan: Rect, place: Place) -> Rect {
    let drawn = shape(plan, place);
    let gap = match place {
        Place::Top => Vec2::new(0., plan.top() - drawn.top()),
        Place::Bottom => Vec2::new(0., plan.bottom() - drawn.bottom()),
        Place::Left => Vec2::new(plan.left() - drawn.left(), 0.),
        Place::Right => Vec2::new(plan.right() - drawn.right(), 0.),
        Place::Center => Vec2::ZERO,
    };
    drawn.translate(gap)
}

/// Corners of a notch: square on the open side, rounded inside the lid.
fn mouth(rect: Rect, place: Place) -> CornerRadius {
    let radius = (rect.width().min(rect.height()) * 0.8) as u8;
    let mut corners = CornerRadius::same(radius);
    match place {
        Place::Top => (corners.nw, corners.ne) = (0, 0),
        Place::Bottom => (corners.sw, corners.se) = (0, 0),
        Place::Left => (corners.nw, corners.sw) = (0, 0),
        Place::Right => (corners.ne, corners.se) = (0, 0),
        Place::Center => {}
    }
    corners
}

/// Outline of a notch from one side of its mouth to the other.
fn notch_outline(rect: Rect, place: Place) -> Vec<Pos2> {
    let radius = f32::from(match place {
        Place::Top => mouth(rect, place).sw,
        Place::Bottom | Place::Left => mouth(rect, place).ne,
        _ => mouth(rect, place).nw,
    });
    // Author the top notch, then mirror or transpose it onto the other sides.
    let upright = matches!(place, Place::Left | Place::Right);
    let (along, deep) = if upright {
        (rect.height(), rect.width())
    } else {
        (rect.width(), rect.height())
    };
    let mut points = vec![(0., 0.)];
    for (center, from) in [(radius, 2.), (along - radius, 1.)] {
        points.extend((0..=8).map(|step| {
            let angle = (from - step as f32 / 8.) * std::f32::consts::FRAC_PI_2;
            (
                center + radius * angle.cos(),
                deep - radius + radius * angle.sin(),
            )
        }));
    }
    points.push((along, 0.));
    points
        .into_iter()
        .map(|(a, d)| match place {
            Place::Left => Pos2::new(rect.left() + d, rect.top() + a),
            Place::Right => Pos2::new(rect.right() - d, rect.top() + a),
            Place::Bottom => Pos2::new(rect.left() + a, rect.bottom() - d),
            _ => Pos2::new(rect.left() + a, rect.top() + d),
        })
        .collect()
}

/// Draw the lid and toggle the opening pressed. Returns true on a change.
pub(super) fn show(ui: &mut Ui, openings: &mut Vec<InsetOpening>, slots: SlotPlacement) -> bool {
    let width = ui.available_width().clamp(1., WIDEST);
    let (row, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), width * PROPORTION),
        Sense::hover(),
    );
    let plan = Rect::from_center_size(row.center(), Vec2::new(width, row.height()));
    let visuals = ui.visuals().clone();
    let accent = super::icons::semantic_color(visuals.dark_mode, super::ui::TOOL_BLUE);
    let quiet = visuals.weak_text_color();
    ui.painter().rect(
        plan,
        CornerRadius::same(4),
        super::form_controls::field_fill(ui),
        Stroke::new(1.5, quiet),
        StrokeKind::Inside,
    );
    let mut changed = false;
    for (opening, key, place) in PLACES {
        let open = slots == SlotPlacement::Edge && place != Place::Center;
        let drawn = if open {
            notch(plan, place)
        } else {
            shape(plan, place)
        };
        // Narrow slots keep a comfortable pointer target.
        let target = Rect::from_center_size(drawn.center(), drawn.size().max(Vec2::splat(24.)));
        let name = super::localization::text(ui.ctx(), key);
        let response = ui.interact(target, ui.id().with(("lid-opening", key)), Sense::click());
        let mut active = openings.contains(&opening);
        if response.clicked() {
            if active {
                openings.retain(|value| *value != opening);
            } else {
                openings.push(opening);
            }
            active = !active;
            changed = true;
        }
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), active, &name)
        });
        let lit = response.hovered() || response.has_focus();
        let radius = drawn.width().min(drawn.height()) / 2.;
        let corners = if open {
            mouth(drawn, place)
        } else {
            CornerRadius::same(radius as u8)
        };
        let outline = if open {
            notch_outline(drawn, place)
        } else {
            capsule(drawn)
        };
        if active {
            ui.painter().rect_filled(drawn, corners, accent);
            if lit {
                ui.painter().add(egui::Shape::line(
                    outline,
                    Stroke::new(2., visuals.strong_text_color()),
                ));
            }
        } else {
            if lit {
                ui.painter()
                    .rect_filled(drawn, corners, accent.gamma_multiply(0.25));
            }
            ui.painter().extend(egui::Shape::dashed_line(
                &outline,
                Stroke::new(1.2, if lit { accent } else { quiet }),
                4.,
                3.,
            ));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                target.expand(3.),
                CornerRadius::same(4),
                super::form_controls::focus_stroke(ui),
                StrokeKind::Outside,
            );
        }
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new(("lid-opening", key)), target);
        });
        response.on_hover_text(name);
    }
    changed
}

/// Closed outline of a rectangle with fully rounded short ends.
fn capsule(rect: Rect) -> Vec<Pos2> {
    let radius = rect.width().min(rect.height()) / 2.;
    let inner = rect.shrink(radius);
    // Corner centers clockwise on screen, each with its starting angle.
    let corners = [
        (inner.right_bottom(), 0.),
        (inner.left_bottom(), 1.),
        (inner.left_top(), 2.),
        (inner.right_top(), 3.),
    ];
    let mut points: Vec<_> = corners
        .into_iter()
        .flat_map(|(center, quarter)| {
            (0..=8).map(move |step| {
                let angle = (quarter + step as f32 / 8.) * std::f32::consts::FRAC_PI_2;
                center + radius * Vec2::angled(angle)
            })
        })
        .collect();
    points.push(points[0]);
    points
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparkline_box_design::{
        generate, BoxDefinition, CancellationToken, Contour, GenerateRequest, PanelRole, SCHEMA_V1,
    };

    #[test]
    fn a_drawn_notch_touches_only_its_own_side() {
        let plan = Rect::from_min_size(Pos2::ZERO, Vec2::new(400., 232.));
        for (_, _, place) in PLACES {
            if place == Place::Center {
                continue;
            }
            let rect = notch(plan, place);
            let touching = [
                (rect.top() - plan.top()).abs() < 0.01,
                (rect.bottom() - plan.bottom()).abs() < 0.01,
                (rect.left() - plan.left()).abs() < 0.01,
                (rect.right() - plan.right()).abs() < 0.01,
            ];
            let expected =
                [Place::Top, Place::Bottom, Place::Left, Place::Right].map(|side| side == place);
            assert_eq!(touching, expected, "{place:?}");
            let outline = notch_outline(rect, place);
            assert!(
                outline
                    .iter()
                    .all(|point| rect.expand(0.01).contains(*point)),
                "{place:?}"
            );
        }
    }

    #[test]
    fn each_drawn_place_is_where_the_generated_plate_has_its_opening() {
        for (opening, _, place) in PLACES {
            let definition: BoxDefinition = serde_json::from_value(serde_json::json!({
                "width": 200.0, "depth": 120.0, "height": 60.0, "thickness": 3.0,
                "columns": 2, "rows": 2, "divider_height": 50.0, "lid_style": "inset"
            }))
            .unwrap();
            let mut definition = definition;
            definition.inset_openings = vec![opening];
            let proposal = generate(
                &GenerateRequest {
                    schema: SCHEMA_V1,
                    operation_id: "openings".into(),
                    document_id: "openings".into(),
                    document_revision: 1,
                    generation: 1,
                    definition,
                },
                &CancellationToken::new(),
            )
            .unwrap();
            let plate = proposal
                .panels
                .iter()
                .find(|panel| panel.role == PanelRole::LidTop)
                .unwrap();
            let center = match &plate.holes[..] {
                [Contour::Circle { center, .. }] => (center.x, center.y),
                [Contour::Capsule { start, end, .. }] => {
                    ((start.x + end.x) / 2., (start.y + end.y) / 2.)
                }
                other => panic!("unexpected openings {other:?}"),
            };
            let middle = (
                (plate.bounds.min_x + plate.bounds.max_x) / 2.,
                (plate.bounds.min_y + plate.bounds.max_y) / 2.,
            );
            // Sheet coordinates: x to the right, y downwards.
            let side = |value: f64| {
                if value.abs() < 1e-6 {
                    0
                } else {
                    value.signum() as i8
                }
            };
            let found = match (side(center.0 - middle.0), side(center.1 - middle.1)) {
                (0, 0) => Place::Center,
                (0, -1) => Place::Top,
                (0, 1) => Place::Bottom,
                (-1, 0) => Place::Left,
                (1, 0) => Place::Right,
                other => panic!("opening off axis {other:?}"),
            };
            assert_eq!(found, place, "{opening:?}");
        }
    }
}
