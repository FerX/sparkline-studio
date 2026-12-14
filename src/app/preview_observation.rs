//! Diagnostic observations only; never authorize result adoption or machine motion.
use std::{sync::Mutex, time::Instant};

pub(super) fn terminal_outcome<T>(result: &Result<T, String>) -> &'static str {
    match result {
        Ok(_) => "success",
        Err(error) if error == "Cancelled" || error.ends_with(": Cancelled") => "cancelled",
        Err(_) => "error",
    }
}

pub(super) struct Observation {
    started: Instant,
    events: Mutex<Events>,
}
#[derive(Default)]
struct Events {
    cancel_requested: Option<Instant>,
    worker_terminal: Option<(Instant, &'static str)>,
    milestones: std::collections::BTreeMap<&'static str, Instant>,
}
impl Default for Observation {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            events: Mutex::new(Events::default()),
        }
    }
}
impl Observation {
    pub(super) fn milestone(&self, name: &'static str) -> bool {
        if let Ok(mut events) = self.events.lock() {
            if let std::collections::btree_map::Entry::Vacant(entry) = events.milestones.entry(name)
            {
                entry.insert(Instant::now());
                return true;
            }
        }
        false
    }
    pub(super) fn cancel_requested(&self) {
        if let Ok(mut events) = self.events.lock() {
            events.cancel_requested.get_or_insert_with(Instant::now);
        }
    }
    pub(super) fn worker_terminal(&self, outcome: &'static str) {
        if let Ok(mut events) = self.events.lock() {
            events
                .worker_terminal
                .get_or_insert_with(|| (Instant::now(), outcome));
        }
    }
    pub(super) fn snapshot(&self, adoption_outcome: &'static str) -> serde_json::Value {
        let Ok(events) = self.events.lock() else {
            return serde_json::json!({"adoption_outcome":adoption_outcome,"timing_available":false});
        };
        let offset = |at: Instant| {
            at.checked_duration_since(self.started)
                .map(|d| d.as_secs_f64() * 1000.)
        };
        let latency = events
            .cancel_requested
            .and_then(|request| {
                events
                    .worker_terminal
                    .and_then(|(terminal, _)| terminal.checked_duration_since(request))
            })
            .map(|d| d.as_secs_f64() * 1000.);
        serde_json::json!({
            "milestones_ms":events.milestones.iter().map(|(name,at)|(*name,offset(*at))).collect::<std::collections::BTreeMap<_,_>>(),
            "adoption_outcome":adoption_outcome,
            "cancel_requested_ms":events.cancel_requested.and_then(offset),
            "worker_terminal_ms":events.worker_terminal.and_then(|(at,_)|offset(at)),
            "worker_outcome":events.worker_terminal.map(|(_,outcome)|outcome),
            "cancel_to_worker_terminal_ms":latency,
            "timing_available":events.worker_terminal.is_some(),
            "scope":"Monotonic worker timing; excludes UI event delivery, paint and compositor latency"
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn terminal_classification_keeps_real_failures_distinct_from_cancel_248() {
        assert_eq!(terminal_outcome(&Ok::<_, String>(())), "success");
        assert_eq!(
            terminal_outcome(&Err::<(), _>("Cancelled".into())),
            "cancelled"
        );
        assert_eq!(
            terminal_outcome(&Err::<(), _>("Layer / stage: Cancelled".into())),
            "cancelled"
        );
        assert_eq!(
            terminal_outcome(&Err::<(), _>("Invalid geometry".into())),
            "error"
        );
    }

    #[test]
    fn receipt_measures_worker_boundary_and_preserves_first_request() {
        let start = Instant::now();
        let observation = Observation {
            started: start,
            events: Mutex::new(Events {
                cancel_requested: Some(start + Duration::from_millis(10)),
                worker_terminal: Some((start + Duration::from_millis(17), "error")),
                ..Default::default()
            }),
        };
        observation.cancel_requested();
        let receipt = observation.snapshot("cancelled");
        assert_eq!(receipt["cancel_to_worker_terminal_ms"], 7.);
        assert_eq!(receipt["cancel_requested_ms"], 10.);
        assert_eq!(receipt["worker_outcome"], "error");
        assert_eq!(receipt["adoption_outcome"], "cancelled");
    }
    #[test]
    fn completed_before_cancel_is_not_negative_latency_or_paint_proof() {
        let start = Instant::now();
        let observation = Observation {
            started: start,
            events: Mutex::new(Events {
                cancel_requested: Some(start + Duration::from_millis(20)),
                worker_terminal: Some((start + Duration::from_millis(17), "success")),
                ..Default::default()
            }),
        };
        assert!(observation.snapshot("cancelled")["cancel_to_worker_terminal_ms"].is_null());
        let missing = Observation::default().snapshot("disconnected");
        assert_eq!(missing["timing_available"], false);
        assert!(missing["worker_terminal_ms"].is_null());
    }
}
