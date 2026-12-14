//! Native list/sequence column edits on immutable dataset snapshots.
use super::Dataset;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColumnInput {
    pub field_id: String,
    pub values: Values,
}

#[derive(Clone, Debug, serde::Deserialize, PartialEq, serde::Serialize)]
#[serde(
    tag = "kind",
    content = "settings",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Values {
    List(String),
    Sequence {
        start: i64,
        step: i64,
        count: usize,
        digits: usize,
        prefix: String,
        suffix: String,
    },
}
pub(crate) enum Inverse {
    Cells {
        old: Vec<(usize, usize, String)>,
        old_rows: usize,
    },
    ListColumn {
        old: Vec<(usize, usize, String)>,
        old_rows: usize,
        removed: Vec<super::Row>,
    },
}
pub(crate) struct Prepared {
    pub dataset: Dataset,
    pub inverse: Inverse,
}

pub fn apply(
    mut dataset: Dataset,
    inputs: &[ColumnInput],
    cancel: &AtomicBool,
) -> Result<Dataset, String> {
    dataset.validate().map_err(|e| e.to_string())?;
    for input in inputs {
        dataset = prepare(dataset, &input.field_id, input.values.clone(), cancel)?.dataset;
    }
    if cancel.load(Ordering::Acquire) {
        return Err("Input cancelled".into());
    }
    Ok(dataset)
}

pub(crate) fn prepare(
    mut dataset: Dataset,
    field: &str,
    input: Values,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Input cancelled".to_owned())
        } else {
            Ok(())
        }
    };
    check()?;
    dataset.validate().map_err(|e| e.to_string())?;
    let column = dataset
        .fields
        .iter()
        .position(|f| f.id == field)
        .ok_or("Choose an available input column")?;
    let is_list = matches!(input, Values::List(_));
    let values = match input {
        Values::List(text) => {
            if text.len() > 64 * 1024 * 1024 {
                return Err("List exceeds the 64 MiB input budget".into());
            }
            let mut values = Vec::new();
            for line in text.split_inclusive('\n') {
                check()?;
                if values.len() >= crate::variable_text::MAX_ROWS {
                    return Err("List exceeds the row budget".into());
                }
                let value = if let Some(record) = line.strip_suffix('\n') {
                    record.strip_suffix('\r').unwrap_or(record)
                } else {
                    line
                };
                if value.chars().count() > crate::variable_text::MAX_CELL_SCALARS {
                    return Err("List value exceeds the cell budget".into());
                }
                values.push(value.to_owned());
            }
            if values.is_empty() {
                return Err("Enter at least one list value".into());
            }
            values
        }
        Values::Sequence {
            start,
            step,
            count,
            digits,
            prefix,
            suffix,
        } => {
            check()?;
            crate::variable_text::serial_values_cancel(
                start,
                step,
                count,
                digits,
                (&prefix, &suffix),
                cancel,
            )
            .map_err(|e| e.to_string())?
        }
    };
    let count = values.len();
    let old_rows = dataset.rows.len();
    let mut old = Vec::new();
    for (index, value) in values.into_iter().enumerate() {
        check()?;
        if index == dataset.rows.len() {
            let mut bytes = [0u8; 16];
            getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
            dataset.rows.push(crate::variable_text::Row {
                id: format!("input-{:032x}", u128::from_le_bytes(bytes)),
                values: vec![String::new(); dataset.fields.len()],
                included: true,
                quantity: "1".into(),
            });
        } else {
            old.push((index, column, dataset.rows[index].values[column].clone()));
        }
        dataset.rows[index].values[column] = value;
    }
    check()?;
    let inverse = if is_list {
        let removed = if count < dataset.rows.len() {
            dataset.rows.split_off(count)
        } else {
            Vec::new()
        };
        Inverse::ListColumn {
            old,
            old_rows,
            removed,
        }
    } else {
        Inverse::Cells { old, old_rows }
    };
    dataset.validate().map_err(|e| e.to_string())?;
    Ok(Prepared { dataset, inverse })
}
