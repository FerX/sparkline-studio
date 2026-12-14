//! Cross dividers: two kinds of slotted strip that slide into each other to
//! divide the inside of a box into equal cells. No folds.
//!
//! The strips along the length are slotted from the top edge, those along
//! the width from the bottom edge; each slot is half the height deep.

use crate::error::BoxError;

use super::outline::{BlankBuilder, Frame, Profile};
use super::{
    input, CartonDefinition, CartonPiece, PanelKind, DEFAULT_DIVIDER_CELLS, DIVIDER_CELLS_RANGE,
};

/// Play added to the board thickness in the width of a slot.
const SLOT_PLAY_MM: f64 = 0.3;
/// Play taken off each strip so that it enters the box.
const FIT_PLAY_MM: f64 = 0.5;
/// Least material between two slots.
const LEAST_CELL_MM: f64 = 5.0;

fn cells(definition: &CartonDefinition) -> [u8; 2] {
    definition.cells.unwrap_or(DEFAULT_DIVIDER_CELLS)
}

fn slot_width(definition: &CartonDefinition) -> f64 {
    definition.thickness + SLOT_PLAY_MM
}

pub(super) fn validate(definition: &CartonDefinition) -> Result<(), BoxError> {
    let [along_length, along_width] = cells(definition);
    for count in [along_length, along_width] {
        if !DIVIDER_CELLS_RANGE.contains(&count) {
            return Err(input(
                "cells",
                format!(
                    "must be between {} and {} in each direction",
                    DIVIDER_CELLS_RANGE.start(),
                    DIVIDER_CELLS_RANGE.end()
                ),
            ));
        }
    }
    let slot = slot_width(definition);
    for (side, count) in [
        (definition.length, along_length),
        (definition.width, along_width),
    ] {
        let pitch = (side - FIT_PLAY_MM) / f64::from(count);
        if pitch - slot < LEAST_CELL_MM {
            return Err(input(
                "cells",
                format!("each cell must be at least {LEAST_CELL_MM:.0} mm wide plus the slot"),
            ));
        }
    }
    if definition.height < 10.0 {
        return Err(input("height", "dividers must be at least 10 mm tall"));
    }
    Ok(())
}

/// One strip `length` long and `height` tall with `cells - 1` slots cut
/// from its top edge at the cell boundaries.
fn strip(id: &str, length: f64, height: f64, cells: u8, slot: f64) -> Option<CartonPiece> {
    let depth = height / 2.0;
    let pitch = length / f64::from(cells);
    let mut top = Profile::straight(length);
    for index in 1..cells {
        let middle = pitch * f64::from(index);
        top.line_to(middle - slot / 2.0, 0.0);
        top.line_to(middle - slot / 2.0, -depth);
        top.line_to(middle + slot / 2.0, -depth);
        top.line_to(middle + slot / 2.0, 0.0);
    }
    let mut blank = BlankBuilder::default();
    blank.edge(Frame::new([0.0, 0.0], [1.0, 0.0], [0.0, -1.0]), &top);
    blank.edge(
        Frame::new([length, 0.0], [0.0, 1.0], [1.0, 0.0]),
        &Profile::straight(height),
    );
    blank.edge(
        Frame::new([length, height], [-1.0, 0.0], [0.0, 1.0]),
        &Profile::straight(length),
    );
    blank.edge(
        Frame::new([0.0, height], [0.0, -1.0], [-1.0, 0.0]),
        &Profile::straight(height),
    );
    let point = |x: f64, y: f64| crate::types::Point { x, y };
    blank.panel(PanelKind::Base, point(0.0, 0.0), point(length, height));
    blank.finish(id)
}

/// The strip along the length and the strip along the width. A box of
/// `c` by `r` cells takes `r - 1` of the first and `c - 1` of the second.
pub(super) fn build(definition: &CartonDefinition) -> Result<Vec<CartonPiece>, BoxError> {
    let [along_length, along_width] = cells(definition);
    let slot = slot_width(definition);
    let empty = || BoxError::InvalidGeometry {
        message: "a divider strip is empty".into(),
    };
    Ok(vec![
        strip(
            "long-divider",
            definition.length - FIT_PLAY_MM,
            definition.height,
            along_length,
            slot,
        )
        .ok_or_else(empty)?,
        strip(
            "short-divider",
            definition.width - FIT_PLAY_MM,
            definition.height,
            along_width,
            slot,
        )
        .ok_or_else(empty)?,
    ])
}
