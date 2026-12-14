//! Stable document/catalog identities and persisted material-family links.
//!
//! The effective processing program always remains in the document. These
//! values only identify the catalog recipe that supplied one family and the
//! exact family snapshot that was last reviewed and applied.

use crate::document::{LayerMode, ProcessingProgram};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct LibraryId(String);

#[derive(Clone, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct RecipeId(String);

impl LibraryId {
    pub fn new(value: impl Into<String>) -> Result<Self, String> {
        let value = value.into();
        validate_identity(&value, "library")?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_identity(&self.0, "library")
    }
}

impl RecipeId {
    pub fn new(value: impl Into<String>) -> Result<Self, String> {
        let value = value.into();
        validate_identity(&value, "recipe")?;
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn validate(&self) -> Result<(), String> {
        validate_identity(&self.0, "recipe")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum ProcessingFamily {
    Vector,
    Image,
}

impl ProcessingFamily {
    pub fn contains(self, mode: LayerMode) -> bool {
        match self {
            Self::Vector => matches!(mode, LayerMode::Line | LayerMode::Fill),
            Self::Image => mode == LayerMode::Image,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialFamilyLink {
    pub library_id: LibraryId,
    pub recipe_id: RecipeId,
    pub applied_fingerprint: [u8; 32],
}

impl MaterialFamilyLink {
    pub fn validate(&self) -> Result<(), String> {
        self.library_id.validate()?;
        self.recipe_id.validate()
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MaterialLinks {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vector: Option<MaterialFamilyLink>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<MaterialFamilyLink>,
}

impl MaterialLinks {
    pub fn get(&self, family: ProcessingFamily) -> Option<&MaterialFamilyLink> {
        match family {
            ProcessingFamily::Vector => self.vector.as_ref(),
            ProcessingFamily::Image => self.image.as_ref(),
        }
    }

    pub fn set(&mut self, family: ProcessingFamily, link: Option<MaterialFamilyLink>) {
        match family {
            ProcessingFamily::Vector => self.vector = link,
            ProcessingFamily::Image => self.image = link,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.vector.is_none() && self.image.is_none()
    }

    pub fn validate_for_program(&self, program: &ProcessingProgram) -> Result<(), String> {
        if let Some(link) = &self.vector {
            link.validate()?;
            if !program
                .stages()
                .iter()
                .any(|stage| ProcessingFamily::Vector.contains(stage.recipe.mode))
            {
                return Err("A Vector material link requires a Vector processing stage".into());
            }
        }
        if let Some(link) = &self.image {
            link.validate()?;
            if !program
                .stages()
                .iter()
                .any(|stage| ProcessingFamily::Image.contains(stage.recipe.mode))
            {
                return Err("An Image material link requires an Image processing stage".into());
            }
        }
        Ok(())
    }
}

fn validate_identity(value: &str, kind: &str) -> Result<(), String> {
    let valid = !value.trim().is_empty()
        && value.chars().count() <= 100
        && !value.chars().any(char::is_control);
    if valid {
        Ok(())
    } else {
        Err(format!(
            "Material {kind} identity must contain 1 to 100 plain characters"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ProcessingStage, StageRecipe};

    fn program(mode: LayerMode) -> ProcessingProgram {
        let mut recipe = StageRecipe::line(1_000.0, 20.0);
        recipe.mode = mode;
        ProcessingProgram::single(ProcessingStage {
            id: 1,
            name: "Stage".into(),
            enabled: true,
            recipe,
        })
        .unwrap()
    }

    fn link() -> MaterialFamilyLink {
        MaterialFamilyLink {
            library_id: LibraryId::new("library").unwrap(),
            recipe_id: RecipeId::new("recipe").unwrap(),
            applied_fingerprint: [7; 32],
        }
    }

    #[test]
    fn links_are_bounded_to_one_per_family_and_reject_dangling_families() {
        let links = MaterialLinks {
            vector: Some(link()),
            image: None,
        };
        links
            .validate_for_program(&program(LayerMode::Line))
            .unwrap();
        assert!(links
            .validate_for_program(&program(LayerMode::Image))
            .is_err());
    }
}
