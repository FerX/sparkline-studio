//! Typed host workflow requests and projections of the one retained native plan.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Configure {
        configuration_sha256: String,
        options: crate::processing::daily_options::Options,
    },
    Prepare {
        input_key: String,
        open_preview: bool,
    },
    ShowPreview {
        plan_id: String,
    },
    ReviewExport {
        plan_id: String,
    },
    Export {
        plan_id: String,
        path: String,
        overwrite: bool,
    },
}
impl Request {
    pub fn validate(&self) -> Result<(), String> {
        let identity = match self {
            Self::Configure {
                configuration_sha256,
                ..
            } => configuration_sha256,
            Self::Prepare { input_key, .. } => input_key,
            Self::ShowPreview { plan_id }
            | Self::ReviewExport { plan_id }
            | Self::Export { plan_id, .. } => plan_id,
        };
        if identity.len() != 64 || !identity.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err("Preparation requires an exact captured identity; read current inputs or plan first".into());
        }
        if let Self::Export { path, .. } = self {
            let target = std::path::Path::new(path);
            if !target.is_absolute() || target.file_name().is_none() || path.contains('\0') {
                return Err("Export requires an absolute file path without null characters".into());
            }
        }
        Ok(())
    }
}
/// Actual plan facts only. No regeneration, G-code dump or machine safety claim.
pub fn report(
    result: &crate::preview::ResultData,
    offset: usize,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Preparation report cancelled".into());
    }
    let plan = &result.plan;
    let mut rows = Vec::new();
    let mut bytes = 2048;
    for span in plan.provenance.iter().skip(offset).take(limit) {
        if cancel.load(Ordering::Acquire) {
            return Err("Preparation report cancelled".into());
        }
        let row = json!({"layer_id":span.layer_id,"stage_id":span.stage_id,"stage_name":span.stage_name,"stage_order":span.stage_order,"global_repeat":span.global_repeat,"local_pass":span.local_pass,"sub_layer_order":span.sub_layer_order,"start_motion":span.start_motion,"end_motion":span.end_motion});
        let size = serde_json::to_vec(&row)
            .map_err(|_| "Could not encode native plan provenance")?
            .len();
        if bytes + size > 46 * 1024 {
            break;
        }
        bytes += size;
        rows.push(row);
    }
    let count = rows.len();
    let next = offset.saturating_add(count);
    let bound = binding_summary(result);
    Ok(
        json!({"plan_id":plan.id,"motion_count":plan.count,"seconds":plan.seconds,"powered_length_mm":plan.powered_length_mm,"travel_length_mm":plan.travel_length_mm,"display_bounds_mm":plan.display_bounds,"page_mm":plan.page,"coordinate_policy":format!("{:?}",plan.coordinate_policy),"bound_program":bound,"items":rows,"offset":offset,"total":plan.provenance.len(),"next_offset":if next<plan.provenance.len(){Some(next)}else{None},"scope":"Actual retained finalized native plan/provenance; not physical machine or material safety approval. No file has been exported by this read."}),
    )
}

pub(crate) fn binding_summary(result: &crate::preview::ResultData) -> Value {
    match &result.bound {
        Some(Ok(bound)) => {
            json!({"source_plan_id":bound.source_plan_id,"profile_fingerprint":bound.profile_fingerprint,"program_sha256":bound.program_sha256,"bytes":bound.bytes.len()})
        }
        Some(Err(error)) => json!({"error":error}),
        None => Value::Null,
    }
}
