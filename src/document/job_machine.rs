//! Explicit Job-owned power-scale confirmation; never owns a device connection.
use super::{Document, JobId, CURRENT_VERSION};

impl Document {
    pub fn job_machine_confirmed(&self, job_id: JobId, s_max: u32) -> bool {
        (1..=1_000_000).contains(&s_max)
            && self
                .jobs
                .iter()
                .any(|job| job.id == job_id && job.confirmed_s_max == Some(s_max))
    }

    /// Produces a validated candidate for the application's ordinary transaction.
    pub fn with_job_machine_confirmation(&self, job_id: JobId, s_max: u32) -> Result<Self, String> {
        self.validate()?;
        if self.version != CURRENT_VERSION || self.loaded_legacy {
            return Err("Upgrade a copy of this project before confirming device settings".into());
        }
        if !(1..=1_000_000).contains(&s_max) {
            return Err("Controller power maximum must be between 1 and 1,000,000".into());
        }
        let mut candidate = self.clone();
        candidate
            .jobs
            .iter_mut()
            .find(|job| job.id == job_id)
            .ok_or("Job does not exist")?
            .confirmed_s_max = Some(s_max);
        candidate.validate()?;
        Ok(candidate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_is_explicit_scoped_and_preserves_artwork_and_recipes() {
        let source = Document::default();
        assert!(!source.job_machine_confirmed(source.active_job, 1000));
        let confirmed = source
            .with_job_machine_confirmation(source.active_job, 1000)
            .unwrap();
        assert!(confirmed.job_machine_confirmed(source.active_job, 1000));
        assert!(!confirmed.job_machine_confirmed(source.active_job, 255));
        assert_eq!(source.pages, confirmed.pages);
        assert_eq!(source.objects, confirmed.objects);
        assert_eq!(source.layers, confirmed.layers);
        assert_eq!(source.jobs[0].confirmed_s_max, None);
        assert!(source
            .with_job_machine_confirmation(source.active_job, 0)
            .is_err());
        assert!(source
            .with_job_machine_confirmation(u64::MAX, 1000)
            .is_err());
    }

    #[test]
    fn copied_job_preserves_confirmation_but_new_job_does_not_inherit_it() {
        let mut source = Document::default()
            .with_job_machine_confirmation(0, 255)
            .unwrap();
        let copied = source.copy_job(0, "Copy").unwrap();
        assert!(source.job_machine_confirmed(copied, 255));
        let fresh = source.add_job("New").unwrap();
        assert!(!source.job_machine_confirmed(fresh, 255));
        assert!(source.job_machine_confirmed(0, 255));
        source.validate().unwrap();
    }

    #[test]
    fn confirmation_roundtrips_and_legacy_open_never_confirms() {
        let source = Document::default()
            .with_job_machine_confirmation(0, 255)
            .unwrap();
        let bytes = serde_json::to_vec(&source).unwrap();
        let restored: Document = serde_json::from_slice(&bytes).unwrap();
        restored.validate().unwrap();
        assert!(restored.job_machine_confirmed(0, 255));
        let mut legacy = Document {
            version: 20,
            ..Document::default()
        };
        assert!(legacy.with_job_machine_confirmation(0, 1000).is_err());
        assert_eq!(legacy.jobs[0].confirmed_s_max, None);
        legacy.jobs[0].confirmed_s_max = Some(1000);
        assert!(legacy.validate().is_err());
    }
}
