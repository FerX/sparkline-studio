//! Bounded literal TSV draft patches. No document or generation authority.
use crate::variable_text::{parse_rows, Dataset, Row, MAX_CELL_SCALARS, MAX_ROWS};

const MAX_PASTE_BYTES: usize = 256 * 1024;

pub(super) fn paste_recorded(
    dataset: &mut Dataset,
    row: usize,
    column: usize,
    text: &str,
) -> Result<Option<super::data_history::Change>, String> {
    paste_with_ids(dataset, row, column, text, || {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        Ok(format!("row-{:032x}", u128::from_le_bytes(bytes)))
    })
}

fn paste_with_ids(
    dataset: &mut Dataset,
    row: usize,
    column: usize,
    text: &str,
    mut identity: impl FnMut() -> Result<String, String>,
) -> Result<Option<super::data_history::Change>, String> {
    if text.len() > MAX_PASTE_BYTES {
        return Err("Paste exceeds 256 KiB. Use CSV/TSV import for larger data.".into());
    }
    let rectangle = parse_rows(text, '\t').map_err(|error| error.to_string())?;
    if rectangle.is_empty() {
        return Ok(None);
    }
    let end = row
        .checked_add(rectangle.len())
        .filter(|end| *end <= MAX_ROWS)
        .ok_or("Pasted rows exceed the data table limit.")?;
    let columns = dataset.fields.len() + usize::from(dataset.quantities);
    for cells in &rectangle {
        if cells.is_empty()
            || column
                .checked_add(cells.len())
                .is_none_or(|end| end > columns)
        {
            return Err("Pasted columns exceed the table. Import with a header or choose a narrower rectangle.".into());
        }
        if cells
            .iter()
            .any(|cell| cell.chars().count() > MAX_CELL_SCALARS)
        {
            return Err("A pasted cell exceeds 16384 characters.".into());
        }
    }
    // Generate every new identity before touching existing cells. Failures are atomic.
    let growth = end.saturating_sub(dataset.rows.len());
    if growth.saturating_mul(dataset.fields.len()) > 65_536 {
        return Err("Paste would add more than 65536 cells. Use CSV/TSV import.".into());
    }
    let mut rows = Vec::with_capacity(growth);
    let mut ids = if growth > 0 {
        dataset
            .rows
            .iter()
            .map(|row| row.id.clone())
            .collect::<std::collections::HashSet<_>>()
    } else {
        std::collections::HashSet::new()
    };
    for _ in dataset.rows.len()..end {
        let id = identity()?;
        if id.is_empty() || !ids.insert(id.clone()) {
            return Err("Could not create a unique row identity. Paste was not applied.".into());
        }
        rows.push(Row {
            id,
            values: vec![String::new(); dataset.fields.len()],
            included: true,
            quantity: "1".into(),
        });
    }
    let old_rows = dataset.rows.len();
    let mut old = Vec::new();
    dataset.rows.extend(rows);
    for (row_offset, cells) in rectangle.into_iter().enumerate() {
        let target = &mut dataset.rows[row + row_offset];
        for (offset, value) in cells.into_iter().enumerate() {
            let column = column + offset;
            let cell = if column == dataset.fields.len() {
                &mut target.quantity
            } else {
                &mut target.values[column]
            };
            if *cell != value {
                let previous = std::mem::replace(cell, value);
                if row + row_offset < old_rows {
                    old.push((row + row_offset, column, previous));
                }
            }
        }
    }
    Ok((!old.is_empty() || dataset.rows.len() != old_rows)
        .then_some(super::data_history::Change::Cells { old, old_rows }))
}

#[cfg(test)]
fn paste(dataset: &mut Dataset, row: usize, column: usize, text: &str) -> Result<bool, String> {
    paste_recorded(dataset, row, column, text).map(|change| change.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variable_text::parse_delimited;

    #[test]
    fn rectangle_preserves_literals_metadata_and_existing_identity() {
        let mut data = parse_delimited("Name\tCode\nAnna\t01\nLuca\t02", '\t').unwrap();
        data.quantities = true;
        data.rows[1].included = false;
        data.rows[1].quantity = "007".into();
        let before = data.clone();
        assert!(paste(&mut data, 0, 0, "\"Caffè\nGià\"\t0007\nÉ\t0008\nZ\t0009").unwrap());
        assert_eq!(data.rows.len(), 3);
        assert_eq!(data.rows[0].values, ["Caffè\nGià", "0007"]);
        assert_eq!(data.rows[0].id, before.rows[0].id);
        assert!(!data.rows[1].included);
        assert_eq!(data.rows[1].quantity, "007");
        assert_eq!(data.rows[2].quantity, "1");
        assert_ne!(data.rows[2].id, data.rows[1].id);
        data.validate().unwrap();
    }

    #[test]
    fn paste_into_trailing_row_grows_and_undo_restores_exact_dataset() {
        let mut data = parse_delimited("Name\tRole\nAnna\tOffice", '\t').unwrap();
        let before = data.clone();
        let change = paste_recorded(&mut data, 1, 0, "0007\t\n\t\nLuca\tLab")
            .unwrap()
            .unwrap();
        assert_eq!(data.rows.len(), 4);
        assert_eq!(data.expand().unwrap().len(), 3);
        change.reverse(&mut data);
        assert_eq!(data, before);
    }

    #[test]
    fn quantity_column_and_quoted_tabs_are_literal() {
        let mut data = parse_delimited("Name\nAnna", '\t').unwrap();
        data.quantities = true;
        assert!(paste(&mut data, 0, 0, "\"A\tB\"\t003").unwrap());
        assert_eq!(data.rows[0].values, ["A\tB"]);
        assert_eq!(data.rows[0].quantity, "003");
        assert!(!paste(&mut data, 0, 1, "003").unwrap());
    }

    #[test]
    fn malformed_oversized_excess_columns_and_identity_failure_are_atomic() {
        let original = parse_delimited("Name\nAnna", '\t').unwrap();
        for invalid in [
            "A\nB\tC".to_owned(),
            "\"unterminated".into(),
            "A".repeat(MAX_PASTE_BYTES + 1),
            "X".repeat(MAX_CELL_SCALARS + 1),
        ] {
            let mut data = original.clone();
            assert!(paste(&mut data, 0, 0, &invalid).is_err());
            assert_eq!(data, original);
        }
        for failure in [false, true] {
            let mut data = original.clone();
            assert!(paste_with_ids(&mut data, 0, 0, "changed\nnew", || {
                if failure {
                    Err("entropy unavailable".into())
                } else {
                    Ok("row-1".into())
                }
            })
            .is_err());
            assert_eq!(data, original);
        }
        let mut data = original.clone();
        assert!(paste(&mut data, usize::MAX, 0, "A").is_err());
        assert_eq!(data, original);
    }

    #[test]
    fn large_rectangle_updates_existing_rows_without_replacing_identity_or_metadata() {
        let mut text = String::from("Name\tCode\n");
        let mut paste_text = String::new();
        for index in 0..10_000 {
            text.push_str(&format!("Old {index}\t000{index}\n"));
            paste_text.push_str(&format!("Caffè {index}\n"));
        }
        let mut data = parse_delimited(&text, '\t').unwrap();
        data.rows[9_999].included = false;
        let before = data.clone();
        let start = std::time::Instant::now();
        assert!(paste(&mut data, 0, 0, &paste_text).unwrap());
        let elapsed = start.elapsed();
        for (index, (row, old)) in data.rows.iter().zip(before.rows.iter()).enumerate() {
            assert_eq!(row.id, old.id);
            assert_eq!(row.included, old.included);
            assert_eq!(row.quantity, old.quantity);
            assert_eq!(row.values[1], old.values[1]);
            assert_eq!(row.values[0], format!("Caffè {index}"));
        }
        eprintln!("literal paste: 10000 existing rows, {:.3} ms, {} input bytes, no whole-dataset clone in patch", elapsed.as_secs_f64() * 1000., paste_text.len());
    }
}
