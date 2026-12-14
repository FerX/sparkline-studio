use super::*;

fn sheet(id: &str) -> ReferenceSheet {
    ReferenceSheet {
        id: id.into(),
        owner_id: "box-family-1".into(),
        name: "Assembly sheet".into(),
        size_mm: [297.0, 210.0],
        polylines: vec![ReferencePolyline {
            points: vec![[10.0, 10.0], [80.0, 60.0]],
            color: [20, 30, 40],
            width_mm: 0.25,
        }],
        labels: vec![ReferenceLabel {
            position: [12.0, 18.0],
            text: "P01\nFront".into(),
            height_mm: 4.0,
            color: [10, 10, 10],
        }],
    }
}

#[test]
fn schema23_empty_collection_roundtrips_without_upgrade() {
    let document = Document {
        version: 23,
        ..Document::default()
    };
    let json = serde_json::to_string(&document).unwrap();
    assert!(!json.contains("reference_sheets"));
    let restored: Document = serde_json::from_str(&json).unwrap();
    assert_eq!(restored.version, 23);
    assert!(restored.reference_sheets.is_empty());
    restored.validate().unwrap();
}

#[test]
fn old_schema_refuses_nonempty_reference_sheets() {
    let mut document = Document {
        version: 23,
        ..Document::default()
    };
    document.reference_sheets.push(sheet("sheet-1"));
    assert!(document.validate().unwrap_err().contains("schema 24"));
}

#[test]
fn reference_sheet_roundtrip_and_equality_are_complete() {
    let mut document = Document::default();
    document.reference_sheets.push(sheet("sheet-1"));
    document.validate().unwrap();
    let restored: Document =
        serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
    assert_eq!(restored, document);
    let mut changed = restored.clone();
    changed.reference_sheets[0].labels[0].text.push('!');
    assert_ne!(changed, document);
}

#[test]
fn corrupt_fields_and_duplicate_ids_are_rejected() {
    let mut document = Document::default();
    let mut invalid = sheet("sheet-1");
    invalid.polylines[0].points[1] = [f64::NAN, 3.0];
    document.reference_sheets.push(invalid);
    assert!(document.validate().is_err());
    document.reference_sheets = vec![sheet("duplicate"), sheet("duplicate")];
    assert!(document.validate().unwrap_err().contains("unique"));
    document.reference_sheets = vec![sheet("sheet-1")];
    document.reference_sheets[0].labels[0].height_mm = 0.0;
    assert!(document.validate().is_err());
}

#[test]
fn cumulative_reference_text_budget_is_enforced_across_labels() {
    let mut document = Document::default();
    let mut value = sheet("sheet-1");
    value.labels = (0..129)
        .map(|index| ReferenceLabel {
            position: [10.0, 10.0],
            text: format!("{index:03}{}", "x".repeat(4_087)),
            height_mm: 3.0,
            color: [0, 0, 0],
        })
        .collect();
    document.reference_sheets.push(value);
    assert!(document
        .validate()
        .unwrap_err()
        .contains("Reference text exceeds"));
}

#[test]
fn ordinary_artwork_mutation_does_not_change_reference_snapshots() {
    let mut document = Document::default();
    document.reference_sheets.push(sheet("sheet-1"));
    let retained = document.reference_sheets.clone();
    let id = document.add("Artwork", Geometry::Rectangle, [2.0, 3.0], [20.0, 10.0]);
    document = crate::commands::propose(&document, &[id], crate::commands::ArtworkCommand::Delete)
        .unwrap()
        .document;
    assert_eq!(document.reference_sheets, retained);
    document.validate().unwrap();
}
