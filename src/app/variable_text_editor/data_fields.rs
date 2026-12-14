//! Stable-identity field commands; bindings refer to IDs, never labels.
use super::data_history::Change;
use crate::variable_text::{Dataset, Field, MAX_FIELDS};

pub(super) fn edit(
    data: &mut Dataset,
    selected: Option<&str>,
    label: &str,
) -> Result<Option<Change>, String> {
    if label.trim().is_empty() || label.chars().count() > 4096 {
        return Err("A field name must contain 1 to 4096 characters.".into());
    }
    if matches!(label, "_row_id" | "_included" | "_quantity") {
        return Err("This field name is reserved for data metadata.".into());
    }
    if data
        .fields
        .iter()
        .any(|field| field.label == label && Some(field.id.as_str()) != selected)
    {
        return Err("A field with this name already exists.".into());
    }
    if let Some(id) = selected {
        let field = data
            .fields
            .iter()
            .position(|field| field.id == id)
            .ok_or("The selected field is no longer available.")?;
        if data.fields[field].label == label {
            return Ok(None);
        }
        let old = std::mem::replace(&mut data.fields[field].label, label.into());
        return Ok(Some(Change::RenamedField {
            index: field,
            label: old,
        }));
    }
    if data.fields.len() >= MAX_FIELDS {
        return Err(format!(
            "A data table supports at most {MAX_FIELDS} fields."
        ));
    }
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("Could not create field identity: {error}"))?;
    let id = format!("field-{:032x}", u128::from_le_bytes(bytes));
    if data.fields.iter().any(|field| field.id == id) {
        return Err("Could not create a unique field identity. Retry Add field.".into());
    }
    data.fields.push(Field {
        id,
        label: label.into(),
    });
    for row in &mut data.rows {
        row.values.push(String::new());
    }
    Ok(Some(Change::AddedField))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::variable_text::parse_delimited;
    #[test]
    fn add_and_rename_keep_existing_identity_values_and_metadata_and_undo_exactly() {
        let mut data = parse_delimited("Name\nCaffè\n0007", '\t').unwrap();
        data.rows[1].included = false;
        data.rows[0].quantity = "003".into();
        let original = data.clone();
        let id = data.fields[0].id.clone();
        let rename = edit(&mut data, Some(&id), "Nome").unwrap().unwrap();
        assert_eq!(data.fields[0].id, id);
        let add = edit(&mut data, None, "Codice").unwrap().unwrap();
        assert_ne!(data.fields[1].id, id);
        assert_eq!(data.rows[0].values, ["Caffè", ""]);
        assert_eq!(data.rows[0].quantity, "003");
        assert!(!data.rows[1].included);
        add.reverse(&mut data);
        rename.reverse(&mut data);
        assert_eq!(data, original);
    }
    #[test]
    fn duplicate_reserved_blank_and_unknown_field_commands_are_atomic() {
        let original = parse_delimited("Name\tCode\nA\t001", '\t').unwrap();
        for (id, label) in [
            (None, "Name"),
            (None, " "),
            (None, "_quantity"),
            (Some("missing"), "Other"),
            (Some("field-1"), "Code"),
        ] {
            let mut data = original.clone();
            assert!(edit(&mut data, id, label).is_err());
            assert_eq!(data, original);
        }
    }
}
