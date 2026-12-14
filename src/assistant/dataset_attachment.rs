//! Immutable admitted structured data. This module never reads paths or publishes artwork.
use crate::variable_text::{import_data, Dataset};
pub use import_data::{Encoding as DatasetEncoding, FieldMapping as DatasetFieldMapping};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const READ_BYTES: usize = 48 * 1024;
const SEGMENT_SCALARS: usize = 1024;

#[derive(Clone)]
pub struct DatasetAttachment {
    id: String,
    sha256: String,
    display_name: String,
    original_bytes: usize,
    encoding: DatasetEncoding,
    delimiter: char,
    dataset: Arc<Dataset>,
}

/// Read only the attachment set captured for this turn; never discover files by ID.
pub fn capture(
    attachments: &[DatasetAttachment],
    query: &str,
    offset: usize,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    checkpoint(cancel)?;
    if !(1..=100).contains(&limit) {
        return Err("Attachment read requires limit1..100".into());
    }
    if query.is_empty() {
        return page(attachments.len(), offset, limit, cancel, |index| {
            attachments[index].metadata()
        });
    }
    let (id, section) = query
        .split_once(':')
        .ok_or("Use attachment ID followed by a read section")?;
    let mut matching = attachments.iter().filter(|item| item.id() == id);
    let attachment = matching
        .next()
        .ok_or("Unknown or revoked dataset attachment")?;
    if matching.next().is_some() {
        return Err("Duplicate attachment identity".into());
    }
    attachment.read(section, offset, limit, cancel)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Attachment read cancelled".into())
    } else {
        Ok(())
    }
}

fn attachment_identities(
    dataset: &mut Dataset,
    namespace: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let prefix = namespace.strip_prefix("dataset-").unwrap_or(namespace);
    for (index, field) in dataset.fields.iter_mut().enumerate() {
        checkpoint(cancel)?;
        field.id = format!("{prefix}-f{index}");
    }
    for (index, row) in dataset.rows.iter_mut().enumerate() {
        checkpoint(cancel)?;
        row.id = format!("{prefix}-r{index}");
    }
    Ok(())
}

impl DatasetAttachment {
    /// Admit an operator-selected byte snapshot. Name must be a basename, never a path.
    pub fn admit(
        display_name: &str,
        bytes: &[u8],
        encoding: DatasetEncoding,
        delimiter: char,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        checkpoint(cancel)?;
        if display_name.is_empty()
            || display_name.chars().nth(256).is_some()
            || display_name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        {
            return Err(
                "Attachment display name must be a filename without path or control characters"
                    .into(),
            );
        }
        let (_, dataset) = import_data::prepare(bytes, encoding, delimiter, cancel)?;
        Self::from_dataset(
            display_name,
            bytes.len(),
            encoding,
            delimiter,
            dataset,
            cancel,
        )
    }

    pub(crate) fn from_dataset(
        display_name: &str,
        original_bytes: usize,
        encoding: DatasetEncoding,
        delimiter: char,
        mut dataset: Dataset,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        checkpoint(cancel)?;
        if display_name.is_empty()
            || display_name.chars().nth(256).is_some()
            || display_name
                .chars()
                .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        {
            return Err(
                "Attachment display name must be a filename without path or control characters"
                    .into(),
            );
        }
        if original_bytes > 64 * 1024 * 1024 {
            return Err("Import exceeds the 64 MiB file limit".into());
        }
        if !matches!(delimiter, ',' | ';' | '\t') {
            return Err("Unsupported dataset delimiter".into());
        }
        dataset.validate().map_err(|error| error.to_string())?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|error| error.to_string())?;
        let id = format!(
            "dataset-{}",
            random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        checkpoint(cancel)?;
        // Native import allocates random IDs. The detached attachment uses an
        // admission namespace with stable positions so verified restart can restore
        // every field/row address without storing the source cells in history.
        attachment_identities(&mut dataset, "", cancel)?;
        let sha256 = super::recovery::digest(
            &(
                "dataset-admission-v1",
                &dataset,
                encoding.name(),
                delimiter,
                original_bytes,
            ),
            cancel,
        )?;
        attachment_identities(&mut dataset, &id, cancel)?;
        dataset.validate().map_err(|error| error.to_string())?;
        Ok(Self {
            id,
            sha256,
            display_name: display_name.to_owned(),
            original_bytes,
            encoding,
            delimiter,
            dataset: Arc::new(dataset),
        })
    }
    pub(super) fn with_recovery_id(&self, id: &str, cancel: &AtomicBool) -> Result<Self, String> {
        checkpoint(cancel)?;
        let mut rebound = self.clone();
        if self.id != id {
            attachment_identities(Arc::make_mut(&mut rebound.dataset), id, cancel)?;
            rebound.id = id.into();
        }
        Ok(rebound)
    }
    pub(super) fn recovery_digest(&self) -> &str {
        &self.sha256
    }
    pub fn display_name(&self) -> &str {
        &self.display_name
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    /// Immutable worker input, not a model-writable dataset or filesystem authority.
    pub fn dataset(&self) -> &Dataset {
        &self.dataset
    }
    /// Prepare exact replacement data directly from admitted values, with fresh import IDs.
    pub fn replacement(
        &self,
        previous: &Dataset,
        mappings: &[DatasetFieldMapping],
        quantity_column: Option<usize>,
        cancel: &AtomicBool,
    ) -> Result<Dataset, String> {
        checkpoint(cancel)?;
        import_data::mapped_snapshot(previous, &self.dataset, mappings, quantity_column, cancel)
    }
    pub fn metadata(&self) -> Value {
        json!({"id":self.id,"name":self.display_name,"bytes":self.original_bytes,
            "encoding":self.encoding.name(),"delimiter":self.delimiter.to_string(),
            "field_count":self.dataset.fields.len(),"row_count":self.dataset.rows.len(),
            "scope":"Immutable admitted dataset; no filesystem access. Read fields/rows explicitly."})
    }
    /// Queries: fields, rows, field_label:<column>, value:<row>:<column>.
    /// List offsets count records; value/label offsets count 1024-scalar segments.
    pub fn read(
        &self,
        query: &str,
        offset: usize,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Value, String> {
        checkpoint(cancel)?;
        if !(1..=100).contains(&limit) {
            return Err("Attachment read requires limit1..100".into());
        }
        if query == "fields" {
            return page(self.dataset.fields.len(), offset, limit, cancel, |index| {
                let field = &self.dataset.fields[index];
                let truncated = field.label.chars().nth(256).is_some();
                json!({"column":index,"field_id":field.id,"label":field.label.chars().take(256).collect::<String>(),
                    "label_truncated":truncated,"label_query":if truncated{Some(format!("field_label:{index}"))}else{None}})
            });
        }
        if query == "rows" {
            return page(self.dataset.rows.len(), offset, limit, cancel, |index| {
                let row = &self.dataset.rows[index];
                if !inline_values(&row.values) {
                    json!({"row":index,"row_id":row.id,"values":null,"values_inline":false,
                        "column_count":row.values.len(),"value_query_pattern":format!("value:{index}:<column>")})
                } else {
                    json!({"row":index,"row_id":row.id,"values":row.values,"values_inline":true})
                }
            });
        }
        let parts = query.split(':').collect::<Vec<_>>();
        let parse = |text: &str| {
            text.parse::<usize>()
                .map_err(|_| "Invalid attachment index".to_string())
        };
        let value = match parts.as_slice() {
            ["field_label", column] => {
                &self
                    .dataset
                    .fields
                    .get(parse(column)?)
                    .ok_or("Unknown attachment column")?
                    .label
            }
            ["value", row, column] => self
                .dataset
                .rows
                .get(parse(row)?)
                .ok_or("Unknown attachment row")?
                .values
                .get(parse(column)?)
                .ok_or("Unknown attachment column")?,
            _ => return Err("Unknown attachment read query".into()),
        };
        segments(value, offset, limit, cancel)
    }
}

// Stop counting as soon as a row needs lazy cells; never serialize a whole large row
// merely to decide that it cannot fit in one read response.
fn inline_values(values: &[String]) -> bool {
    let mut bytes = 2usize;
    for value in values {
        bytes += 3;
        for character in value.chars() {
            bytes += match character {
                '"' | '\\' | '\n' | '\r' | '\t' | '\u{0008}' | '\u{000c}' => 2,
                '\u{0000}'..='\u{001f}' => 6,
                _ => character.len_utf8(),
            };
            if bytes > 32 * 1024 {
                return false;
            }
        }
    }
    bytes <= 32 * 1024
}

fn page(
    total: usize,
    offset: usize,
    limit: usize,
    cancel: &AtomicBool,
    mut record: impl FnMut(usize) -> Value,
) -> Result<Value, String> {
    let mut items = Vec::new();
    let mut bytes = 256;
    for index in offset..total {
        checkpoint(cancel)?;
        if items.len() == limit {
            break;
        }
        let value = record(index);
        let size = serde_json::to_vec(&value)
            .map_err(|_| "Could not serialize attachment read")?
            .len();
        if bytes + size + 1 > READ_BYTES {
            break;
        }
        bytes += size + 1;
        items.push(value);
    }
    if offset < total && items.is_empty() {
        return Err("Attachment record exceeds read budget".into());
    }
    let next = offset.saturating_add(items.len());
    Ok(
        json!({"items":items,"offset":offset,"total":total,"next_offset":if next<total{Some(next)}else{None}}),
    )
}
fn segments(
    value: &str,
    offset: usize,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    let start = offset
        .checked_mul(SEGMENT_SCALARS)
        .ok_or("Attachment segment offset overflow")?;
    let mut chars = value.chars();
    for index in 0..start {
        if index % SEGMENT_SCALARS == 0 {
            checkpoint(cancel)?;
        }
        if chars.next().is_none() {
            break;
        }
    }
    let mut items = Vec::new();
    let mut bytes = 256;
    let mut more = false;
    for index in offset..offset.saturating_add(limit) {
        checkpoint(cancel)?;
        let text = chars.by_ref().take(SEGMENT_SCALARS).collect::<String>();
        if text.is_empty() {
            break;
        }
        let item = json!({"segment":index,"text":text});
        let size = serde_json::to_vec(&item)
            .map_err(|_| "Could not serialize attachment segment")?
            .len();
        if bytes + size + 1 > READ_BYTES {
            more = true;
            break;
        }
        bytes += size + 1;
        items.push(item);
    }
    if !more {
        more = chars.next().is_some();
    }
    let next = offset.saturating_add(items.len());
    Ok(
        json!({"items":items,"offset":offset,"segment_scalars":SEGMENT_SCALARS,"next_offset":if more{Some(next)}else{None}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn immutable_admission_keeps_literals_and_does_not_inject_cells_into_metadata() {
        let cancel = AtomicBool::new(false);
        // "zq" cannot occur in a hexadecimal identifier, unlike a bare "0007".
        let mut bytes = b"Name;Code\nCaff\xc3\xa8;0007zq\n\"Two\nlines\";0008\n".to_vec();
        let first =
            DatasetAttachment::admit("data.csv", &bytes, DatasetEncoding::Utf8, ';', &cancel)
                .unwrap();
        let second =
            DatasetAttachment::admit("data.csv", &bytes, DatasetEncoding::Utf8, ';', &cancel)
                .unwrap();
        bytes.fill(0);
        assert_ne!(first.id(), second.id());
        assert_eq!(first.dataset().rows[0].values, ["Caffè", "0007zq"]);
        assert!(!first.metadata().to_string().contains("Caffè"));
        assert!(!first.metadata().to_string().contains("0007zq"));
        let value = first.read("rows", 0, 1, &cancel).unwrap();
        assert_eq!(value["items"][0]["values"][1], "0007zq");
        assert_eq!(value["next_offset"], 1);
        assert_eq!(
            first.read("rows", 1, 1, &cancel).unwrap()["items"][0]["values"][0],
            "Two\nlines"
        );
    }
    #[test]
    fn complete_large_cells_and_field_labels_are_readable_without_nonadvancing_pages() {
        let cancel = AtomicBool::new(false);
        let label = "é".repeat(4000);
        let cell = "😀".repeat(16384);
        let text = format!("{label},Code\n{cell},0007\n");
        let file = DatasetAttachment::admit(
            "data.csv",
            text.as_bytes(),
            DatasetEncoding::Utf8,
            ',',
            &cancel,
        )
        .unwrap();
        assert_eq!(
            file.read("rows", 0, 100, &cancel).unwrap()["items"][0]["values_inline"],
            false
        );
        assert_eq!(
            file.read("fields", 0, 100, &cancel).unwrap()["items"][0]["label_truncated"],
            true
        );
        for (query, expected) in [("value:0:0", cell), ("field_label:0", label)] {
            let mut offset = 0;
            let mut result = String::new();
            loop {
                let page = file.read(query, offset, 100, &cancel).unwrap();
                assert!(serde_json::to_vec(&page).unwrap().len() < READ_BYTES + 512);
                for item in page["items"].as_array().unwrap() {
                    result.push_str(item["text"].as_str().unwrap());
                }
                if let Some(next) = page["next_offset"].as_u64() {
                    assert!(next > offset as u64);
                    offset = next as usize;
                } else {
                    break;
                }
            }
            assert_eq!(result, expected);
        }
    }
    #[test]
    fn snapshot_replacement_maps_existing_fields_without_reemitting_literal_data() {
        let cancel = AtomicBool::new(false);
        let snapshot = DatasetAttachment::admit(
            "data.csv",
            b"Name;Code;Quantity\nCaff\xe9;0007;002",
            DatasetEncoding::Windows1252,
            ';',
            &cancel,
        )
        .unwrap();
        let (_, previous) =
            import_data::prepare(b"Code\nold", DatasetEncoding::Utf8, ',', &cancel).unwrap();
        let mappings = [DatasetFieldMapping {
            field_id: previous.fields[0].id.clone(),
            column: 1,
        }];
        let before = snapshot.dataset().clone();
        let result = snapshot
            .replacement(&previous, &mappings, Some(2), &cancel)
            .unwrap();
        assert_eq!(snapshot.dataset(), &before);
        assert_eq!(result.rows[0].values, ["Caffé", "0007", "002"]);
        assert_eq!(result.rows[0].quantity, "002");
        assert_eq!(result.fields[1].id, previous.fields[0].id);
        assert_ne!(result.rows[0].id, before.rows[0].id);
        assert!(result.rows[0].included);
        assert!(snapshot
            .replacement(&previous, &mappings, Some(8), &cancel)
            .is_err());
        assert_eq!(snapshot.dataset(), &before);
    }

    #[test]
    fn catalog_reads_only_admitted_ids_and_never_returns_values_in_listing() {
        let cancel = AtomicBool::new(false);
        // "zq" cannot occur in a hexadecimal identifier, unlike a bare "0007".
        let attachment = DatasetAttachment::admit(
            "data.csv",
            b"Code\n0007zq",
            DatasetEncoding::Utf8,
            ',',
            &cancel,
        )
        .unwrap();
        let query = format!("{}:rows", attachment.id());
        let resources = vec![attachment];
        let listing = capture(&resources, "", 0, 100, &cancel).unwrap();
        assert_eq!(listing["total"], 1);
        assert!(!listing.to_string().contains("0007zq"));
        assert_eq!(
            capture(&resources, &query, 0, 100, &cancel).unwrap()["items"][0]["values"][0],
            "0007zq"
        );
        assert!(capture(&[], &query, 0, 100, &cancel).is_err());
        assert!(capture(&resources, "dataset-forged:rows", 0, 100, &cancel).is_err());
    }

    #[test]
    fn unknown_indices_paths_bad_encoding_and_cancel_do_not_admit_or_read() {
        let cancel = AtomicBool::new(false);
        assert!(DatasetAttachment::admit(
            "/private/data.csv",
            b"A\n1",
            DatasetEncoding::Utf8,
            ',',
            &cancel
        )
        .is_err());
        assert!(DatasetAttachment::admit(
            "data.csv",
            b"A\n\xff",
            DatasetEncoding::Utf8,
            ',',
            &cancel
        )
        .is_err());
        let file =
            DatasetAttachment::admit("data.csv", b"A\n1", DatasetEncoding::Utf8, ',', &cancel)
                .unwrap();
        for query in [
            "value:9:0",
            "value:0:9",
            "field_label:x",
            "/private/data.csv",
        ] {
            assert!(file.read(query, 0, 1, &cancel).is_err());
        }
        cancel.store(true, Ordering::Release);
        assert!(file.read("rows", 0, 1, &cancel).is_err());
        assert!(
            DatasetAttachment::admit("data.csv", b"A\n1", DatasetEncoding::Utf8, ',', &cancel)
                .is_err()
        );
    }
}
