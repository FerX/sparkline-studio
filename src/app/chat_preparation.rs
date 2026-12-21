//! Native preparation artifacts: immutable worker inputs, app-owned adoption.
use super::*;
use crate::{assistant::chat::SceneRead, commands::preparation::Request};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub configuration_sha256: String,
    pub options: crate::processing::daily_options::Options,
    pub context: Option<daily_processing::Context>,
    pub error: Option<String>,
    pub profile: Value,
    pub selected: Vec<u64>,
    pub result: Option<preview::ResultData>,
    pub busy: bool,
    pub export_review: Option<crate::plan_export::ExportReviewToken>,
    pub exported: Option<crate::plan_export::ExportReceipt>,
}
pub(super) struct Prepared {
    pub request_id: String,
    pub request: Request,
    pub configuration_sha256: String,
    pub context: Option<daily_processing::Context>,
    pub result: Option<preview::ResultData>,
    export: Option<PreparedExport>,
    published_export: Option<crate::plan_export::ExportReceipt>,
    effect_record: Option<Value>,
}
struct PreparedExport {
    verified: crate::plan_export::VerifiedPlanExport,
    destination: crate::plan_export::DestinationReview,
}
pub(super) struct ExportSummary<'a> {
    pub path: &'a std::path::Path,
    pub replacement: bool,
    pub bytes: u64,
    pub profile: &'a crate::plan_export::ExportProfileReview,
}
pub(super) struct Outcome {
    pub message: String,
    pub exported: Option<crate::plan_export::ExportReceipt>,
}
impl From<String> for Outcome {
    fn from(message: String) -> Self {
        Self {
            message,
            exported: None,
        }
    }
}
impl From<&str> for Outcome {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl Prepared {
    pub fn journal_effect(&self) -> Result<crate::assistant::recovery::effects::Effect, String> {
        let export = self
            .export
            .as_ref()
            .ok_or("Missing native export staging")?;
        Ok(crate::assistant::recovery::effects::Effect::Gcode {
            request: self.request.clone(),
            receipt: crate::plan_export::ExportReceipt {
                path: export.destination.target().to_string_lossy().into_owned(),
                plan_id: export.verified.review.plan_id.clone(),
                profile_fingerprint: export.verified.review.profile.fingerprint.clone(),
                program_sha256: export.verified.program_sha256.clone(),
                bytes: export.verified.byte_len,
            },
        })
    }
    pub fn external_receipt(&self) -> Option<Value> {
        self.published_export.as_ref().map(|receipt| {
            crate::assistant::recovery::effects::Effect::Gcode {
                request: self.request.clone(),
                receipt: receipt.clone(),
            }
            .receipt()
        })
    }
    pub fn record_effect(&mut self, value: Value) {
        self.effect_record = Some(value);
    }
    pub fn recorded_effect(&self) -> Option<&Value> {
        self.effect_record.as_ref()
    }
    pub fn needs_publication(&self) -> bool {
        self.export.is_some()
    }
    pub fn published_receipt(&self) -> Option<&crate::plan_export::ExportReceipt> {
        self.published_export.as_ref()
    }
    pub fn publish_export(
        mut self,
        token: crate::plan_export::ExportReviewToken,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        let export = self
            .export
            .take()
            .ok_or("Missing verified export staging")?;
        self.published_export = Some(export.verified.publish_reviewed(
            &token,
            &export.destination,
            cancel,
        )?);
        Ok(self)
    }
    pub fn export_token(&self) -> Option<&crate::plan_export::ExportReviewToken> {
        self.export.as_ref().map(|export| &export.verified.review)
    }
    pub fn export_summary(&self) -> Option<ExportSummary<'_>> {
        self.export.as_ref().map(|export| ExportSummary {
            path: export.destination.target(),
            replacement: export.destination.is_replacement(),
            bytes: export.verified.byte_len,
            profile: &export.verified.review.profile,
        })
    }
}
impl Snapshot {
    pub fn receipt(&self) -> Value {
        json!({"configuration_sha256":self.configuration_sha256,"input_key":self.context.as_ref().map(|context|context.key.fingerprint()),"options":self.options,"exported_file":self.exported,"plan":self.result.as_ref().map(|result|json!({"plan_id":result.plan.id,"motion_count":result.plan.count,"seconds":result.plan.seconds,"powered_length_mm":result.plan.powered_length_mm,"travel_length_mm":result.plan.travel_length_mm,"bound_program":crate::commands::preparation::binding_summary(result)}))})
    }
    pub fn read(
        &self,
        document: &Document,
        read: &SceneRead,
        cancel: &AtomicBool,
    ) -> Result<Value, String> {
        read.validate()?;
        if cancel.load(Ordering::Acquire) {
            return Err("Preparation read cancelled".into());
        }
        match read.query.as_str() {
            "" | "inputs" => Ok(
                json!({"configuration_sha256":self.configuration_sha256,"input_key":self.context.as_ref().map(|context|context.key.fingerprint()),"options":self.options,"active_job_id":document.active_job,"active_page_id":document.active_page,"selected_count":self.selected.len(),"profile":self.profile,"capture_error":self.error,"native_preparation_busy":self.busy,"current_plan_id":self.result.as_ref().map(|result|&result.plan.id),"scope":"Current native controls and immutable captured inputs. Configure/prepare/show/export-review require standalone processing workflow operations. No machine operation or file output in a read."}),
            ),
            "selection" => {
                let rows = self
                    .selected
                    .iter()
                    .skip(read.offset)
                    .take(read.limit)
                    .map(|id| json!({"object_id":id}))
                    .collect();
                Ok(crate::assistant::application::read::page_window(
                    rows,
                    self.selected.len(),
                    read.offset,
                    read.limit,
                ))
            }
            "export" => Ok(json!(self.exported)),
            "plan" => crate::commands::preparation::report(
                self.result
                    .as_ref()
                    .ok_or("No current native plan; prepare the current inputs first")?,
                read.offset,
                read.limit,
                cancel,
            ),
            _ => Err("Preparation read query must be inputs, selection, plan or export".into()),
        }
    }
    pub fn prepare(
        &self,
        document: &Document,
        request_id: String,
        request: Request,
        cancel: &Arc<AtomicBool>,
        progress: Option<&dyn Fn(preview::ProgressSnapshot)>,
    ) -> Result<Prepared, String> {
        request.validate()?;
        if cancel.load(Ordering::Acquire) {
            return Err("Preparation cancelled".into());
        }
        if self.busy {
            return Err("Native preparation is already running; wait or cancel it first".into());
        }
        let mut result = None;
        let mut export = None;
        match &request {
            Request::Configure {
                configuration_sha256,
                ..
            } if configuration_sha256 != &self.configuration_sha256 => {
                return Err("Preparation configuration changed; read current inputs again".into())
            }
            Request::Prepare { input_key, .. } => {
                let context = self.context.as_ref().ok_or_else(|| {
                    self.error
                        .clone()
                        .unwrap_or_else(|| "Native preparation inputs are unavailable".into())
                })?;
                if input_key != context.key.fingerprint() {
                    return Err("Preparation inputs changed; read them again".into());
                }
                result = Some(if let Some(current) = &self.result {
                    current.clone()
                } else {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        preview::calculate_daily_with_progress(
                            document.clone(),
                            cancel.clone(),
                            &context.request,
                            context.profile.clone(),
                            &mut |event| {
                                if let Some(progress) = progress {
                                    progress(event);
                                }
                            },
                        )
                    }))
                    .map_err(|_| "Native preparation worker failed; no result adopted")??
                });
            }
            Request::Export {
                plan_id,
                path,
                overwrite,
            } => {
                let result = self
                    .result
                    .as_ref()
                    .filter(|result| &result.plan.id == plan_id)
                    .ok_or("Export requires the exact current retained native plan")?;
                if result.plan.verification.needs_confirmation() {
                    return Err(
                        "Confirm the cutting warning in the native Preview export dialog".into(),
                    );
                }
                let review = self
                    .export_review
                    .as_ref()
                    .ok_or("Current native export profile is unavailable or busy")?;
                let bound = result
                    .bound
                    .as_ref()
                    .ok_or("No retained program is bound for export")?
                    .as_ref()
                    .map_err(Clone::clone)?;
                let destination = crate::plan_export::DestinationReview::capture(
                    std::path::PathBuf::from(path),
                    *overwrite,
                )?;
                if let Some(progress) = progress {
                    progress(preview::ProgressSnapshot::indeterminate(
                        preview::ProgressPhase::WritingExport,
                    ));
                }
                let staged = crate::plan_export::stage_bound_export(
                    result.plan.clone(),
                    bound.clone(),
                    destination.target().to_path_buf(),
                    review.clone(),
                    cancel,
                )?;
                if let Some(progress) = progress {
                    progress(preview::ProgressSnapshot::indeterminate(
                        preview::ProgressPhase::VerifyingExport,
                    ));
                }
                let verified = staged.verify_for_publication(cancel)?;
                destination.validate_current()?;
                export = Some(PreparedExport {
                    verified,
                    destination,
                });
            }
            Request::ShowPreview { plan_id } | Request::ReviewExport { plan_id } => {
                if self
                    .result
                    .as_ref()
                    .is_none_or(|result| &result.plan.id != plan_id)
                {
                    return Err(
                        "Requested native plan is not current; read or prepare the current plan"
                            .into(),
                    );
                }
            }
            Request::Configure { .. } => {}
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Preparation cancelled".into());
        }
        Ok(Prepared {
            request_id,
            request,
            configuration_sha256: self.configuration_sha256.clone(),
            context: self.context.clone(),
            result,
            export,
            published_export: None,
            effect_record: None,
        })
    }
}
impl Studio {
    pub(super) fn capture_chat_preparation(&self) -> Snapshot {
        let selected = self.selected_ids();
        let profile = self.active_machine_profile();
        let configuration = serde_json::to_vec(&(
            &self.daily.options,
            self.revision,
            self.doc.active_job,
            self.doc.active_page,
            &selected,
            &profile,
        ));
        let configuration_sha256 = match configuration {
            Ok(bytes) => format!("{:x}", Sha256::digest(bytes)),
            Err(error) => {
                return Snapshot {
                    error: Some(error.to_string()),
                    ..Default::default()
                }
            }
        };
        let (context, error) = match self.build_daily_context() {
            Ok(context) => (Some(context), None),
            Err(error) => (None, Some(error)),
        };
        let result = if self.daily_preview_current()
            && context.as_ref().is_some_and(|current| {
                self.daily
                    .accepted
                    .as_ref()
                    .is_some_and(|accepted| accepted.key == current.key)
            }) {
            self.preview.clone()
        } else {
            None
        };
        let profile=profile.map(|profile|json!({"id":profile.id,"name":profile.name,"workspace_mm":profile.workspace_mm,"origin":format!("{:?}",profile.origin),"coordinate_mode":profile.coordinate_mode})).unwrap_or(Value::Null);
        let export_review = result
            .as_ref()
            .and_then(|_| self.capture_plan_export_review().ok());
        Snapshot {
            configuration_sha256,
            options: self.daily.options.clone(),
            context,
            error,
            profile,
            selected,
            result,
            busy: self.job.is_some() || self.machine_busy(),
            export_review,
            exported: None,
        }
    }
    pub(super) fn chat_preparation_current(&self, prepared: &Prepared) -> bool {
        let current = self.capture_chat_preparation();
        !current.busy
            && current.configuration_sha256 == prepared.configuration_sha256
            && match &prepared.request {
                Request::Export { plan_id, .. } => {
                    self.export_job.is_none()
                        && current
                            .result
                            .as_ref()
                            .is_some_and(|r| &r.plan.id == plan_id)
                }
                _ => true,
            }
    }
    pub(super) fn admit_chat_export(
        &self,
        prepared: &Prepared,
    ) -> Result<crate::plan_export::ExportReviewToken, String> {
        let current = self.capture_chat_preparation();
        if current.busy
            || current.configuration_sha256 != prepared.configuration_sha256
            || self.export_job.is_some()
        {
            return Err("Export inputs changed or native export is busy".into());
        }
        let Request::Export { plan_id, .. } = &prepared.request else {
            return Err("Not an export request".into());
        };
        if current
            .result
            .as_ref()
            .is_none_or(|r| &r.plan.id != plan_id)
        {
            return Err("Export plan is no longer current".into());
        }
        let export = prepared
            .export
            .as_ref()
            .ok_or("Missing verified export staging")?;
        self.current_export_token(&export.verified.review)
    }
    pub(super) fn adopt_chat_preparation(
        &mut self,
        ctx: &egui::Context,
        prepared: Prepared,
        cancel: &AtomicBool,
    ) -> Result<Outcome, String> {
        if cancel.load(Ordering::Acquire) {
            return Err("Processing workflow cancelled".into());
        }
        let current = self.capture_chat_preparation();
        if current.busy || current.configuration_sha256 != prepared.configuration_sha256 {
            return Err("Preparation inputs changed or native preparation is busy; read current inputs again".into());
        }
        match prepared.request {
            Request::Configure { options, .. } => {
                let previous = self.daily.options.clone();
                self.daily.options = options;
                if let Err(error) = self.build_daily_context() {
                    self.daily.options = previous;
                    return Err(error);
                }
                if self.daily.options != previous {
                    self.invalidate_daily_preview();
                }
                Ok("Preparation settings updated.".into())
            }
            Request::Prepare { open_preview, .. } => {
                let context = prepared
                    .context
                    .ok_or("Native preparation context is missing")?;
                if !self.daily_context_current(&context) {
                    return Err("Preparation context is stale; no native result adopted".into());
                }
                let result = prepared
                    .result
                    .ok_or("Native preparation result is missing")?;
                let binding = match &result.bound {
                    Some(Ok(_)) => "Preview and export share this result.".into(),
                    Some(Err(error)) => format!("Export binding is unavailable: {error}"),
                    None => "No export program is bound.".into(),
                };
                self.install_daily_preview(ctx, result, self.revision, Some(context))?;
                self.preview_observation = None;
                if open_preview {
                    self.continue_daily_action(ctx, daily_processing::PreparationAction::Preview);
                }
                Ok(format!("Processing plan ready. {binding}").into())
            }
            Request::ShowPreview { plan_id } => {
                if current
                    .result
                    .as_ref()
                    .is_none_or(|result| result.plan.id != plan_id)
                {
                    return Err("Requested native Preview is no longer current".into());
                }
                self.continue_daily_action(ctx, daily_processing::PreparationAction::Preview);
                Ok("Processing Preview opened.".into())
            }
            Request::Export { plan_id, .. } => {
                if self.export_job.is_some()
                    || current
                        .result
                        .as_ref()
                        .is_none_or(|result| result.plan.id != plan_id)
                {
                    return Err("Export inputs changed or a native export is running".into());
                }
                let receipt = prepared
                    .published_export
                    .ok_or("Export has not been published by its worker")?;
                Ok(Outcome {
                    message: format!("G-code exported to {}.", receipt.path),
                    exported: Some(receipt),
                })
            }
            Request::ReviewExport { plan_id } => {
                if current
                    .result
                    .as_ref()
                    .is_none_or(|result| result.plan.id != plan_id)
                {
                    return Err("Requested export plan is no longer current".into());
                }
                self.retained_daily_program()?;
                self.export_plan();
                if self
                    .export_review
                    .as_ref()
                    .is_none_or(|review| review.token.plan_id != plan_id)
                {
                    return Err("Native export review could not be opened".into());
                }
                if let Some(review) = &mut self.export_review {
                    review.chat_owner = Some((self.chat.epoch, self.chat.invocation));
                }
                Ok("Export review opened. Choose a destination to save the file.".into())
            }
        }
    }
}

#[cfg(test)]
mod tests;
