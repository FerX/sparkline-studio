use crate::{error::BoxError, partition, types::*};

#[derive(Clone, Debug)]
pub struct Wall {
    pub id: String,
    pub axis: Axis,
    pub position: f64,
    pub low: f64,
    pub high: f64,
}

pub struct EvaluatedLayout {
    #[allow(dead_code)]
    pub x_cells: Vec<(f64, f64)>,
    #[allow(dead_code)]
    pub y_cells: Vec<(f64, f64)>,
    pub walls: Vec<Wall>,
}

/// Manufacturing adapter over the same pure partition evaluator used by the
/// interactive editor. This prevents the UI and generated panels from applying
/// different topology or minimum-compartment rules.
pub fn evaluate(definition: &BoxDefinition) -> Result<EvaluatedLayout, BoxError> {
    let layout = partition::canonical_layout(definition)?;
    partition::evaluate(
        &layout,
        definition.width,
        definition.depth,
        definition.thickness,
    )?;
    let xs: Vec<_> = layout
        .xs
        .iter()
        .map(|value| value * definition.width)
        .collect();
    let ys: Vec<_> = layout
        .ys
        .iter()
        .map(|value| value * definition.depth)
        .collect();
    let x_cells: Vec<(f64, f64)> = std::iter::once(0.0)
        .chain(xs.iter().map(|value| value + definition.thickness / 2.0))
        .zip(
            xs.iter()
                .map(|value| value - definition.thickness / 2.0)
                .chain(std::iter::once(definition.width)),
        )
        .collect();
    let y_cells: Vec<(f64, f64)> = std::iter::once(0.0)
        .chain(ys.iter().map(|value| value + definition.thickness / 2.0))
        .zip(
            ys.iter()
                .map(|value| value - definition.thickness / 2.0)
                .chain(std::iter::once(definition.depth)),
        )
        .collect();
    // Editing sections stop at perpendicular attachments, but manufacturing
    // divider panels remain continuous through a crossing and receive slots.
    let mut walls = Vec::new();
    for x in 1..=xs.len() {
        let mut y = 0;
        while y < y_cells.len() {
            if !layout.vertical[y][x] {
                y += 1;
                continue;
            }
            let start = y;
            while y + 1 < y_cells.len() && layout.vertical[y + 1][x] {
                y += 1;
            }
            walls.push(Wall {
                id: format!("divider/v/{x}/{start}"),
                axis: Axis::X,
                position: xs[x - 1],
                low: y_cells[start].0,
                high: y_cells[y].1,
            });
            y += 1;
        }
    }
    for y in 1..=ys.len() {
        let mut x = 0;
        while x < x_cells.len() {
            if !layout.horizontal[y][x] {
                x += 1;
                continue;
            }
            let start = x;
            while x + 1 < x_cells.len() && layout.horizontal[y][x + 1] {
                x += 1;
            }
            walls.push(Wall {
                id: format!("divider/h/{start}/{y}"),
                axis: Axis::Y,
                position: ys[y - 1],
                low: x_cells[start].0,
                high: x_cells[x].1,
            });
            x += 1;
        }
    }
    Ok(EvaluatedLayout {
        x_cells,
        y_cells,
        walls,
    })
}
