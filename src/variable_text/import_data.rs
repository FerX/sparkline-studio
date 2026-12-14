//! Immutable dataset byte admission shared by native and automation hosts.
//! File access, asynchronous lifecycle and publication remain host responsibilities.
use super::Dataset;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Windows1252,
    Latin1,
}
impl Encoding {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8 / BOM",
            Self::Windows1252 => "Windows-1252",
            Self::Latin1 => "Latin-1",
        }
    }
}
// Suggest from the header only: literal data must not choose a dialect.
// The strict parser remains authoritative; this never repairs malformed input.
pub(crate) fn suggest_delimiter(
    bytes: &[u8],
    fallback: char,
    cancel: &AtomicBool,
) -> Result<char, String> {
    const HEADER_LIMIT: usize = 64 * 1024;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut counts = [0usize; 3];
    let choices = [b',', b';', b'\t'];
    let mut quoted = false;
    let mut index = 0;
    let mut complete = false;
    while index < bytes.len().min(HEADER_LIMIT) {
        if index % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled".into());
        }
        let byte = bytes[index];
        if byte == b'"' {
            if quoted && bytes.get(index + 1) == Some(&b'"') {
                index += 2;
                continue;
            }
            quoted = !quoted;
        } else if !quoted {
            if matches!(byte, b'\r' | b'\n') {
                complete = true;
                break;
            }
            if let Some(slot) = choices.iter().position(|choice| *choice == byte) {
                counts[slot] += 1;
            }
        }
        index += 1;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Import cancelled".into());
    }
    if !complete && (quoted || bytes.len() > HEADER_LIMIT) {
        return Ok(fallback);
    }
    let maximum = counts.iter().copied().max().unwrap_or(0);
    if maximum == 0 || counts.iter().filter(|count| **count == maximum).count() != 1 {
        return Ok(fallback);
    }
    Ok(choices[counts.iter().position(|count| *count == maximum).unwrap()] as char)
}

pub(crate) fn decode(
    bytes: &[u8],
    encoding: Encoding,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Import cancelled".into());
    }
    if encoding == Encoding::Utf8 {
        return std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|e| e.to_string());
    }
    const WINDOWS: [u32; 32] = [
        0x20ac, 0, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039,
        0x152, 0, 0x17d, 0, 0, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc,
        0x2122, 0x161, 0x203a, 0x153, 0, 0x17e, 0x178,
    ];
    let mut text = String::new();
    for (index, &byte) in bytes.iter().enumerate() {
        if index % 1024 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled".into());
        }
        let scalar = if encoding == Encoding::Windows1252 && (0x80..=0x9f).contains(&byte) {
            let value = WINDOWS[(byte - 0x80) as usize];
            if value == 0 {
                return Err(format!(
                    "Undefined Windows-1252 byte at position {}",
                    index + 1
                ));
            }
            value
        } else {
            byte as u32
        };
        text.push(char::from_u32(scalar).expect("standard byte mapping is valid Unicode"));
    }
    Ok(text)
}
pub(crate) fn fresh_identities(data: &mut Dataset, cancel: &AtomicBool) -> Result<(), String> {
    let mut used = std::collections::HashSet::new();
    for id in data
        .fields
        .iter_mut()
        .map(|field| &mut field.id)
        .chain(data.rows.iter_mut().map(|row| &mut row.id))
    {
        if cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled".into());
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
        let candidate = format!(
            "import-{}",
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        if !used.insert(candidate.clone()) {
            return Err("Could not allocate unique imported identities; retry import".into());
        }
        *id = candidate;
    }
    Ok(())
}

/// Decode and parse one immutable byte snapshot, assigning fresh host identities.
/// The caller selects encoding/dialect explicitly after any header suggestion.
pub(crate) fn prepare(
    bytes: &[u8],
    encoding: Encoding,
    delimiter: char,
    cancel: &AtomicBool,
) -> Result<(String, Dataset), String> {
    if bytes.len() > super::MAX_DATA_BYTES {
        return Err("Import exceeds the 64 MiB file limit".into());
    }
    let text = decode(bytes, encoding, cancel)?;
    let mut dataset = super::parse_delimited_cancellable(&text, delimiter, cancel)
        .map_err(|error| error.to_string())?;
    fresh_identities(&mut dataset, cancel)?;
    Ok((text, dataset))
}

#[derive(Clone, Debug, serde::Deserialize, PartialEq, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldMapping {
    pub field_id: String,
    pub column: usize,
}

/// Replace a saved dataset using explicit column identity mapping, never label guesses.
pub(crate) fn mapped_dataset(
    previous: &Dataset,
    text: &str,
    delimiter: char,
    mappings: &[FieldMapping],
    quantity_column: Option<usize>,
    cancel: &AtomicBool,
) -> Result<Dataset, String> {
    previous.validate().map_err(|error| error.to_string())?;
    let (_, dataset) = prepare(text.as_bytes(), Encoding::Utf8, delimiter, cancel)?;
    map_to_existing(previous, dataset, mappings, quantity_column, cancel)
}

/// Map an already admitted immutable snapshot without CSV/model round trips.
pub(crate) fn mapped_snapshot(
    previous: &Dataset,
    snapshot: &Dataset,
    mappings: &[FieldMapping],
    quantity_column: Option<usize>,
    cancel: &AtomicBool,
) -> Result<Dataset, String> {
    previous.validate().map_err(|error| error.to_string())?;
    snapshot.validate().map_err(|error| error.to_string())?;
    let mut dataset = snapshot.clone();
    dataset.quantities = false;
    for row in &mut dataset.rows {
        if cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled".into());
        }
        row.included = true;
        row.quantity = "1".into();
    }
    fresh_identities(&mut dataset, cancel)?;
    map_to_existing(previous, dataset, mappings, quantity_column, cancel)
}

fn map_to_existing(
    previous: &Dataset,
    mut dataset: Dataset,
    mappings: &[FieldMapping],
    quantity_column: Option<usize>,
    cancel: &AtomicBool,
) -> Result<Dataset, String> {
    let mut columns = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    for mapping in mappings {
        if cancel.load(Ordering::Relaxed) {
            return Err("Import cancelled".into());
        }
        if !previous
            .fields
            .iter()
            .any(|field| field.id == mapping.field_id)
        {
            return Err("Import mapping must reference an existing field ID".into());
        }
        if !columns.insert(mapping.column) || !ids.insert(&mapping.field_id) {
            return Err("Duplicate import column or field mapping".into());
        }
        let field = dataset
            .fields
            .get_mut(mapping.column)
            .ok_or("Import mapping column is outside the dataset")?;
        field.id.clone_from(&mapping.field_id);
    }
    if let Some(column) = quantity_column {
        if column >= dataset.fields.len() {
            return Err("Quantity column is outside the dataset".into());
        }
        dataset.quantities = true;
        for row in &mut dataset.rows {
            if cancel.load(Ordering::Relaxed) {
                return Err("Import cancelled".into());
            }
            row.quantity = row.values[column].clone();
        }
    }
    dataset.validate().map_err(|error| error.to_string())?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Import cancelled".into());
    }
    Ok(dataset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn immutable_snapshot_preserves_quoted_unicode_and_allocates_fresh_ids() {
        let bytes = b"\xef\xbb\xbfName;Code;Note\r\nCaff\xc3\xa8;0007;\"first\nsecond;line\"\r\n";
        let original = bytes.to_vec();
        let cancel = AtomicBool::new(false);
        let (text, first) = prepare(bytes, Encoding::Utf8, ';', &cancel).unwrap();
        let (_, second) = prepare(bytes, Encoding::Utf8, ';', &cancel).unwrap();
        assert_eq!(bytes.as_slice(), original);
        assert_eq!(text.as_bytes(), bytes);
        assert_eq!(
            first.rows[0].values,
            ["Caffè", "0007", "first\nsecond;line"]
        );
        assert_eq!(first.rows[0].values, second.rows[0].values);
        assert_ne!(first.rows[0].id, second.rows[0].id);
        assert_ne!(first.fields[0].id, second.fields[0].id);
        first.validate().unwrap();
    }

    #[test]
    fn snapshot_admission_rejects_lossy_decode_malformed_rows_and_cancellation() {
        let cancel = AtomicBool::new(false);
        assert!(prepare(b"Name\n\xff", Encoding::Utf8, ',', &cancel).is_err());
        assert!(prepare(b"A,B\n1", Encoding::Utf8, ',', &cancel).is_err());
        let (_, data) = prepare(b"Name\nCaf\xe9", Encoding::Windows1252, ',', &cancel).unwrap();
        assert_eq!(data.rows[0].values, ["Café"]);
        assert!(prepare(b"Name\n\x81", Encoding::Windows1252, ',', &cancel).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(prepare(b"Name\nvalue", Encoding::Utf8, ',', &cancel).is_err());
    }
}
