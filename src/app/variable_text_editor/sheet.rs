//! Spreadsheet entry drafts and bounded row promotion; no document mutation.
use super::*;

pub(super) fn ensure_tail(
    data: &Dataset,
    tail: &mut Option<crate::variable_text::Row>,
) -> Result<(), String> {
    if data.rows.len() >= crate::variable_text::MAX_ROWS {
        *tail = None;
        return Ok(());
    }
    if tail
        .as_ref()
        .is_some_and(|row| row.values.len() == data.fields.len())
    {
        return Ok(());
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    let id = format!("sheet-{:032x}", u128::from_le_bytes(bytes));
    if data.rows.iter().any(|row| row.id == id) {
        return Err("Could not allocate a unique spreadsheet row".into());
    }
    *tail = Some(crate::variable_text::Row {
        id,
        values: vec![String::new(); data.fields.len()],
        included: true,
        quantity: "1".into(),
    });
    Ok(())
}

pub(super) fn promote(
    data: &mut Dataset,
    tail: &mut Option<crate::variable_text::Row>,
    history: &mut data_history::History,
    column: usize,
) -> Result<bool, String> {
    if !tail
        .as_ref()
        .is_some_and(|row| row.values.iter().any(|value| !value.is_empty()))
    {
        return Ok(false);
    }
    if data.rows.len() >= crate::variable_text::MAX_ROWS {
        return Err("Spreadsheet row budget exceeded".into());
    }
    let row = tail.take().unwrap();
    let index = data.rows.len();
    data.rows.push(row);
    history.record(data_history::Change::AddedRow { index }, data)?;
    history.continue_typing(index, column);
    Ok(true)
}

#[derive(Clone, Copy)]
pub(super) enum Direction {
    Next,
    Previous,
    Down,
    Up,
}
pub(super) fn next_cell(
    row: usize,
    column: usize,
    columns: usize,
    last_row: usize,
    direction: Direction,
) -> (usize, usize) {
    let columns = columns.max(1);
    match direction {
        Direction::Next if column + 1 < columns => (row, column + 1),
        Direction::Next => (row.saturating_add(1).min(last_row), 0),
        Direction::Previous if column > 0 => (row, column - 1),
        Direction::Previous => (
            row.saturating_sub(1),
            if row == 0 { 0 } else { columns - 1 },
        ),
        Direction::Down => (row.saturating_add(1).min(last_row), column.min(columns - 1)),
        Direction::Up => (row.saturating_sub(1), column.min(columns - 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn untouched_tail_is_not_data_and_promotion_retains_identity_with_exact_undo() {
        let mut data = parse_delimited("Name\tRole\nAnna\tOffice", '\t').unwrap();
        let before = data.clone();
        let mut tail = None;
        ensure_tail(&data, &mut tail).unwrap();
        let id = tail.as_ref().unwrap().id.clone();
        let mut history = data_history::History::default();
        assert!(!promote(&mut data, &mut tail, &mut history, 0).unwrap());
        assert_eq!(data, before);
        tail.as_mut().unwrap().values[0] = "0007".into();
        assert!(promote(&mut data, &mut tail, &mut history, 0).unwrap());
        assert_eq!(data.rows[1].id, id);
        assert_eq!(data.rows[1].values, ["0007", ""]);
        ensure_tail(&data, &mut tail).unwrap();
        assert_ne!(tail.as_ref().unwrap().id, id);
        assert!(history.undo(&mut data));
        assert_eq!(data, before);
    }
    #[test]
    fn spreadsheet_navigation_wraps_and_stops_at_the_unpersisted_tail() {
        assert_eq!(next_cell(0, 1, 2, 3, Direction::Next), (1, 0));
        assert_eq!(next_cell(1, 0, 2, 3, Direction::Previous), (0, 1));
        assert_eq!(next_cell(3, 1, 2, 3, Direction::Down), (3, 1));
        assert_eq!(next_cell(0, 0, 2, 3, Direction::Up), (0, 0));
    }
}
