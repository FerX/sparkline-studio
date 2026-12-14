//! Inert durable execution metadata; never a document or filesystem mutation authority.
pub mod effects;
pub mod resources;
use super::{
    chat::{ChatConnection, ChatMessage},
    task_plan,
};
use crate::document::Document;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletedStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_result: Option<serde_json::Value>,
    pub fingerprint: Option<String>,
    pub request_id: String,
    pub actions: Vec<crate::assistant::direct::DirectAction>,
    pub operations: Vec<crate::assistant::application::ApplicationStep>,
    pub source_revision: u64,
    pub resulting_revision: u64,
    pub changed: bool,
    pub created_object_ids: Vec<u64>,
    pub removed_object_ids: Vec<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exported: Option<crate::plan_export::ExportReceipt>,
}

impl CompletedStep {
    /// Eligibility only: the host must verify these observations and files before Resume.
    pub fn supports_document_recovery(&self) -> bool {
        use super::application::ApplicationStep;
        if self.exported.is_some()
            || self
                .operations
                .iter()
                .any(|s| matches!(s, ApplicationStep::Preferences { .. }))
        {
            return effects::supported(self);
        }
        let file = self
            .operations
            .iter()
            .any(|s| matches!(s, ApplicationStep::FileOperation { .. }));
        if !file {
            return self.file_result.is_none();
        }
        let [ApplicationStep::FileOperation { request }] = self.operations.as_slice() else {
            return false;
        };
        let kind = match request {
            super::file_operations::Request::SaveProject { .. } => "saved_project",
            super::file_operations::Request::ExportSvg { .. } => "exported_svg",
            _ => return false,
        };
        !self.changed
            && self.actions.is_empty()
            && self
                .file_result
                .as_ref()
                .is_some_and(|r| r["kind"] == kind && r["path"].as_str() == Some(request.path()))
            && self.file_journal_id().is_some()
    }
    pub fn file_journal_id(&self) -> Option<&str> {
        let r = self.file_result.as_ref()?;
        if r["journal"]["recorded"] != true {
            return None;
        }
        r["journal"]["id"]
            .as_str()
            .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    }
}

/// Disk encoding retains exact command fingerprints; model context keeps source redaction.
pub fn completed_context(steps: &[CompletedStep]) -> Result<serde_json::Value, String> {
    steps
        .iter()
        .map(|step| {
            let mut value = serde_json::to_value(step).map_err(|_| "Invalid completed step")?;
            value.as_object_mut().unwrap().remove("fingerprint");
            value["operations"] = super::application::context_steps(&step.operations)?;
            Ok(value)
        })
        .collect::<Result<Vec<_>, String>>()
        .map(serde_json::Value::Array)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub key: String,
    pub object_ids: Vec<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub version: u32,
    pub invocation: u64,
    pub scope: String,
    pub document_sha256: String,
    pub history_sha256: String,
    pub profile_sha256: String,
    pub connection_sha256: String,
    pub request: String,
    pub completed: Vec<CompletedStep>,
    pub task: task_plan::State,
    pub selection: Vec<u64>,
    pub references: Vec<Binding>,
    pub attachment_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<resources::Binding>,
}

struct HashWriter<'a> {
    digest: Sha256,
    cancel: &'a AtomicBool,
}
impl std::io::Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(std::io::ErrorKind::Other.into());
        }
        self.digest.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// Streaming serialization avoids a second full raster/document allocation.
pub fn digest(value: &impl Serialize, cancel: &AtomicBool) -> Result<String, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Recovery verification cancelled".into());
    }
    let mut writer = HashWriter {
        digest: Sha256::new(),
        cancel,
    };
    serde_json::to_writer(&mut writer, value).map_err(|_| "Could not verify recovery content")?;
    Ok(format!("{:x}", writer.digest.finalize()))
}

impl Checkpoint {
    pub fn reference_counter(&self) -> u64 {
        self.references
            .iter()
            .filter_map(|r| r.key.strip_prefix("ref")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
    }
    pub fn validate(&self) -> Result<(), String> {
        resources::validate(&self.resources, &self.attachment_ids)?;
        if self.invocation == u64::MAX
            || self.version != 1
            || !self.scope.starts_with("saved-")
            || self.request.trim().is_empty()
        {
            return Err("Invalid recovery checkpoint identity".into());
        }
        for hash in [
            &self.document_sha256,
            &self.history_sha256,
            &self.profile_sha256,
            &self.connection_sha256,
        ] {
            if hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err("Invalid recovery content digest".into());
            }
        }
        if !self.task.steps.is_empty() {
            task_plan::Directive::Begin {
                goal: self.task.goal.clone(),
                constraints: self.task.constraints.clone(),
                steps: self
                    .task
                    .steps
                    .iter()
                    .map(|s| s.definition.clone())
                    .collect(),
            }
            .validate()?;
        }
        if !self.task.checks.is_empty() {
            task_plan::Directive::Verify {
                checks: self.task.checks.iter().map(|(c, _)| c.clone()).collect(),
            }
            .validate()?;
        }
        if self.task.active.is_some_and(|i| i >= self.task.steps.len())
            || self
                .task
                .checks
                .iter()
                .any(|(c, _)| c.step >= self.task.steps.len())
        {
            return Err("Invalid recovery task index".into());
        }
        if self.task.steps.iter().any(|s| {
            matches!(
                s.status,
                task_plan::Status::Applied | task_plan::Status::Verified
            ) && s.receipt_id.is_none()
        }) {
            return Err("Recovered task step has no host receipt".into());
        }
        if self
            .completed
            .iter()
            .any(|s| !s.supports_document_recovery())
        {
            return Err("Unjournaled file effects, preferences and processing cannot be resumed from a document checkpoint".into());
        }
        if self.references.iter().any(|r| {
            !r.key.strip_prefix("ref").is_some_and(|n| {
                n.bytes().all(|c| c.is_ascii_digit())
                    && n.parse::<u64>().is_ok_and(|v| v > 0 && v < u64::MAX)
            }) || r.object_ids.is_empty()
        }) {
            return Err("Invalid recovered object reference".into());
        }
        Ok(())
    }

    pub fn verify(
        &self,
        document: &Document,
        history: &[ChatMessage],
        profile: &ChatConnection,
        connection: &ChatConnection,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        self.validate()?;
        if self.document_sha256 != digest(document, cancel)? {
            return Err("The reopened project differs from the recovery point. Reopen the matching saved project or send a new request; unsaved changes were not saved automatically.".into());
        }
        if self.history_sha256 != digest(&history, cancel)?
            || self.profile_sha256 != digest(profile, cancel)?
            || self.connection_sha256 != digest(connection, cancel)?
        {
            return Err(
                "Recovery conversation or AI connection changed; send a new request".into(),
            );
        }
        if self
            .selection
            .iter()
            .chain(self.references.iter().flat_map(|r| r.object_ids.iter()))
            .any(|id| !document.objects.iter().any(|o| o.id == *id))
        {
            return Err("A recovered selection or reference is no longer available".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streaming_digest_is_exact_and_cancellable() {
        let value =
            serde_json::json!({"unicode":"日本語","numbers":[1.,2.,3.],"bytes":vec![19;10000]});
        let cancel = AtomicBool::new(false);
        assert_eq!(
            digest(&value, &cancel).unwrap(),
            format!("{:x}", Sha256::digest(serde_json::to_vec(&value).unwrap()))
        );
        cancel.store(true, Ordering::Release);
        assert!(digest(&value, &cancel).is_err());
    }
    #[test]
    fn invalid_restored_plan_and_external_receipt_are_rejected() {
        let mut cp = Checkpoint {
            version: 1,
            invocation: 1,
            scope: "saved-test".into(),
            document_sha256: "a".repeat(64),
            history_sha256: "b".repeat(64),
            profile_sha256: "c".repeat(64),
            connection_sha256: "d".repeat(64),
            request: "Continue".into(),
            completed: vec![],
            task: Default::default(),
            selection: vec![],
            references: vec![],
            attachment_ids: vec![],
            resources: vec![],
        };
        cp.validate().unwrap();
        cp.task
            .begin(&task_plan::Directive::Begin {
                goal: "Move".into(),
                constraints: vec![],
                steps: vec![task_plan::Step {
                    title: "Move".into(),
                    expected_result: "Moved".into(),
                    depends_on: vec![],
                }],
            })
            .unwrap();
        cp.task.activate(0).unwrap();
        cp.task.acknowledge("actual-receipt".into());
        let restored: Checkpoint =
            serde_json::from_slice(&serde_json::to_vec(&cp).unwrap()).unwrap();
        assert_eq!(restored, cp);
        restored.validate().unwrap();
        cp.task = Default::default();
        cp.task.active = Some(10);
        assert!(cp.validate().is_err());
        cp.task.active = None;
        cp.task.steps.push(task_plan::ObservedStep {
            definition: task_plan::Step {
                title: "Move".into(),
                expected_result: "Moved".into(),
                depends_on: vec![3],
            },
            status: task_plan::Status::Planned,
            receipt_id: None,
            prior_receipts: vec![],
        });
        cp.task.goal = "Draw".into();
        assert!(cp.validate().is_err());
        cp.task.steps[0].definition.depends_on.clear();
        cp.task.steps[0].status = task_plan::Status::Applied;
        assert!(cp.validate().is_err());
        cp.task.steps.clear();
        cp.completed.push(CompletedStep {
            file_result: None,
            fingerprint: Some("kept".into()),
            request_id: "receipt".into(),
            actions: vec![],
            operations: vec![],
            source_revision: 1,
            resulting_revision: 2,
            changed: false,
            created_object_ids: vec![],
            removed_object_ids: vec![],
            exported: Some(crate::plan_export::ExportReceipt {
                path: "/tmp/test.gcode".into(),
                plan_id: "id".into(),
                profile_fingerprint: "profile".into(),
                program_sha256: "hash".into(),
                bytes: 10,
            }),
        });
        assert!(cp.validate().is_err());
    }
    #[test]
    fn disk_receipts_retain_fingerprint_but_provider_projection_hides_it() {
        let step = CompletedStep {
            file_result: None,
            fingerprint: Some("python:retained".into()),
            request_id: "done".into(),
            actions: vec![],
            operations: vec![],
            source_revision: 1,
            resulting_revision: 2,
            changed: true,
            created_object_ids: vec![1],
            removed_object_ids: vec![],
            exported: None,
        };
        let disk = serde_json::to_vec(&step).unwrap();
        let restored: CompletedStep = serde_json::from_slice(&disk).unwrap();
        assert_eq!(restored, step);
        let mut svg = restored.clone();
        svg.operations
            .push(super::super::application::ApplicationStep::ImportSvg {
                name: "Generated".into(),
                source: "<svg>PRIVATE-GENERATED-SOURCE</svg>".into(),
                page: super::super::application::EntityRef::Id(0),
                layer: super::super::application::EntityRef::Id(0),
                origin_mm: [0., 0.],
                tolerance_mm: 0.01,
                fit_bounds_mm: None,
            });
        let raw = serde_json::to_string(&svg).unwrap();
        assert!(raw.contains("PRIVATE-GENERATED-SOURCE"));
        assert!(!completed_context(&[svg])
            .unwrap()
            .to_string()
            .contains("PRIVATE-GENERATED-SOURCE"));
        assert!(completed_context(&[restored]).unwrap()[0]
            .get("fingerprint")
            .is_none());
    }
}
