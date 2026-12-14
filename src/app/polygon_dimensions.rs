//! Physical regular-polygon dimensions, shared by creation and retained editing.
use super::numeric_stepper::FieldEdits;
use crate::egui;
use crate::{
    drawing::{DrawingKind, DrawingSession},
    placement::AffinePlacement,
};
use kurbo::Point;

fn scale(pose: Option<AffinePlacement>) -> Option<f64> {
    let [a, b, c, d, _, _] = pose.unwrap_or_default().matrix;
    let x = a.hypot(b);
    let y = c.hypot(d);
    let epsilon = 128. * f64::EPSILON;
    (x.is_finite()
        && y.is_finite()
        && x > 0.
        && y > 0.
        && (x - y).abs() <= epsilon * x.max(y)
        && ((a / x) * (c / y) + (b / x) * (d / y)).abs() <= epsilon)
        .then_some(x)
}

pub(super) fn length(session: &DrawingSession, pose: Option<AffinePlacement>) -> Option<f64> {
    let DrawingKind::RegularPolygon { sides } = session.kind() else {
        return None;
    };
    let a = session.source_point(0)?;
    let b = session.source_point(1)?;
    let length = (b[0] - a[0]).hypot(b[1] - a[1])
        * scale(pose)?
        * (2. * (std::f64::consts::PI / f64::from(sides)).sin());
    (length.is_finite() && length > 0.).then_some(length)
}

pub(super) fn update(
    session: &mut DrawingSession,
    sides: u16,
    edge: f64,
    pose: Option<AffinePlacement>,
) -> Result<(), String> {
    let old = length(session, pose)
        .ok_or("A common physical side length requires an undistorted polygon")?;
    if !edge.is_finite() || edge <= 0. {
        return Err("Side length must be finite and positive".into());
    }
    if session.kind() == (DrawingKind::RegularPolygon { sides }) && edge == old {
        return Ok(());
    }
    let mut draft = session.clone();
    draft
        .set_kind_preserving_source(DrawingKind::RegularPolygon { sides })
        .map_err(|e| e.to_string())?;
    let a = session.source_point(0).unwrap();
    let b = session.source_point(1).unwrap();
    let center = Point::new(a[0], a[1]);
    let vector = Point::new(b[0], b[1]) - center;
    let radius =
        edge / scale(pose).unwrap() / (2. * (std::f64::consts::PI / f64::from(sides)).sin());
    let endpoint = center + vector * (radius / vector.hypot());
    draft
        .set_source_point(1, [endpoint.x, endpoint.y])
        .map_err(|e| e.to_string())?;
    draft
        .preview()
        .map_err(|e| e.to_string())?
        .ok_or("Polygon preview is incomplete")?;
    *session = draft;
    Ok(())
}

pub(super) fn rows(
    ui: &mut egui::Ui,
    sides: &mut u16,
    edge: Option<&mut f64>,
    unavailable: &str,
) -> FieldEdits {
    let mut edits = FieldEdits::default();
    let ctx = ui.ctx().clone();
    ui.label(super::localization::text(&ctx, "journey.drawing.sides"));
    let mut count = u32::from(*sides);
    let response = super::form_controls::numeric_field(
        ui,
        super::numeric_stepper::DragValue::new(&mut count)
            .range(3..=1024)
            .update_while_editing(false)
            .preserve_unedited_value(),
        150.,
    );
    *sides = count as u16;
    #[cfg(test)]
    mark_field(ui, "sides", &response);
    edits.include(&response);
    ui.end_row();
    ui.label(super::localization::text(&ctx, "drawing.live.side_length"));
    if let Some(edge) = edge {
        let response = super::form_controls::numeric_field(
            ui,
            super::numeric_stepper::DragValue::new(edge)
                .speed(0.1)
                .update_while_editing(false)
                .preserve_unedited_value(),
            150.,
        );
        #[cfg(test)]
        mark_field(ui, "length", &response);
        edits.include(&response);
    } else {
        ui.label(super::localization::text(&ctx, unavailable));
    }
    ui.end_row();
    edits
}

#[cfg(test)]
fn mark_field(ui: &mut egui::Ui, name: &str, response: &egui::Response) {
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("polygon-dimension-field", name)),
            response.id,
        )
    });
}

#[cfg(test)]
mod tests;
