//! Transient observed task state; never a document mutation authority.
use crate::document::Document;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub title: String,
    pub expected_result: String,
    pub depends_on: Vec<usize>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Directive {
    Begin {
        goal: String,
        constraints: Vec<String>,
        steps: Vec<Step>,
    },
    Step {
        index: usize,
    },
    Repair {
        index: usize,
    },
    Verify {
        checks: Vec<Check>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub step: usize,
    pub assertion: Assertion,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Assertion {
    ObjectCount {
        expected: usize,
    },
    JobCount {
        expected: usize,
    },
    PageCount {
        expected: usize,
    },
    PageJob {
        page_id: u64,
        job_id: u64,
    },
    Bounds {
        object_id: u64,
        bounds_mm: [f64; 4],
        tolerance_mm: f64,
    },
    ObjectPage {
        object_id: u64,
        page_id: Option<u64>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Planned,
    Running,
    Proposed,
    Applied,
    Verified,
    Failed,
    Cancelled,
}

impl Status {
    pub fn key(self) -> &'static str {
        match self {
            Self::Planned => "chat.plan.planned",
            Self::Running => "chat.plan.running",
            Self::Proposed => "chat.plan.proposed",
            Self::Applied => "chat.plan.applied",
            Self::Verified => "chat.plan.verified",
            Self::Failed => "chat.plan.failed",
            Self::Cancelled => "chat.plan.cancelled",
        }
    }
    fn applied(self) -> bool {
        matches!(self, Self::Applied | Self::Verified)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObservedStep {
    pub definition: Step,
    pub status: Status,
    pub receipt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_receipts: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub goal: String,
    pub constraints: Vec<String>,
    pub steps: Vec<ObservedStep>,
    pub active: Option<usize>,
    pub checks: Vec<(Check, bool)>,
    pub verification: Option<(usize, usize)>,
}

impl Directive {
    pub fn validate(&self) -> Result<(), String> {
        fn text(value: &str) -> bool {
            !value.trim().is_empty() && value.len() <= 2048
        }
        match self {
            Self::Begin {
                goal,
                constraints,
                steps,
            } => {
                if !text(goal)
                    || constraints.len() > 32
                    || constraints.iter().any(|s| !text(s))
                    || steps.is_empty()
                    || steps.len() > 32
                {
                    return Err("Invalid task plan size or text".into());
                }
                for (index, step) in steps.iter().enumerate() {
                    let unique: std::collections::HashSet<_> = step.depends_on.iter().collect();
                    if !text(&step.title)
                        || !text(&step.expected_result)
                        || unique.len() != step.depends_on.len()
                        || step
                            .depends_on
                            .iter()
                            .any(|dependency| *dependency >= index)
                    {
                        return Err("Task dependencies must reference unique earlier steps".into());
                    }
                }
            }
            Self::Step { index } | Self::Repair { index } if *index >= 32 => {
                return Err("Invalid task step index".into())
            }
            Self::Verify { checks } => {
                if checks.is_empty() || checks.len() > 128 {
                    return Err("Invalid task check count".into());
                }
                for check in checks {
                    if check.step >= 32 {
                        return Err("Invalid task check step".into());
                    }
                    if let Assertion::Bounds {
                        bounds_mm,
                        tolerance_mm,
                        ..
                    } = &check.assertion
                    {
                        if !tolerance_mm.is_finite()
                            || *tolerance_mm < 0.
                            || bounds_mm.iter().any(|v| !v.is_finite())
                            || bounds_mm[2] < bounds_mm[0]
                            || bounds_mm[3] < bounds_mm[1]
                        {
                            return Err("Task bounds need finite ordered millimetres and nonnegative tolerance".into());
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl State {
    pub fn begin(&mut self, directive: &Directive) -> Result<(), String> {
        directive.validate()?;
        let Directive::Begin {
            goal,
            constraints,
            steps,
        } = directive
        else {
            return Err("Expected a task plan".into());
        };
        if !self.steps.is_empty() {
            return Err("The active task plan cannot be replaced".into());
        }
        self.goal = goal.clone();
        self.constraints = constraints.clone();
        self.steps = steps
            .iter()
            .cloned()
            .map(|definition| ObservedStep {
                definition,
                status: Status::Planned,
                receipt_id: None,
                prior_receipts: Vec::new(),
            })
            .collect();
        Ok(())
    }
    pub fn activate(&mut self, index: usize) -> Result<(), String> {
        if self.active.is_some() {
            return Err("A task step is already active".into());
        }
        let step = self.steps.get(index).ok_or("Unknown task step")?;
        if step.status.applied() {
            return Err("Task step already applied; no replay is allowed".into());
        }
        if step
            .definition
            .depends_on
            .iter()
            .any(|id| !self.steps[*id].status.applied())
        {
            return Err("Task step dependencies are not applied".into());
        }
        self.steps[index].status = Status::Running;
        self.active = Some(index);
        Ok(())
    }
    pub fn repair(&mut self, index: usize) -> Result<(), String> {
        if self.active.is_some() {
            return Err("A task step is already active".into());
        }
        let step = self.steps.get(index).ok_or("Unknown repair step")?;
        if step.status != Status::Applied
            || step.receipt_id.is_none()
            || !self
                .checks
                .iter()
                .any(|(check, passed)| check.step == index && !passed)
        {
            return Err(
                "Task repair requires an applied step with an observed failed check".into(),
            );
        }
        self.steps[index].status = Status::Running;
        self.active = Some(index);
        Ok(())
    }
    /// Full immutable definition is retained earlier in the input; updates contain facts only.
    pub fn summary(&self) -> serde_json::Value {
        serde_json::json!({"active":self.active,"steps":self.steps.iter().enumerate().map(|(index,step)|serde_json::json!({"index":index,"status":step.status,"receipt_id":step.receipt_id,"prior_receipt_count":step.prior_receipts.len()})).collect::<Vec<_>>(),"checks":self.checks})
    }
    pub fn proposed(&mut self) {
        if let Some(index) = self.active {
            self.steps[index].status = Status::Proposed;
        }
    }
    pub fn acknowledge(&mut self, receipt_id: String) {
        if let Some(index) = self.active.take() {
            if let Some(previous) = self.steps[index].receipt_id.replace(receipt_id) {
                self.steps[index].prior_receipts.push(previous);
            }
            // Each new observation needs current checks; never replay dependent effects.
            for step in &mut self.steps {
                if step.status == Status::Verified {
                    step.status = Status::Applied;
                }
            }
            self.steps[index].status = Status::Applied;
            self.checks.clear();
        }
    }
    pub fn interrupt(&mut self, cancelled: bool) {
        self.verification = None;
        if let Some(index) = self.active.take() {
            self.steps[index].status = if self.steps[index].receipt_id.is_some() {
                Status::Applied
            } else if cancelled {
                Status::Cancelled
            } else {
                Status::Failed
            };
        }
    }
    pub fn resume(&mut self) {
        self.active = None;
        self.verification = None;
        for step in &mut self.steps {
            if matches!(
                step.status,
                Status::Failed | Status::Cancelled | Status::Running | Status::Proposed
            ) {
                step.status = if step.receipt_id.is_some() {
                    Status::Applied
                } else {
                    Status::Planned
                };
            }
        }
    }
    pub fn verified(&self) -> bool {
        !self.steps.is_empty()
            && self
                .steps
                .iter()
                .all(|step| step.status == Status::Verified)
    }
    #[cfg(test)]
    pub fn verify(
        &mut self,
        checks: &[Check],
        document: &Document,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(), String> {
        self.verify_with_progress(checks, document, cancel, None)
    }
    pub fn verify_with_progress(
        &mut self,
        checks: &[Check],
        document: &Document,
        cancel: &std::sync::atomic::AtomicBool,
        progress: Option<&dyn Fn(usize, usize)>,
    ) -> Result<(), String> {
        Directive::Verify {
            checks: checks.to_vec(),
        }
        .validate()?;
        if self.active.is_some()
            || checks.iter().any(|check| {
                self.steps
                    .get(check.step)
                    .is_none_or(|s| !s.status.applied())
            })
        {
            return Err("Task checks require actual applied steps".into());
        }
        let mut observed = Vec::with_capacity(checks.len());
        if let Some(progress) = progress {
            progress(0, checks.len());
        }
        for check in checks {
            if cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Err("Task verification cancelled".into());
            }
            observed.push((check.clone(), check.assertion.evaluate(document, cancel)?));
            if let Some(progress) = progress {
                progress(observed.len(), checks.len());
            }
        }
        self.checks = observed;
        for (index, step) in self.steps.iter_mut().enumerate() {
            let checks: Vec<_> = self
                .checks
                .iter()
                .filter(|(check, _)| check.step == index)
                .collect();
            if step.status.applied() {
                step.status = if !checks.is_empty() && checks.iter().all(|(_, passed)| *passed) {
                    Status::Verified
                } else {
                    Status::Applied
                };
            }
        }
        Ok(())
    }
}

impl Assertion {
    fn evaluate(
        &self,
        document: &Document,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<bool, String> {
        match self {
            Self::ObjectCount { expected } => return Ok(document.objects.len() == *expected),
            Self::JobCount { expected } => return Ok(document.jobs.len() == *expected),
            Self::PageCount { expected } => return Ok(document.pages.len() == *expected),
            Self::PageJob { page_id, job_id } => {
                return Ok(document
                    .pages
                    .iter()
                    .any(|page| page.id == *page_id && page.job_id == *job_id))
            }
            _ => {}
        }
        let object_id = match self {
            Self::Bounds { object_id, .. } | Self::ObjectPage { object_id, .. } => *object_id,
            _ => unreachable!(),
        };
        let mut found = None;
        for (index, object) in document.objects.iter().enumerate() {
            if index % 256 == 0 && cancel.load(std::sync::atomic::Ordering::Acquire) {
                return Err("Task verification cancelled".into());
            }
            if object.id == object_id {
                found = Some(object);
                break;
            }
        }
        let Some(object) = found else {
            return Ok(false);
        };
        Ok(match self {
            Self::ObjectPage { page_id, .. } => object.location.page_id() == *page_id,
            Self::Bounds {
                bounds_mm,
                tolerance_mm,
                ..
            } => {
                let b = object.bounds();
                [b.x0, b.y0, b.x1, b.y1]
                    .iter()
                    .zip(bounds_mm)
                    .all(|(a, b)| (a - b).abs() <= *tolerance_mm)
            }
            _ => unreachable!(),
        })
    }
}

pub fn schema() -> serde_json::Value {
    use super::chat_schema::object;
    use serde_json::json;
    let integer = json!({"type":"integer","minimum":0});
    let text = json!({"type":"string","minLength":1,"maxLength":2048});
    let kind = |value: &str| json!({"type":"string","enum":[value]});
    let assertion = json!({"anyOf":[
        object(vec![("kind",kind("object_count")),("expected",integer.clone())]),
        object(vec![("kind",kind("job_count")),("expected",integer.clone())]),
        object(vec![("kind",kind("page_count")),("expected",integer.clone())]),
        object(vec![("kind",kind("page_job")),("page_id",integer.clone()),("job_id",integer.clone())]),
        object(vec![("kind",kind("bounds")),("object_id",integer.clone()),("bounds_mm",json!({"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4})),("tolerance_mm",json!({"type":"number","minimum":0}))]),
        object(vec![("kind",kind("object_page")),("object_id",integer.clone()),("page_id",json!({"anyOf":[integer.clone(),{"type":"null"}]}))])
    ]});
    json!({"anyOf":[{"type":"null"},
        object(vec![("kind",kind("begin")),("goal",text.clone()),("constraints",json!({"type":"array","maxItems":32,"items":text.clone()})),("steps",json!({"type":"array","minItems":1,"maxItems":32,"items":object(vec![("title",text.clone()),("expected_result",text),("depends_on",json!({"type":"array","items":integer.clone()}))])}))]),
        object(vec![("kind",kind("step")),("index",integer.clone())]),
        object(vec![("kind",kind("repair")),("index",integer.clone())]),
        object(vec![("kind",kind("verify")),("checks",json!({"type":"array","minItems":1,"maxItems":128,"items":object(vec![("step",integer),("assertion",assertion)])}))])
    ]})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan() -> Directive {
        Directive::Begin {
            goal: "Move and inspect".into(),
            constraints: vec!["Keep peer".into()],
            steps: vec![
                Step {
                    title: "Move".into(),
                    expected_result: "Moved4mm".into(),
                    depends_on: vec![],
                },
                Step {
                    title: "Inspect".into(),
                    expected_result: "Two objects".into(),
                    depends_on: vec![0],
                },
            ],
        }
    }
    #[test]
    fn task_plan_rejects_cycles_forward_dependencies_and_forged_status() {
        for dependencies in [vec![0], vec![1], vec![2], vec![0, 0]] {
            let mut p = plan();
            let Directive::Begin { steps, .. } = &mut p else {
                unreachable!()
            };
            steps[0].depends_on = dependencies;
            let mut state = State::default();
            assert!(state.begin(&p).is_err());
            assert!(state.steps.is_empty());
        }
        assert!(serde_json::from_str::<Directive>(
            r#"{"kind":"step","index":0,"status":"applied"}"#
        )
        .is_err());
    }
    #[test]
    fn task_plan_only_observed_receipts_unlock_dependencies_and_retry_never_replays_success() {
        let mut state = State::default();
        state.begin(&plan()).unwrap();
        assert!(state.activate(1).is_err());
        state.activate(0).unwrap();
        state.proposed();
        assert_eq!(state.steps[0].status, Status::Proposed);
        assert!(state.steps[0].receipt_id.is_none());
        state.acknowledge("host-actual-1".into());
        assert!(state.activate(0).is_err());
        state.activate(1).unwrap();
        state.interrupt(true);
        assert_eq!(state.steps[1].status, Status::Cancelled);
        state.resume();
        assert_eq!(state.steps[0].status, Status::Applied);
        assert_eq!(state.steps[1].status, Status::Planned);
        assert!(state.activate(0).is_err());
        state.activate(1).unwrap();
        state.interrupt(false);
        assert_eq!(state.steps[1].status, Status::Failed);
    }
    #[test]
    fn task_plan_checks_use_actual_geometry_and_coverage_never_model_claims() {
        let mut document = Document::default();
        let id = document.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let mut state = State::default();
        state.begin(&plan()).unwrap();
        let count = Check {
            step: 0,
            assertion: Assertion::ObjectCount { expected: 1 },
        };
        assert!(state
            .verify(
                std::slice::from_ref(&count),
                &document,
                &std::sync::atomic::AtomicBool::new(false)
            )
            .is_err());
        state.activate(0).unwrap();
        state.acknowledge("a".into());
        state.activate(1).unwrap();
        state.acknowledge("read-b".into());
        state
            .verify(
                std::slice::from_ref(&count),
                &document,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert!(!state.verified());
        let wrong = Check {
            step: 1,
            assertion: Assertion::Bounds {
                object_id: id,
                bounds_mm: [14., 20., 44., 60.],
                tolerance_mm: 0.0001,
            },
        };
        state
            .verify(
                &[count.clone(), wrong],
                &document,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert!(!state.verified());
        assert!(!state.checks[1].1);
        let correct = Check {
            step: 1,
            assertion: Assertion::Bounds {
                object_id: id,
                bounds_mm: [10., 20., 40., 60.],
                tolerance_mm: 0.0001,
            },
        };
        state
            .verify(
                &[
                    count,
                    correct,
                    Check {
                        step: 1,
                        assertion: Assertion::ObjectPage {
                            object_id: id,
                            page_id: Some(0),
                        },
                    },
                ],
                &document,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert!(state.verified());
        document.objects.clear();
        let checks = state
            .checks
            .iter()
            .map(|(c, _)| c.clone())
            .collect::<Vec<_>>();
        state
            .verify(
                &checks,
                &document,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
        assert!(!state.verified());
    }
    #[test]
    fn task_plan_bounds_reject_nonfinite_negative_tolerance_and_reversed_extents() {
        for (bounds_mm, tolerance_mm) in [
            ([0., 0., 1., 1.], -1.),
            ([0., 0., f64::NAN, 1.], 0.),
            ([2., 0., 1., 1.], 0.),
        ] {
            assert!(Directive::Verify {
                checks: vec![Check {
                    step: 0,
                    assertion: Assertion::Bounds {
                        object_id: 1,
                        bounds_mm,
                        tolerance_mm
                    }
                }]
            }
            .validate()
            .is_err());
        }
    }
    #[test]
    fn task_repair_requires_failure_and_cancel_retains_original_receipt() {
        let document = Document::default();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut state = State::default();
        state.begin(&plan()).unwrap();
        state.activate(0).unwrap();
        state.acknowledge("original".into());
        assert!(state.repair(0).is_err());
        state
            .verify(
                &[Check {
                    step: 0,
                    assertion: Assertion::ObjectCount { expected: 1 },
                }],
                &document,
                &cancel,
            )
            .unwrap();
        assert!(!state.checks[0].1);
        state.repair(0).unwrap();
        state.proposed();
        state.interrupt(true);
        state.resume();
        assert_eq!(state.steps[0].status, Status::Applied);
        assert_eq!(state.steps[0].receipt_id.as_deref(), Some("original"));
        assert!(state.activate(0).is_err());
        state.repair(0).unwrap();
        state.acknowledge("correction".into());
        assert_eq!(state.steps[0].prior_receipts, vec!["original"]);
        assert_eq!(state.steps[0].receipt_id.as_deref(), Some("correction"));
        assert!(state.checks.is_empty());
        assert!(state.repair(0).is_err());
        state.acknowledge("duplicate-ack".into());
        assert_eq!(state.steps[0].prior_receipts.len(), 1);
    }
    #[test]
    fn task_native_job_page_checks_and_cancelled_progress_preserve_evidence() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut document = Document::default();
        let job = document.add_job("Second").unwrap();
        let page = document
            .add_page(job, "Extra", [100., 80.], [0., 0.])
            .unwrap();
        let mut state = State::default();
        state.begin(&plan()).unwrap();
        state.activate(0).unwrap();
        state.acknowledge("host".into());
        let checks = vec![
            Check {
                step: 0,
                assertion: Assertion::JobCount { expected: 2 },
            },
            Check {
                step: 0,
                assertion: Assertion::PageCount { expected: 3 },
            },
            Check {
                step: 0,
                assertion: Assertion::PageJob {
                    page_id: page,
                    job_id: job,
                },
            },
            Check {
                step: 0,
                assertion: Assertion::PageJob {
                    page_id: page,
                    job_id: 0,
                },
            },
        ];
        let cancel = AtomicBool::new(false);
        let events = std::cell::RefCell::new(Vec::new());
        state
            .verify_with_progress(
                &checks,
                &document,
                &cancel,
                Some(&|done, total| events.borrow_mut().push((done, total))),
            )
            .unwrap();
        assert_eq!(
            *events.borrow(),
            vec![(0, 4), (1, 4), (2, 4), (3, 4), (4, 4)]
        );
        assert_eq!(
            state
                .checks
                .iter()
                .map(|(_, passed)| *passed)
                .collect::<Vec<_>>(),
            vec![true, true, true, false]
        );
        let prior = state.clone();
        let error = state.verify_with_progress(
            &checks,
            &document,
            &cancel,
            Some(&|done, _| {
                if done == 1 {
                    cancel.store(true, Ordering::Release)
                }
            }),
        );
        assert!(error.unwrap_err().contains("cancelled"));
        assert_eq!(state, prior);
    }
    #[test]
    fn task_compact_updates_do_not_repeat_or_remove_immutable_definitions() {
        let mut directive = plan();
        let Directive::Begin {
            goal,
            steps,
            constraints,
        } = &mut directive
        else {
            unreachable!()
        };
        *goal = "Unique task definition ".repeat(70);
        *constraints = vec!["Preserve original source ".repeat(60)];
        for step in steps {
            step.expected_result = "Precise declared result ".repeat(60);
        }
        let mut state = State::default();
        state.begin(&directive).unwrap();
        state.activate(0).unwrap();
        state.acknowledge("actual-receipt".into());
        let full = serde_json::to_string(&state).unwrap();
        let summary = state.summary().to_string();
        assert!(!summary.contains("expected_result"));
        assert!(!summary.contains("Unique task definition"));
        assert!(summary.contains("actual-receipt"));
        assert!(full.contains("Unique task definition"));
        assert!(summary.len() * 4 < full.len());
        println!(
            "task_context full_bytes={} update_bytes={}",
            full.len(),
            summary.len()
        );
    }
}
