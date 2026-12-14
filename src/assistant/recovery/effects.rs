//! Typed observations only; native host validation remains the execution authority.
use super::CompletedStep;
use crate::assistant::{application::ApplicationStep, preferences};
use crate::commands::preparation::Request as PreparationRequest;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    Preferences {
        path: String,
        request: preferences::Request,
        settings_sha256: String,
        wrote_file: bool,
    },
    Gcode {
        request: PreparationRequest,
        receipt: crate::plan_export::ExportReceipt,
    },
}
pub fn digest_valid(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
impl Effect {
    pub fn path(&self) -> &str {
        match self {
            Self::Preferences { path, .. } => path,
            Self::Gcode { receipt, .. } => &receipt.path,
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if !std::path::Path::new(self.path()).is_absolute() {
            return Err("Effect destination must be absolute".into());
        }
        match self {
            Self::Preferences {
                request,
                settings_sha256,
                ..
            } => {
                request.validate()?;
                if !digest_valid(settings_sha256) {
                    return Err("Invalid public settings digest".into());
                }
            }
            Self::Gcode { request, receipt } => {
                request.validate()?;
                let PreparationRequest::Export { plan_id, path, .. } = request else {
                    return Err("Not a retained export effect".into());
                };
                if plan_id != &receipt.plan_id
                    || path != &receipt.path
                    || !digest_valid(&receipt.plan_id)
                    || !digest_valid(&receipt.profile_fingerprint)
                    || !digest_valid(&receipt.program_sha256)
                {
                    return Err("Invalid retained export observation".into());
                }
            }
        }
        Ok(())
    }
    pub fn receipt(&self) -> Value {
        match self {
            Self::Preferences {
                path,
                settings_sha256,
                wrote_file,
                ..
            } => {
                json!({"kind":"preferences_effect","path":path,"settings_sha256":settings_sha256,"wrote_file":wrote_file})
            }
            Self::Gcode { receipt, .. } => {
                json!({"kind":"exported_gcode","path":receipt.path,"export":receipt})
            }
        }
    }
    pub fn matches_step(&self, step: &CompletedStep) -> bool {
        match (self, step.operations.as_slice()) {
            (Self::Preferences { request, .. }, [ApplicationStep::Preferences { request: r }]) => {
                request == r && step.exported.is_none()
            }
            (Self::Gcode { request, receipt }, [ApplicationStep::Processing { request: r }]) => {
                request == r && step.exported.as_ref() == Some(receipt)
            }
            _ => false,
        }
    }
}
pub fn supported(step: &CompletedStep) -> bool {
    if step.changed || !step.actions.is_empty() || step.file_journal_id().is_none() {
        return false;
    }
    let Some(receipt) = step.file_result.as_ref() else {
        return false;
    };
    match step.operations.as_slice() {
        [ApplicationStep::Preferences { request }] => {
            request.validate().is_ok()
                && step.exported.is_none()
                && receipt["kind"] == "preferences_effect"
                && receipt["path"]
                    .as_str()
                    .is_some_and(|p| std::path::Path::new(p).is_absolute())
                && receipt["settings_sha256"]
                    .as_str()
                    .is_some_and(digest_valid)
                && receipt["wrote_file"].is_boolean()
        }
        [ApplicationStep::Processing {
            request: PreparationRequest::Export { plan_id, path, .. },
        }] => step.exported.as_ref().is_some_and(|e| {
            &e.plan_id == plan_id
                && &e.path == path
                && receipt["kind"] == "exported_gcode"
                && receipt["path"] == e.path
                && receipt["export"] == json!(e)
        }),
        _ => false,
    }
}
pub fn is_external(step: &CompletedStep) -> bool {
    step.operations
        .iter()
        .any(|o| matches!(o, ApplicationStep::Preferences { .. }))
        || step.exported.is_some()
}
