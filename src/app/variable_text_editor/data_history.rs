//! Bounded inverse data commands, separate from document and widget history.
use crate::variable_text::{Dataset, Row};
use std::collections::VecDeque;

const MAX_ACTIONS: usize = 20;
const MAX_BYTES: usize = 32 * 1024 * 1024;

pub(super) enum Change {
    ReplacedData(Box<Dataset>),
    Cell {
        row: usize,
        column: usize,
        value: String,
    },
    Cells {
        old: Vec<(usize, usize, String)>,
        old_rows: usize,
    },
    ListColumn {
        old: Vec<(usize, usize, String)>,
        old_rows: usize,
        removed: Vec<Row>,
    },
    Included {
        row: usize,
        value: bool,
    },
    Quantities(bool),
    AddedRow {
        index: usize,
    },
    RemovedRow {
        index: usize,
        row: Row,
    },
    AddedField,
    RenamedField {
        index: usize,
        label: String,
    },
}

impl Change {
    fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + match self {
                Self::ReplacedData(data) => {
                    data.fields.capacity() * std::mem::size_of::<crate::variable_text::Field>()
                        + data
                            .fields
                            .iter()
                            .map(|field| field.id.capacity() + field.label.capacity())
                            .sum::<usize>()
                        + data.rows.capacity() * std::mem::size_of::<Row>()
                        + data
                            .rows
                            .iter()
                            .map(|row| {
                                row.id.capacity()
                                    + row.quantity.capacity()
                                    + row.values.capacity() * std::mem::size_of::<String>()
                                    + row.values.iter().map(String::capacity).sum::<usize>()
                            })
                            .sum::<usize>()
                }
                Self::ListColumn { old, removed, .. } => {
                    old.capacity() * std::mem::size_of::<(usize, usize, String)>()
                        + old
                            .iter()
                            .map(|(_, _, value)| value.capacity())
                            .sum::<usize>()
                        + removed.capacity() * std::mem::size_of::<Row>()
                        + removed
                            .iter()
                            .map(|row| {
                                row.id.capacity()
                                    + row.quantity.capacity()
                                    + row.values.capacity() * std::mem::size_of::<String>()
                                    + row.values.iter().map(String::capacity).sum::<usize>()
                            })
                            .sum::<usize>()
                }
                Self::Cell { value, .. } => value.capacity(),
                Self::Cells { old, .. } => {
                    old.capacity() * std::mem::size_of::<(usize, usize, String)>()
                        + old
                            .iter()
                            .map(|(_, _, value)| value.capacity())
                            .sum::<usize>()
                }
                Self::RemovedRow { row, .. } => {
                    row.id.capacity()
                        + row.quantity.capacity()
                        + row.values.capacity() * std::mem::size_of::<String>()
                        + row.values.iter().map(String::capacity).sum::<usize>()
                }
                Self::RenamedField { label, .. } => label.capacity(),
                _ => 0,
            }
    }
    pub(super) fn reverse(self, data: &mut Dataset) {
        match self {
            Self::ReplacedData(old) => *data = *old,
            Self::Cell { row, column, value } => {
                if column == data.fields.len() {
                    data.rows[row].quantity = value;
                } else {
                    data.rows[row].values[column] = value;
                }
            }
            Self::Cells { old, old_rows } => {
                data.rows.truncate(old_rows);
                for (row, column, value) in old {
                    if column == data.fields.len() {
                        data.rows[row].quantity = value;
                    } else {
                        data.rows[row].values[column] = value;
                    }
                }
            }
            Self::ListColumn {
                old,
                old_rows,
                removed,
            } => {
                data.rows.truncate(old_rows);
                data.rows.extend(removed);
                for (row, column, value) in old {
                    data.rows[row].values[column] = value;
                }
            }
            Self::Included { row, value } => data.rows[row].included = value,
            Self::Quantities(value) => data.quantities = value,
            Self::AddedRow { index } => {
                data.rows.remove(index);
            }
            Self::RemovedRow { index, row } => data.rows.insert(index, row),
            Self::AddedField => {
                data.fields.pop();
                for row in &mut data.rows {
                    row.values.pop();
                }
            }
            Self::RenamedField { index, label } => data.fields[index].label = label,
        }
    }
}

#[derive(Default)]
pub(super) struct History {
    changes: VecDeque<Change>,
    bytes: usize,
    typing: Option<(usize, usize)>,
}
impl History {
    pub(super) fn available(&self) -> bool {
        !self.changes.is_empty()
    }
    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.changes.clear();
        self.bytes = 0;
        self.typing = None;
    }
    pub(super) fn continue_typing(&mut self, row: usize, column: usize) {
        self.typing = Some((row, column));
    }
    pub(super) fn seal_typing(&mut self) {
        self.typing = None;
    }
    /// An edit is already applied; oversized entries roll it back atomically.
    pub(super) fn record(&mut self, change: Change, data: &mut Dataset) -> Result<(), String> {
        let typing = match &change {
            Change::Cell { row, column, .. } => Some((*row, *column)),
            _ => None,
        };
        if typing.is_some() && typing == self.typing {
            return Ok(());
        }
        let bytes = change.bytes();
        if bytes > MAX_BYTES {
            change.reverse(data);
            return Err(
                "This edit exceeds the 32 MiB draft-undo budget. Data is unchanged.".into(),
            );
        }
        while self.changes.len() >= MAX_ACTIONS || self.bytes + bytes > MAX_BYTES {
            let Some(old) = self.changes.pop_front() else {
                break;
            };
            self.bytes -= old.bytes();
        }
        self.bytes += bytes;
        self.changes.push_back(change);
        self.typing = typing;
        Ok(())
    }
    pub(super) fn undo(&mut self, data: &mut Dataset) -> bool {
        self.typing = None;
        let Some(change) = self.changes.pop_back() else {
            return false;
        };
        self.bytes -= change.bytes();
        change.reverse(data);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variable_text::parse_delimited;

    #[test]
    fn replacement_over_budget_rolls_back_without_losing_previous_history() {
        let mut original = parse_delimited("Name\nCaffè", ',').unwrap();
        let exact = original.clone();
        original.rows[0].values[0].reserve(MAX_BYTES + 1);
        let mut next = parse_delimited("New\n0007", ',').unwrap();
        let mut history = History::default();
        assert!(history
            .record(Change::ReplacedData(Box::new(original)), &mut next)
            .is_err());
        assert_eq!(next, exact);
        assert!(!history.available());
    }

    #[test]
    fn continuous_cell_typing_is_one_action_until_focus_or_command_boundary() {
        let mut data = parse_delimited("Name\nOriginal", '\t').unwrap();
        let mut history = History::default();
        for value in ["N", "Ne", "New"] {
            let original = std::mem::replace(&mut data.rows[0].values[0], value.into());
            history
                .record(
                    Change::Cell {
                        row: 0,
                        column: 0,
                        value: original,
                    },
                    &mut data,
                )
                .unwrap();
        }
        assert_eq!(history.changes.len(), 1);
        history.seal_typing();
        let original = std::mem::replace(&mut data.rows[0].values[0], "Next".into());
        history
            .record(
                Change::Cell {
                    row: 0,
                    column: 0,
                    value: original,
                },
                &mut data,
            )
            .unwrap();
        assert!(history.undo(&mut data));
        assert_eq!(data.rows[0].values[0], "New");
        assert!(history.undo(&mut data));
        assert_eq!(data.rows[0].values[0], "Original");
    }

    #[test]
    fn rectangular_paste_is_one_undo_and_removes_only_its_new_rows() {
        let mut data = parse_delimited("Name\nCaffè", '\t').unwrap();
        data.rows[0].included = false;
        data.rows[0].quantity = "003".into();
        let original = data.clone();
        let mut history = History::default();
        let inverse = super::super::table_paste::paste_recorded(&mut data, 0, 0, "0007\nGià\nNew")
            .unwrap()
            .unwrap();
        assert_eq!(data.rows.len(), 3);
        history.record(inverse, &mut data).unwrap();
        assert!(history.undo(&mut data));
        assert_eq!(data, original);
    }

    #[test]
    fn journal_reverses_cells_metadata_rows_and_fields_exactly() {
        let mut data = parse_delimited("Name\nCaffè", '\t').unwrap();
        let original = data.clone();
        let mut history = History::default();
        let old = std::mem::replace(&mut data.rows[0].values[0], "0007".into());
        history
            .record(
                Change::Cells {
                    old: vec![(0, 0, old)],
                    old_rows: 1,
                },
                &mut data,
            )
            .unwrap();
        data.rows[0].included = false;
        history
            .record(
                Change::Included {
                    row: 0,
                    value: true,
                },
                &mut data,
            )
            .unwrap();
        data.quantities = true;
        history
            .record(Change::Quantities(false), &mut data)
            .unwrap();
        data.fields.push(crate::variable_text::Field {
            id: "stable-new".into(),
            label: "Code".into(),
        });
        data.rows[0].values.push(String::new());
        history.record(Change::AddedField, &mut data).unwrap();
        data.fields[1].label = "Codice".into();
        history
            .record(
                Change::RenamedField {
                    index: 1,
                    label: "Code".into(),
                },
                &mut data,
            )
            .unwrap();
        let row = data.rows.remove(0);
        history
            .record(Change::RemovedRow { index: 0, row }, &mut data)
            .unwrap();
        for _ in 0..6 {
            assert!(history.undo(&mut data));
        }
        assert_eq!(data, original);
        assert!(!history.available());
        assert!(!history.undo(&mut data));
    }

    #[test]
    fn history_is_count_and_payload_bounded_and_oversized_edit_is_restored() {
        let mut data = parse_delimited("Name\nA", '\t').unwrap();
        let mut history = History::default();
        for index in 0..30 {
            let old = std::mem::replace(&mut data.rows[0].values[0], index.to_string());
            history
                .record(
                    Change::Cells {
                        old: vec![(0, 0, old)],
                        old_rows: 1,
                    },
                    &mut data,
                )
                .unwrap();
        }
        assert_eq!(history.changes.len(), 20);
        assert!(history.bytes <= MAX_BYTES);
        let mut oversized = String::with_capacity(MAX_BYTES + 1);
        oversized.push('X');
        data.rows[0].values[0] = "new".into();
        assert!(history
            .record(
                Change::Cells {
                    old: vec![(0, 0, oversized)],
                    old_rows: 1
                },
                &mut data
            )
            .is_err());
        assert_eq!(data.rows[0].values[0], "X");
        assert_eq!(history.changes.len(), 20);
        history.clear();
        assert!(!history.available());
        assert_eq!(history.bytes, 0);
    }
}
