//! Pinned discovery metadata; availability is separate from geometry admission.
use serde::Deserialize;
use std::sync::OnceLock;
#[derive(Debug, Deserialize)]
pub struct Collection {
    pub sha256: String,
    pub prefix: String,
    pub name: String,
    pub icons: usize,
    pub license: String,
    pub license_url: Option<String>,
    pub author: String,
    pub bytes: u64,
    pub git_blob_sha1: String,
}
#[derive(Debug, Deserialize)]
pub struct Registry {
    pub revision: String,
    pub metadata_sha256: String,
    pub collections: Vec<Collection>,
}
pub fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        serde_json::from_str(include_str!("../../assets/symbols/collections.json"))
            .expect("Validated bundled symbol registry")
    })
}
impl Collection {
    /// Preserve the reviewed notices/version of existing packs. New discovery
    /// entries retain the upstream declaration verbatim as metadata, without
    /// inventing a license URL or implying that a full license text was supplied.
    pub fn admission(&self) -> Result<super::PackAdmission, String> {
        if let Some(pack) = super::pinned_packs()
            .into_iter()
            .find(|pack| pack.key == self.prefix)
        {
            if pack.admission.expected_sha256 != self.sha256 {
                return Err("Reviewed symbol pack differs from discovery manifest".into());
            }
            return Ok(pack.admission);
        }
        let revision = &registry().revision;
        let admission=super::PackAdmission {
            prefix:self.prefix.clone(),collection:self.name.clone(),collection_version:revision.clone(),expected_sha256:self.sha256.clone(),
            source_url:format!("https://github.com/iconify/icon-sets/blob/{revision}/json/{}.json",self.prefix),
            license:super::SymbolLicense {spdx:self.license.clone(),author:self.author.clone(),license_url:self.license_url.clone().unwrap_or_default(),
                notice:serde_json::json!({"source":"Iconify collection metadata","revision":revision,"license":self.license,"license_url":self.license_url,"author":self.author}).to_string()},
        };
        admission.validate()?;
        Ok(admission)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_metadata_is_unique_pinned_and_preserves_large_and_missing_license_rows() {
        let registry = registry();
        assert_eq!(
            registry.revision,
            "db4c0e1c75f933ae45c4484cd02ee3781a789363"
        );
        assert_eq!(registry.metadata_sha256.len(), 64);
        let mut names = std::collections::BTreeSet::new();
        for row in &registry.collections {
            row.admission().unwrap();
            crate::symbols::validate_component(&row.prefix).unwrap();
            assert!(names.insert(&row.prefix));
            assert!(!row.name.is_empty());
            assert!(!row.author.is_empty());
            assert!(row.icons > 0);
            assert!(row.bytes > 0);
            assert_eq!(row.sha256.len(), 64);
            assert!(row.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            assert_eq!(row.git_blob_sha1.len(), 40);
            assert!(row.git_blob_sha1.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(
                matches!(row.license.as_str(), "MIT" | "Apache-2.0")
                    || (row.prefix == "lucide" && row.license == "ISC")
            );
        }
        assert_eq!(names.len(), 144);
        assert!(names.contains(&"lucide".to_owned()));
        assert!(registry.collections.iter().any(|r| r.bytes > 100_000_000));
        assert!(registry.collections.iter().any(|r| r.license_url.is_none()));
    }
}
