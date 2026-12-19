//! Display-only record of the job being run: nominal progress on its finalized
//! plan, real time without pauses and an estimate. It never drives the machine.
use crate::machine::{LineMap, Progress, RuntimeState};
use crate::preview::ResultData;
use std::time::{Duration, Instant};

/// Motions added to the running totals per observation, so a frame stays short.
const TALLY_STEP: usize = 16_384;
/// The measured pace is trusted only after this much real time and plan share.
const PACE_AFTER: Duration = Duration::from_secs(20);
const PACE_AFTER_SHARE: f64 = 0.01;
const PACE_RANGE: (f64, f64) = (0.5, 4.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Checking,
    Running,
    Paused,
    Finished,
    Interrupted,
}

/// Remaining real seconds: nominal remainder scaled by the measured pace.
pub(super) fn remaining_seconds(nominal_total: f64, nominal_done: f64, real: Duration) -> f64 {
    let left = (nominal_total - nominal_done).max(0.);
    let share = if nominal_total > 0. {
        nominal_done / nominal_total
    } else {
        0.
    };
    let pace = if real >= PACE_AFTER && share >= PACE_AFTER_SHARE && nominal_done > 0. {
        (real.as_secs_f64() / nominal_done).clamp(PACE_RANGE.0, PACE_RANGE.1)
    } else {
        1.
    };
    left * pace
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Tally {
    pub upto: usize,
    pub powered_mm: f64,
    pub travel_mm: f64,
}

pub(super) struct LiveJob {
    pub result: ResultData,
    pub map: Option<LineMap>,
    pub phase: Phase,
    /// Plan motions among the acknowledged lines; zero without a table.
    pub done: usize,
    pub lines: [usize; 2],
    pub tally: Tally,
    /// A diagnostic sample shown without a machine: observations leave it as is.
    pub frozen: bool,
    started: Instant,
    paused: Duration,
    paused_since: Option<Instant>,
    ended: Option<Instant>,
    position: [i32; 2],
}

impl LiveJob {
    pub fn new(result: ResultData, map: Option<LineMap>, now: Instant) -> Self {
        let position = result.plan.initial_position;
        Self {
            result,
            map,
            phase: Phase::Running,
            done: 0,
            lines: [0, 0],
            tally: Tally::default(),
            frozen: false,
            started: now,
            paused: Duration::ZERO,
            paused_since: None,
            ended: None,
            position,
        }
    }

    pub fn plan_id(&self) -> &str {
        &self.result.plan.id
    }

    pub fn is_active(&self) -> bool {
        matches!(self.phase, Phase::Checking | Phase::Running | Phase::Paused)
    }

    /// Follow the runtime. A status for another plan, or any state that is not
    /// this job checking, running or held, ends the record; an ended record never resumes.
    pub fn observe(
        &mut self,
        now: Instant,
        state: RuntimeState,
        plan_id: Option<&str>,
        progress: &Progress,
    ) {
        if self.frozen || !self.is_active() {
            self.advance_tally();
            return;
        }
        let ours = plan_id == Some(self.plan_id());
        if ours && progress.total_lines > 0 {
            self.lines = [
                progress.acknowledged_lines.min(progress.total_lines),
                progress.total_lines,
            ];
            if let Some(map) = &self.map {
                // Acknowledgements never go back; a reset report must not either.
                self.done = self.done.max(map.motions_done(self.lines[0]));
            }
        }
        let next = match state {
            RuntimeState::Starting | RuntimeState::Observing if ours => Phase::Checking,
            RuntimeState::Running if ours => Phase::Running,
            RuntimeState::Holding if ours => Phase::Paused,
            RuntimeState::Complete if ours => Phase::Finished,
            _ => Phase::Interrupted,
        };
        match (self.phase, next) {
            (Phase::Running | Phase::Checking, Phase::Paused) => self.paused_since = Some(now),
            (Phase::Paused, Phase::Running) => self.close_pause(now),
            _ => {}
        }
        if matches!(next, Phase::Finished | Phase::Interrupted) {
            self.close_pause(now);
            self.ended = Some(now);
            if next == Phase::Finished && self.map.is_some() {
                self.done = self.result.plan.count;
            }
        }
        self.phase = next;
        self.advance_tally();
    }

    /// The connection is gone: an active job ends as interrupted.
    pub fn observe_disconnected(&mut self, now: Instant) {
        if self.is_active() && !self.frozen {
            self.close_pause(now);
            self.ended = Some(now);
            self.phase = Phase::Interrupted;
        }
        self.advance_tally();
    }

    fn close_pause(&mut self, now: Instant) {
        if let Some(since) = self.paused_since.take() {
            self.paused += now.saturating_duration_since(since);
        }
    }

    fn advance_tally(&mut self) {
        let plan = &self.result.plan;
        let target = self.done.min(plan.count);
        let end = target.min(self.tally.upto + TALLY_STEP);
        for index in self.tally.upto..end {
            let Ok(motion) = plan.motion(index) else {
                break;
            };
            let length = (f64::from(motion.end[0]) - f64::from(self.position[0]))
                .hypot(f64::from(motion.end[1]) - f64::from(self.position[1]))
                / 1000.;
            if motion.power > 0 {
                self.tally.powered_mm += length;
            } else {
                self.tally.travel_mm += length;
            }
            self.position = motion.end;
            self.tally.upto = index + 1;
        }
    }

    /// Whether the running totals still trail the acknowledged motions.
    pub fn tally_pending(&self) -> bool {
        self.tally.upto < self.done.min(self.result.plan.count)
    }

    pub fn paused(&self, now: Instant) -> Duration {
        self.paused
            + self
                .paused_since
                .map_or(Duration::ZERO, |since| now.saturating_duration_since(since))
    }

    /// Real time spent working: wall time without pauses.
    pub fn elapsed(&self, now: Instant) -> Duration {
        let end = self.ended.unwrap_or(now);
        end.saturating_duration_since(self.started)
            .saturating_sub(self.paused(end))
    }

    pub fn nominal_done(&self) -> f64 {
        self.result.plan.seconds_at_motion(self.done)
    }

    /// Share of the plan's nominal time already executed, when it is known.
    pub fn fraction(&self) -> Option<f64> {
        self.map.as_ref()?;
        let total = self.result.plan.seconds;
        Some(if self.phase == Phase::Finished {
            1.
        } else if total > 0. {
            (self.nominal_done() / total).clamp(0., 0.999_999)
        } else {
            0.
        })
    }

    /// Estimated real seconds left; absent without a table or once ended.
    pub fn remaining(&self, now: Instant) -> Option<f64> {
        self.map.as_ref()?;
        self.is_active().then(|| {
            remaining_seconds(
                self.result.plan.seconds,
                self.nominal_done(),
                self.elapsed(now),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Document, Geometry};
    use crate::machine::ProgramSource;
    use crate::processing::{coordinate_policy::CoordinatePolicy, MachineExportProfile};
    use std::sync::atomic::AtomicBool;

    fn job() -> (LiveJob, usize, Instant) {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let mut document = Document::default();
        document.add("A", Geometry::Rectangle, [10.0, 10.0], [30.0, 20.0]);
        document.add("B", Geometry::Rectangle, [60.0, 10.0], [30.0, 20.0]);
        let result = crate::preview::calculate(document, cancel.clone()).unwrap();
        let bound = result
            .plan
            .export_for_machine(
                &MachineExportProfile {
                    air: Default::default(),
                    origin: crate::machine::OriginCorner::LowerLeft,
                    policy: CoordinatePolicy::DeclaredBounds,
                    s_max: 1000,
                    workspace_mm: [400., 400.],
                },
                &cancel,
            )
            .unwrap();
        let program = ProgramSource::admit(bound.bytes.clone(), &cancel).unwrap();
        let total = program.metadata().line_count as usize;
        let map = LineMap::build(&program, result.plan.count, &cancel)
            .unwrap()
            .unwrap();
        let now = Instant::now();
        (LiveJob::new(result, Some(map), now), total, now)
    }

    fn progress(acknowledged: usize, total: usize) -> Progress {
        Progress {
            total_lines: total,
            fully_written_lines: total,
            acknowledged_lines: acknowledged,
            reserved_rx_bytes: 0,
        }
    }

    #[test]
    fn the_estimate_uses_the_plan_until_the_pace_is_measured_then_scales_it() {
        // Too early: nominal remainder as it is.
        assert_eq!(remaining_seconds(100., 0.5, Duration::from_secs(30)), 99.5);
        assert_eq!(remaining_seconds(100., 10., Duration::from_secs(5)), 90.);
        // Twice as slow as nominal: the remainder doubles.
        assert_eq!(remaining_seconds(100., 20., Duration::from_secs(40)), 160.);
        // An absurd pace is bounded both ways.
        assert_eq!(remaining_seconds(100., 20., Duration::from_secs(400)), 320.);
        assert_eq!(remaining_seconds(100., 50., Duration::from_secs(20)), 25.);
        assert_eq!(remaining_seconds(100., 100., Duration::from_secs(90)), 0.);
        assert_eq!(remaining_seconds(0., 0., Duration::from_secs(90)), 0.);
    }

    #[test]
    fn progress_follows_time_pauses_do_not_count_and_completion_is_final() {
        let (mut job, total, start) = job();
        let id = job.plan_id().to_owned();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        job.observe(at(0), RuntimeState::Running, Some(&id), &progress(0, total));
        assert_eq!(job.fraction(), Some(0.));
        job.observe(
            at(10),
            RuntimeState::Running,
            Some(&id),
            &progress(total / 2, total),
        );
        let half = job.fraction().unwrap();
        assert!(half > 0. && half < 1.);
        assert_eq!(job.elapsed(at(10)), Duration::from_secs(10));
        // A hold stops the clock; the estimate does not grow while held.
        job.observe(
            at(10),
            RuntimeState::Holding,
            Some(&id),
            &progress(total / 2, total),
        );
        assert_eq!(job.phase, Phase::Paused);
        let held = job.remaining(at(10)).unwrap();
        assert_eq!(job.remaining(at(70)).unwrap(), held);
        assert_eq!(job.elapsed(at(70)), Duration::from_secs(10));
        assert_eq!(job.paused(at(70)), Duration::from_secs(60));
        job.observe(
            at(70),
            RuntimeState::Running,
            Some(&id),
            &progress(total / 2, total),
        );
        assert_eq!(job.elapsed(at(75)), Duration::from_secs(15));
        // A stale lower count never moves progress back.
        job.observe(
            at(76),
            RuntimeState::Running,
            Some(&id),
            &progress(1, total),
        );
        assert_eq!(job.fraction().unwrap(), half);
        job.observe(
            at(79),
            RuntimeState::Running,
            Some(&id),
            &progress(total, total),
        );
        assert!(job.fraction().unwrap() < 1.);
        job.observe(
            at(80),
            RuntimeState::Complete,
            Some(&id),
            &progress(total, total),
        );
        assert_eq!(job.phase, Phase::Finished);
        assert_eq!(job.fraction(), Some(1.));
        assert_eq!(job.remaining(at(80)), None);
        assert_eq!(job.elapsed(at(500)), Duration::from_secs(20));
        // Later states cannot revive it.
        job.observe(
            at(90),
            RuntimeState::Running,
            Some(&id),
            &progress(0, total),
        );
        assert_eq!(job.phase, Phase::Finished);
        while job.tally_pending() {
            job.observe(at(91), RuntimeState::Ready, None, &progress(0, 0));
        }
        let plan = &job.result.plan;
        assert!((job.tally.powered_mm - plan.powered_length_mm).abs() < 1e-6);
        assert!((job.tally.travel_mm - plan.travel_length_mm).abs() < 1e-6);
    }

    #[test]
    fn stop_alarm_or_another_plan_interrupt_without_claiming_completion() {
        for (state, plan) in [
            (RuntimeState::Stopping, true),
            (RuntimeState::Alarm, true),
            (RuntimeState::Ready, true),
            (RuntimeState::Running, false),
        ] {
            let (mut job, total, start) = job();
            let id = job.plan_id().to_owned();
            job.observe(start, RuntimeState::Running, Some(&id), &progress(3, total));
            let other = "0".repeat(64);
            job.observe(
                start + Duration::from_secs(4),
                state,
                Some(if plan { &id } else { &other }),
                &progress(3, total),
            );
            assert_eq!(job.phase, Phase::Interrupted, "{state:?}");
            assert!(job.fraction().unwrap() < 1.);
            assert_eq!(job.remaining(start + Duration::from_secs(9)), None);
        }
    }

    #[test]
    fn without_a_line_table_lines_are_reported_but_no_plan_progress_is_invented() {
        let (mut job, total, start) = job();
        job.map = None;
        let id = job.plan_id().to_owned();
        job.observe(start, RuntimeState::Running, Some(&id), &progress(5, total));
        assert_eq!(job.lines, [5, total]);
        assert_eq!(job.done, 0);
        assert_eq!(job.fraction(), None);
        assert_eq!(job.remaining(start), None);
    }
}
