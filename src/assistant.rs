//! Shared assistant building blocks for the internal chat.
//!
//! The chat receives an immutable, deliberately small read model. Its typed
//! commands are prepared in `direct` and published by the application through
//! the normal document transaction path.

pub mod application;
pub mod automation_library;
pub mod chat;
pub mod chat_context;
pub mod chat_failure;
pub mod chat_history;
pub mod chat_http;
pub mod chat_read_door;
pub mod chat_schema;
pub mod chat_transport;
pub mod dataset_attachment;
pub mod direct;
pub mod document_observation;
pub mod file_operations;
pub mod generated_media;
pub mod image_attachment;
pub mod python;
pub mod references;
pub mod task_plan;

use crate::document::{Document, Geometry, LayerId, LayerMode};
use serde::{Deserialize, Serialize};
use std::fmt;

pub const MAX_PROMPT_BYTES: usize = 8 * 1024;
pub const MAX_CONTEXT_OBJECTS: usize = 1_000;
pub const MAX_ACTIONS: usize = 64;
pub const MAX_TARGETS: usize = 1_000;
pub const MAX_POLYLINE_POINTS: usize = 10_000;
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AssistantLanguage {
    English,
    Italian,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentReadModel {
    pub revision: u64,
    pub active_page_id: u64,
    pub page_size_mm: [f64; 2],
    pub active_layer_id: LayerId,
    pub layers: Vec<LayerSummary>,
    pub selected_ids: Vec<u64>,
    pub objects: Vec<ObjectSummary>,
    pub truncated: bool,
}

impl DocumentReadModel {
    pub fn capture(document: &Document, revision: u64, selected: &[u64]) -> Self {
        let selected_ids = selected
            .iter()
            .copied()
            .filter(|id| document.objects.iter().any(|object| object.id == *id))
            .take(MAX_TARGETS)
            .collect();
        let active_objects: Vec<_> = document.active_objects().collect();
        let objects = active_objects
            .iter()
            .take(MAX_CONTEXT_OBJECTS)
            .map(|object| {
                let bounds = object.bounds();
                ObjectSummary {
                    id: object.id,
                    name: bounded_text(&object.name, 256),
                    kind: match object.geometry {
                        Geometry::Rectangle => ObjectKind::Rectangle,
                        Geometry::Ellipse => ObjectKind::Ellipse,
                        Geometry::Curve { .. } | Geometry::Path { .. } => ObjectKind::Path,
                        Geometry::Image { .. } => ObjectKind::Image,
                    },
                    bounds_mm: [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
                    layer_id: object.layer_id,
                    visible: object.visible,
                }
            })
            .collect();
        Self {
            revision,
            active_page_id: document.active_page,
            page_size_mm: document.page_size(),
            active_layer_id: document.active_layer_id(),
            layers: document
                .active_job_layers()
                .map(|layer| LayerSummary {
                    id: layer.id,
                    name: bounded_text(&layer.name, 128),
                    mode: layer.mode,
                    speed_mm_min: layer.speed_mm_min,
                    power_percent: layer.power_percent,
                    passes: layer.passes,
                    enabled: layer.enabled,
                })
                .collect(),
            selected_ids,
            objects,
            truncated: active_objects.len() > MAX_CONTEXT_OBJECTS,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LayerSummary {
    pub id: LayerId,
    pub name: String,
    pub mode: LayerMode,
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub passes: u32,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Rectangle,
    Ellipse,
    Path,
    Image,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectSummary {
    pub id: u64,
    pub name: String,
    pub kind: ObjectKind,
    pub bounds_mm: [f64; 4],
    pub layer_id: LayerId,
    pub visible: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HttpProviderConfig {
    pub provider_id: String,
    pub endpoint: String,
    pub model: String,
    pub timeout_seconds: u64,
}

impl HttpProviderConfig {
    pub fn validate(&self) -> Result<(), AssistantError> {
        if self.provider_id.is_empty()
            || self.provider_id.len() > 64
            || !self
                .provider_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Err(AssistantError::Provider(
                "Provider ID must use 1..=64 ASCII letters, digits, dots, dashes or underscores"
                    .into(),
            ));
        }
        if !self.endpoint.starts_with("https://") || self.endpoint.len() > 2_048 {
            return Err(AssistantError::Provider(
                "Remote assistant endpoint must use HTTPS".into(),
            ));
        }
        if self.model.trim().is_empty() || self.model.len() > 128 {
            return Err(AssistantError::Provider(
                "Model must contain 1..=128 characters".into(),
            ));
        }
        if !(1..=120).contains(&self.timeout_seconds) {
            return Err(AssistantError::Provider(
                "Timeout must be between 1 and 120 seconds".into(),
            ));
        }
        Ok(())
    }
}

/// Ephemeral credential. It is deliberately not serializable, cloneable or
/// printable. Platform secret storage belongs to the application host.
pub struct ProviderSecret(Vec<u8>);

impl ProviderSecret {
    pub fn new(value: String) -> Result<Self, AssistantError> {
        if value.is_empty() || value.len() > 16 * 1024 || value.bytes().any(|byte| byte < 0x20) {
            return Err(AssistantError::Provider(
                "Provider credential has an invalid length or control characters".into(),
            ));
        }
        Ok(Self(value.into_bytes()))
    }

    pub(crate) fn from_bytes(value: Vec<u8>) -> Result<Self, AssistantError> {
        let text = std::str::from_utf8(&value)
            .map_err(|_| AssistantError::Provider("Provider credential is not UTF-8".into()))?;
        if text.is_empty() || text.len() > 16 * 1024 || value.iter().any(|byte| *byte < 0x20) {
            return Err(AssistantError::Provider(
                "Provider credential has an invalid length or control characters".into(),
            ));
        }
        Ok(Self(value))
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    fn expose(&self) -> Result<&str, AssistantError> {
        std::str::from_utf8(&self.0)
            .map_err(|_| AssistantError::Provider("Provider credential is not UTF-8".into()))
    }
}

impl fmt::Debug for ProviderSecret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProviderSecret([REDACTED])")
    }
}

impl Drop for ProviderSecret {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HelpTopic {
    Artwork,
    Layers,
    Preview,
    Text,
    MachineSafety,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HelpEntry {
    pub topic: HelpTopic,
    pub title: &'static str,
    pub body: &'static str,
}

pub fn help_catalog(language: AssistantLanguage) -> &'static [HelpEntry] {
    match language {
        AssistantLanguage::English => &HELP_EN,
        AssistantLanguage::Italian => &HELP_IT,
    }
}

pub fn search_help(language: AssistantLanguage, query: &str) -> Vec<HelpEntry> {
    let query = query.trim().to_lowercase();
    help_catalog(language)
        .iter()
        .copied()
        .filter(|entry| {
            query.is_empty()
                || entry.title.to_lowercase().contains(&query)
                || entry.body.to_lowercase().contains(&query)
        })
        .collect()
}

const HELP_EN: [HelpEntry; 5] = [
    HelpEntry { topic: HelpTopic::Artwork, title: "Artwork", body: "Draw or import artwork on the active Page. Selection, placement and drawing remain editable until an explicit conversion." },
    HelpEntry { topic: HelpTopic::Layers, title: "Processing layers", body: "Colors assign ordered processing settings; they do not move or duplicate source artwork. Speed, power, passes and mode stay explicit." },
    HelpEntry { topic: HelpTopic::Preview, title: "Preview", body: "Preview uses the finalized processing plan. Document changes make that plan stale; prepare it again before export or machine review." },
    HelpEntry { topic: HelpTopic::Text, title: "Text", body: "Normal fonts create outlined contours. SparkLine single-line fonts create centerline paths. Keep editable text metadata until you intentionally convert it." },
    HelpEntry { topic: HelpTopic::MachineSafety, title: "Machine safety", body: "Preparing, previewing or selecting a device never starts motion. Machine execution always requires its own explicit reviewed action." },
];

const HELP_IT: [HelpEntry; 5] = [
    HelpEntry { topic: HelpTopic::Artwork, title: "Disegno", body: "Disegna o importa elementi nella Pagina attiva. Selezione, posizione e sorgente restano modificabili fino a una conversione esplicita." },
    HelpEntry { topic: HelpTopic::Layers, title: "Livelli di lavorazione", body: "I colori assegnano impostazioni ordinate di lavorazione; non spostano né duplicano il disegno. Velocità, potenza, passaggi e modalità restano espliciti." },
    HelpEntry { topic: HelpTopic::Preview, title: "Anteprima", body: "L’Anteprima usa il piano di lavorazione finalizzato. Una modifica al documento lo rende obsoleto: preparalo di nuovo prima di esportare o controllare la macchina." },
    HelpEntry { topic: HelpTopic::Text, title: "Testo", body: "I font normali creano contorni; i font SparkLine a linea singola creano percorsi centrali. Mantieni i dati modificabili finché non scegli di convertire." },
    HelpEntry { topic: HelpTopic::MachineSafety, title: "Sicurezza macchina", body: "Preparare, vedere l’anteprima o scegliere un dispositivo non avvia movimenti. L’esecuzione richiede sempre un’azione esplicita e verificata." },
];

#[derive(Debug, PartialEq)]
pub enum AssistantError {
    Provider(String),
}

impl fmt::Display for AssistantError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Provider(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for AssistantError {}

fn bounded_text(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_owned();
    }
    let boundary = value
        .char_indices()
        .map(|(index, _)| index)
        .take_while(|index| *index <= max)
        .last()
        .unwrap_or(0);
    value[..boundary].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_is_bounded_and_excludes_pixels_and_paths() {
        let mut document = Document::default();
        let id = document.add(
            "Private artwork",
            Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let model = DocumentReadModel::capture(&document, 7, &[id]);
        let json = serde_json::to_string(&model).unwrap();
        assert_eq!(model.revision, 7);
        assert_eq!(model.selected_ids, vec![id]);
        assert!(!json.contains("geometry"));
        assert!(!json.contains("rgba"));
        assert!(!json.contains("content_source"));
    }

    #[test]
    fn italian_help_is_local_and_searchable() {
        let results = search_help(AssistantLanguage::Italian, "potenza");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].topic, HelpTopic::Layers);
    }

    #[test]
    fn secret_debug_is_redacted() {
        let secret = ProviderSecret::new("very-secret".into()).unwrap();
        assert_eq!(format!("{secret:?}"), "ProviderSecret([REDACTED])");
    }
}

pub mod preferences;
pub mod recovery;
