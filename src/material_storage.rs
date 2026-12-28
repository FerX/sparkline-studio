//! Strict, bounded and atomic persistence for local material libraries.

use crate::materials::{MaterialError, MaterialLibraries, MAX_LIBRARY_FILE_BYTES};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

pub const MATERIAL_LIBRARY_SCHEMA: u32 = 2;
const MATERIAL_UNITS: &str = "mm, mm/min, degrees, percent";

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialLoadOutcome {
    pub libraries: MaterialLibraries,
    pub warning: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct MaterialLibraryFile {
    schema: u32,
    units: String,
    libraries: MaterialLibraries,
}

pub fn load_material_libraries(path: &Path) -> MaterialLoadOutcome {
    match bounded_read(path) {
        Ok(bytes) => match decode_material_libraries(&bytes) {
            Ok(libraries) => MaterialLoadOutcome {
                libraries,
                warning: None,
            },
            Err(error) => MaterialLoadOutcome {
                libraries: MaterialLibraries::default(),
                warning: Some(format!(
                    "Material libraries could not be loaded; the original file was preserved: {error}"
                )),
            },
        },
        Err(MaterialError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            MaterialLoadOutcome {
            libraries: MaterialLibraries::default(),
            warning: None,
            }
        }
        Err(error) => MaterialLoadOutcome {
            libraries: MaterialLibraries::default(),
            warning: Some(format!("Material libraries could not be read: {error}")),
        },
    }
}

pub fn encode_material_libraries(libraries: &MaterialLibraries) -> Result<Vec<u8>, MaterialError> {
    libraries.validate()?;
    let file = MaterialLibraryFile {
        schema: MATERIAL_LIBRARY_SCHEMA,
        units: MATERIAL_UNITS.into(),
        libraries: libraries.clone(),
    };
    let mut bytes = serde_json::to_vec_pretty(&file)?;
    bytes.push(b'\n');
    if bytes.len() > MAX_LIBRARY_FILE_BYTES {
        return Err(MaterialError::Limit(format!(
            "Material library storage exceeds {} bytes",
            MAX_LIBRARY_FILE_BYTES
        )));
    }
    Ok(bytes)
}

pub fn decode_material_libraries(bytes: &[u8]) -> Result<MaterialLibraries, MaterialError> {
    if bytes.len() > MAX_LIBRARY_FILE_BYTES {
        return Err(MaterialError::Limit(format!(
            "Material library storage exceeds {} bytes",
            MAX_LIBRARY_FILE_BYTES
        )));
    }
    let file: MaterialLibraryFile = serde_json::from_slice(bytes)?;
    if !(1..=MATERIAL_LIBRARY_SCHEMA).contains(&file.schema) {
        return Err(MaterialError::Invalid(format!(
            "Unsupported material library schema {}",
            file.schema
        )));
    }
    if file.units != MATERIAL_UNITS {
        return Err(MaterialError::Invalid(
            "Unsupported material library units".into(),
        ));
    }
    file.libraries.validate()?;
    if file.schema == 1
        && file
            .libraries
            .libraries()
            .iter()
            .flat_map(|l| l.recipes())
            .any(|r| {
                r.program
                    .stages()
                    .iter()
                    .any(|s| s.recipe.image_tone.is_some())
            })
    {
        return Err(MaterialError::Invalid(
            "Image tone overrides require material library schema 2".into(),
        ));
    }
    Ok(file.libraries)
}

/// Publish a complete validated local catalog without overwriting unreadable
/// existing storage. Repair/recovery must be an explicit separate workflow.
pub fn save_material_libraries_atomic(
    path: &Path,
    libraries: &MaterialLibraries,
) -> Result<(), MaterialError> {
    crate::preferences::transfer::journal::require_session_ready().map_err(|_| {
        MaterialError::Invalid("Restart to recover the profile before saving materials".into())
    })?;
    save_catalog(path, libraries, None)
}

pub(crate) fn export_material_libraries(
    destination: &crate::plan_export::DestinationReview,
    libraries: &MaterialLibraries,
) -> Result<(), MaterialError> {
    save_catalog(destination.target(), libraries, Some(destination))
}

fn save_catalog(
    path: &Path,
    libraries: &MaterialLibraries,
    destination: Option<&crate::plan_export::DestinationReview>,
) -> Result<(), MaterialError> {
    let bytes = encode_material_libraries(libraries)?;
    if path.exists() {
        let existing = bounded_read(path)?;
        if let Err(error) = decode_material_libraries(&existing) {
            return Err(MaterialError::ExistingStorageInvalid(error.to_string()));
        }
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&bytes)?;
    temporary.as_file().sync_all()?;
    let verified = bounded_read(temporary.path())?;
    if verified != bytes {
        return Err(MaterialError::Invalid(
            "Material library temporary file verification failed".into(),
        ));
    }
    decode_material_libraries(&verified)?;
    let staged = temporary.into_temp_path();
    if let Some(review) = destination {
        review
            .publish_staged(&staged, &std::sync::atomic::AtomicBool::new(false))
            .map_err(MaterialError::Invalid)
    } else {
        crate::project_storage::replace_file_atomically(&staged, path)
            .map_err(MaterialError::Invalid)?;
        Ok(())
    }
}

fn bounded_read(path: &Path) -> Result<Vec<u8>, MaterialError> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(MaterialError::Invalid(
            "Material library path is not a regular file".into(),
        ));
    }
    if metadata.len() > MAX_LIBRARY_FILE_BYTES as u64 {
        return Err(MaterialError::Limit(format!(
            "Material library storage exceeds {} bytes",
            MAX_LIBRARY_FILE_BYTES
        )));
    }
    // Limit the open handle as well as checking metadata: a file can grow after
    // metadata was read and must never cause an unbounded allocation.
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    let mut bounded = file.take((MAX_LIBRARY_FILE_BYTES + 1) as u64);
    bounded.read_to_end(&mut bytes)?;
    if bytes.len() > MAX_LIBRARY_FILE_BYTES {
        return Err(MaterialError::Limit(format!(
            "Material library storage exceeds {} bytes",
            MAX_LIBRARY_FILE_BYTES
        )));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ProcessingProgram, ProcessingStage, StageRecipe};
    use crate::materials::{LibraryId, MaterialLibrary, MaterialRecipe, RecipeId};
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "sparkline-materials-{label}-{}-{}.json",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ))
    }

    fn fixture() -> MaterialLibraries {
        let recipe = MaterialRecipe {
            id: RecipeId::new("cut-fixture").unwrap(),
            name: "Cut".into(),
            material: "Plywood".into(),
            thickness_mm: Some(3.0),
            description: "Synthetic settings".into(),
            program: ProcessingProgram::single(ProcessingStage {
                id: 7,
                name: "Cut".into(),
                enabled: true,
                recipe: StageRecipe::line(1_234.567_89, 23.456_789),
            })
            .unwrap(),
        };
        MaterialLibraries::default()
            .with_library(
                MaterialLibrary::new(LibraryId::new("fixture").unwrap(), "Fixture")
                    .unwrap()
                    .with_recipe(recipe)
                    .unwrap(),
            )
            .unwrap()
    }

    #[test]
    fn catalog_one_is_readable_without_tone_but_cannot_mislabel_new_settings() {
        let mut value: serde_json::Value =
            serde_json::from_slice(&encode_material_libraries(&fixture()).unwrap()).unwrap();
        value["schema"] = serde_json::json!(1);
        assert_eq!(
            decode_material_libraries(&serde_json::to_vec(&value).unwrap()).unwrap(),
            fixture()
        );
        let recipe =
            &mut value["libraries"]["libraries"][0]["recipes"][0]["program"]["stages"][0]["recipe"];
        recipe["mode"] = serde_json::json!("Image");
        recipe["image_tone"] =
            serde_json::to_value(crate::image_tools::ToneSettings::default()).unwrap();
        assert!(decode_material_libraries(&serde_json::to_vec(&value).unwrap()).is_err());
        value["schema"] = serde_json::json!(2);
        let decoded = decode_material_libraries(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(
            decoded.libraries()[0].recipes()[0]
                .program
                .primary()
                .image_tone,
            Some(crate::image_tools::ToneSettings::default())
        );
        value["schema"] = serde_json::json!(99);
        assert!(decode_material_libraries(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn strict_envelope_round_trips_without_rounding() {
        let fixture = fixture();
        let bytes = encode_material_libraries(&fixture).unwrap();
        let decoded = decode_material_libraries(&bytes).unwrap();
        assert_eq!(decoded, fixture);
        assert_eq!(
            decoded.libraries()[0].recipes()[0]
                .program
                .primary()
                .speed_mm_min,
            1_234.567_89
        );

        let mut unknown: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        unknown["unexpected"] = serde_json::json!(true);
        assert!(decode_material_libraries(&serde_json::to_vec(&unknown).unwrap()).is_err());

        let mut invalid_program: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        invalid_program["libraries"]["libraries"][0]["recipes"][0]["program"]["stages"][0]
            ["recipe"]["speed_mm_min"] = serde_json::json!(0.0);
        assert!(decode_material_libraries(&serde_json::to_vec(&invalid_program).unwrap()).is_err());
    }

    #[test]
    fn atomic_save_reopens_and_leaves_no_temporary_sibling() {
        let path = temp_path("roundtrip");
        let fixture = fixture();
        save_material_libraries_atomic(&path, &fixture).unwrap();
        let outcome = load_material_libraries(&path);
        assert_eq!(outcome.libraries, fixture);
        assert!(outcome.warning.is_none());
        let stem = path.file_name().unwrap().to_string_lossy();
        let leftovers = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with(&format!(".{stem}.materials.tmp-"))
            })
            .count();
        assert_eq!(leftovers, 0);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_existing_storage_is_preserved_exactly() {
        let path = temp_path("invalid-existing");
        let invalid = b"{this is not valid material JSON}";
        fs::write(&path, invalid).unwrap();
        let error = save_material_libraries_atomic(&path, &fixture()).unwrap_err();
        assert!(matches!(error, MaterialError::ExistingStorageInvalid(_)));
        assert_eq!(fs::read(&path).unwrap(), invalid);
        let outcome = load_material_libraries(&path);
        assert!(outcome.warning.is_some());
        assert!(outcome.libraries.libraries().is_empty());
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_draft_never_changes_valid_existing_storage() {
        let path = temp_path("invalid-draft");
        let valid = fixture();
        save_material_libraries_atomic(&path, &valid).unwrap();
        let before = fs::read(&path).unwrap();
        let mut invalid = valid.clone();
        invalid.active_library = Some(LibraryId::new("missing").unwrap());
        assert!(save_material_libraries_atomic(&path, &invalid).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn oversized_input_is_rejected_before_json_parsing() {
        let bytes = vec![b' '; MAX_LIBRARY_FILE_BYTES + 1];
        assert!(matches!(
            decode_material_libraries(&bytes),
            Err(MaterialError::Limit(_))
        ));
    }

    #[test]
    fn quality884_replacement_and_reviewed_material_export_leave_only_the_new_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("materials.json");
        let empty = MaterialLibraries::default();
        let catalog = fixture();
        assert_ne!(catalog, empty);
        save_material_libraries_atomic(&path, &empty).unwrap();
        save_material_libraries_atomic(&path, &catalog).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            encode_material_libraries(&catalog).unwrap()
        );
        let review = crate::plan_export::DestinationReview::capture(path.clone(), true).unwrap();
        export_material_libraries(&review, &empty).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            encode_material_libraries(&empty).unwrap()
        );
        assert!(export_material_libraries(&review, &catalog).is_err());
        assert_eq!(
            fs::read(&path).unwrap(),
            encode_material_libraries(&empty).unwrap()
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn quality869_material_export_preserves_another_valid_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("export.json");
        let review = crate::plan_export::DestinationReview::capture(path.clone(), true).unwrap();
        let bytes = encode_material_libraries(&MaterialLibraries::default()).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(export_material_libraries(&review, &MaterialLibraries::default()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
