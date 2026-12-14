//! Confirm the observed device settings through the existing Job transaction.

use crate::app::{localization, machine_status, Studio};
use crate::machine::{MachineProfile, RuntimeState};
use eframe::egui;

#[derive(Clone, Debug)]
pub(super) struct JobSetupReview {
    revision: u64,
    job_id: crate::document::JobId,
    profile: MachineProfile,
    epoch: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum JobSetupRefusal {
    DeviceMissing,
    ConnectionMissing,
    ControllerNotReady,
    ControllerFailed,
    ObservationMissing,
    DeviceMismatch,
    SaveAsRequired,
    JobMissing,
    DocumentChanged,
    JobChanged,
    DeviceChanged,
    ObservationChanged,
}

impl JobSetupRefusal {
    pub(super) fn message_key(self) -> &'static str {
        match self {
            Self::DeviceMissing => "machine.job_setup.device_missing",
            Self::ConnectionMissing => "machine.job_setup.connection_missing",
            Self::ControllerNotReady => "machine.job_setup.controller_not_ready",
            Self::ControllerFailed => "machine.job_setup.controller_failed",
            Self::ObservationMissing => "machine.job_setup.observation_missing",
            Self::DeviceMismatch => "machine.job_setup.device_mismatch",
            Self::SaveAsRequired => "machine.job_setup.save_as_required",
            Self::JobMissing => "machine.job_setup.job_missing",
            Self::DocumentChanged => "machine.job_setup.document_changed",
            Self::JobChanged => "machine.job_setup.job_changed",
            Self::DeviceChanged => "machine.job_setup.device_changed",
            Self::ObservationChanged => "machine.job_setup.observation_changed",
        }
    }

    fn detail(self) -> &'static str {
        match self {
            Self::DeviceMissing => "Choose a device first",
            Self::ConnectionMissing => "Connect a device first",
            Self::ControllerNotReady => {
                "Complete controller observation before using device settings"
            }
            Self::ControllerFailed => "Controller connection failed; inspect Details and reconnect",
            Self::ObservationMissing => "Controller compatibility has not been observed",
            Self::DeviceMismatch => "The controller settings do not match the selected device",
            Self::SaveAsRequired => "Save the project before confirming device settings",
            Self::JobMissing => "Select a valid Job first",
            Self::DocumentChanged => "The document changed during setup review",
            Self::JobChanged => "The active Job changed during setup review",
            Self::DeviceChanged => "The selected device changed during setup review",
            Self::ObservationChanged => "The controller observation changed during setup review",
        }
    }
}

impl Studio {
    pub(super) fn job_device_confirmed(&self) -> bool {
        self.machine_ui.active().is_some_and(|profile| {
            self.doc
                .job_machine_confirmed(self.doc.active_job, profile.s_max)
        })
    }

    pub(super) fn job_setup_context_typed(&self) -> Result<JobSetupReview, JobSetupRefusal> {
        let profile = self
            .machine_ui
            .active()
            .ok_or(JobSetupRefusal::DeviceMissing)?;
        let runtime = self
            .machine_ui
            .runtime
            .as_ref()
            .ok_or(JobSetupRefusal::ConnectionMissing)?;
        if matches!(
            runtime.status().state,
            RuntimeState::Error
                | RuntimeState::Diagnostics
                | RuntimeState::NotReady
                | RuntimeState::Alarm
                | RuntimeState::Uncertain
                | RuntimeState::Disconnected
        ) {
            return Err(JobSetupRefusal::ControllerFailed);
        }
        if !matches!(
            runtime.status().state,
            RuntimeState::Ready | RuntimeState::Complete
        ) {
            return Err(JobSetupRefusal::ControllerNotReady);
        }
        let observation = runtime
            .status()
            .observation
            .as_ref()
            .ok_or(JobSetupRefusal::ObservationMissing)?;
        let blockers = observation.blockers(profile, observation.connection_epoch);
        if !blockers.is_empty() {
            return Err(JobSetupRefusal::DeviceMismatch);
        }
        // Readiness is evaluated every frame. Clone/validate the full document only
        // when Apply constructs the candidate, never for button availability.
        if self.doc.requires_save_as() {
            return Err(JobSetupRefusal::SaveAsRequired);
        }
        if !self
            .doc
            .jobs
            .iter()
            .any(|job| job.id == self.doc.active_job)
        {
            return Err(JobSetupRefusal::JobMissing);
        }
        Ok(JobSetupReview {
            revision: self.revision,
            job_id: self.doc.active_job,
            profile: profile.clone(),
            epoch: observation.connection_epoch,
        })
    }

    #[cfg(test)]
    pub(super) fn job_setup_context(&self) -> Result<JobSetupReview, String> {
        self.job_setup_context_typed()
            .map_err(|refusal| refusal.detail().to_owned())
    }

    fn job_setup_review_refusal(&self, review: &JobSetupReview) -> Option<JobSetupRefusal> {
        let current = match self.job_setup_context_typed() {
            Ok(current) => current,
            Err(refusal) => return Some(refusal),
        };
        if current.revision != review.revision {
            Some(JobSetupRefusal::DocumentChanged)
        } else if current.job_id != review.job_id {
            Some(JobSetupRefusal::JobChanged)
        } else if current.profile != review.profile {
            Some(JobSetupRefusal::DeviceChanged)
        } else if current.epoch != review.epoch {
            Some(JobSetupRefusal::ObservationChanged)
        } else {
            None
        }
    }

    pub(super) fn job_setup_review_current(&self, review: &JobSetupReview) -> bool {
        self.job_setup_review_refusal(review).is_none()
    }

    pub(super) fn apply_job_setup(&mut self, review: &JobSetupReview) -> Result<(), String> {
        if !self.job_setup_review_current(review) {
            return Err("The Job or connected device changed during setup review".into());
        }
        let candidate = self
            .doc
            .with_job_machine_confirmation(review.job_id, review.profile.s_max)?;
        let before = std::mem::replace(&mut self.doc, candidate);
        self.commit_change(before);
        Ok(())
    }

    pub(super) fn job_setup_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) -> bool {
        if self.machine_ui.runtime.is_none() || self.job_device_confirmed() {
            return false;
        }
        let refusal = self.job_setup_context_typed().err();
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("job-setup-entry-refusal"),
                refusal.map(|refusal| refusal.message_key().to_owned()),
            );
        });
        if let Some(refusal) = refusal {
            machine_status::compact(
                ui,
                machine_status::StatusPresentation {
                    summary: localization::text(ctx, refusal.message_key()),
                    detail: Some(refusal.detail().to_owned()),
                    guidance: None,
                },
                false,
            );
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::daily_integration_tests::{adopt, fixture, wait_idle};
    use super::*;

    #[test]
    fn job_setup_review_is_transactional_and_rejects_stale_context() {
        let (mut app, ctx, _, _) = fixture();
        let original = app.doc.clone();
        assert!(app.job_setup_context().is_err());
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let review = app.job_setup_context().unwrap();
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
        app.apply_job_setup(&review).unwrap();
        assert!(app.job_device_confirmed());
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects, original.objects);
        assert_eq!(app.doc.pages, original.pages);
        assert_eq!(app.doc.layers, original.layers);
        assert!(!app.job_setup_review_current(&review));
        app.undo_action();
        assert_eq!(app.doc, original);
        app.redo_action();
        assert!(app.job_device_confirmed());
        let fresh = app.job_setup_context().unwrap();
        app.toggle_machine_connection(&ctx);
        assert!(!app.job_setup_review_current(&fresh));
        assert!(app.apply_job_setup(&fresh).is_err());
        assert_eq!(app.doc.jobs[0].confirmed_s_max, Some(1000));
    }

    #[test]
    fn stale_job_setup_confirmation_preserves_document_and_history() {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let review = app.job_setup_context().unwrap();
        app.revision += 1;
        let revision = app.revision;
        let before = app.doc.clone();
        assert_eq!(
            app.job_setup_review_refusal(&review),
            Some(JobSetupRefusal::DocumentChanged)
        );
        assert!(app.apply_job_setup(&review).is_err());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert!(app.history.redo.is_empty());
    }

    #[test]
    fn job_setup_refusal_distinguishes_job_device_and_observation_changes() {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let review = app.job_setup_context().unwrap();

        let mut altered = review.clone();
        altered.job_id = review.job_id.wrapping_add(1);
        assert_eq!(
            app.job_setup_review_refusal(&altered),
            Some(JobSetupRefusal::JobChanged)
        );

        let mut altered = review.clone();
        altered.profile.name.push_str(" changed");
        assert_eq!(
            app.job_setup_review_refusal(&altered),
            Some(JobSetupRefusal::DeviceChanged)
        );

        let mut altered = review.clone();
        altered.epoch += 1;
        assert_eq!(
            app.job_setup_review_refusal(&altered),
            Some(JobSetupRefusal::ObservationChanged)
        );
    }

    #[test]
    fn job_setup_entry_refusal_is_typed_until_controller_observation_completes() {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        assert_eq!(
            app.job_setup_context_typed().unwrap_err(),
            JobSetupRefusal::ControllerNotReady
        );
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.job_setup_controls(ui, ctx));
        });
        assert_eq!(
            ctx.data_mut(|data| {
                data.get_temp::<Option<String>>(egui::Id::new("job-setup-entry-refusal"))
            }),
            Some(Some("machine.job_setup.controller_not_ready".into()))
        );
        wait_idle(&mut app, &ctx);
        assert!(app.job_setup_context_typed().is_ok());
        assert!(!app.job_device_confirmed());
    }

    #[test]
    fn unconfirmed_job_keeps_offline_preview_but_cannot_queue_start() {
        let (mut app, ctx, _, _) = fixture();
        adopt(&mut app, &ctx);
        assert!(app.preview.is_some());
        assert!(app.retained_daily_program().is_ok());
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        app.start_machine_snapshot(&ctx);
        assert!(app.machine_ui.start_job.is_none());
        assert!(!app.job_device_confirmed());
        let review = app.job_setup_context().unwrap();
        app.machine_ui
            .catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == review.profile.id)
            .unwrap()
            .name
            .push('x');
        assert!(app.apply_job_setup(&review).is_err());
        assert_eq!(app.doc.jobs[0].confirmed_s_max, None);
    }
}
