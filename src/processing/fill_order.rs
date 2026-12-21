//! Compare complete scan routes within one stage before final plan packing.
use super::*;
use fill::FillOrder;

pub(super) struct Scan<'a> {
    pub doc: &'a Document,
    pub layer: &'a Layer,
    pub stage: &'a ProcessingStage,
    pub paths: &'a [BezPath],
    pub objects: &'a [&'a crate::document::Object],
    pub settings: &'a path_optimization::OptimizationSettings,
    pub bucket: ExecutionBucket,
    pub feed: u32,
    pub power: u32,
    pub stable: u64,
    pub cancel: &'a AtomicBool,
}

/// A route-specific limit can exclude one order. Invalid artwork or cancellation
/// must abort the complete operation even if another order was already prepared.
enum CandidateError {
    Unavailable(String),
    Failed(String),
}

impl CandidateError {
    fn message(self) -> String {
        match self {
            Self::Unavailable(detail) | Self::Failed(detail) => detail,
        }
    }
}

impl From<String> for CandidateError {
    fn from(detail: String) -> Self {
        if detail == PAGE_MOTION_ERROR || detail == resources::EXCEEDED {
            Self::Unavailable(detail)
        } else {
            Self::Failed(detail)
        }
    }
}

impl Scan<'_> {
    pub(super) fn choose(
        &self,
        previous: Option<&PreparedUnit>,
        placement: Option<&placement::Placement>,
        retained: usize,
    ) -> Result<Vec<PreparedUnit>, String> {
        let order = self.stage.recipe.fill.order;
        let manual = |order| {
            self.candidate(order, retained)
                .map(|(units, _)| units)
                .map_err(CandidateError::message)
        };
        if self.stage.recipe.fill.method == FillMethod::Pattern {
            return manual(FillOrder::Individual);
        }
        if order != FillOrder::Automatic {
            return manual(order);
        }
        let (together, occupied) = match self.candidate(FillOrder::Together, retained) {
            Ok(candidate) => candidate,
            Err(CandidateError::Unavailable(_)) => return manual(FillOrder::Individual),
            Err(CandidateError::Failed(error)) => return Err(error),
        };
        if self
            .paths
            .iter()
            .flat_map(|p| p.elements())
            .filter(|el| matches!(el, PathEl::ClosePath))
            .nth(1)
            .is_none()
        {
            return Ok(together);
        }
        let start = match previous {
            Some(unit) => unit.run.route.exit,
            None => route_context::resolve(&together, placement, self.cancel)?.0,
        };
        let joint_seconds = self.seconds(&together, start, occupied)?;
        let (individual, occupied) = match self.candidate(FillOrder::Individual, occupied) {
            Ok(candidate) => candidate,
            Err(CandidateError::Unavailable(_)) => return Ok(together),
            Err(CandidateError::Failed(error)) => return Err(error),
        };
        let separate_seconds = self.seconds(&individual, start, occupied)?;
        Ok(if separate_seconds + 1e-9 < joint_seconds {
            individual
        } else {
            together
        })
    }

    fn seconds(
        &self,
        units: &[PreparedUnit],
        start: GridPoint,
        occupied: usize,
    ) -> Result<f64, String> {
        let mut current = start;
        let mut seconds = 0.;
        let mut measure = |unit: &PreparedUnit| -> Result<(), String> {
            let PreparedPayload::Fixed { entry, steps, .. } = &unit.payload else {
                return Err("Expected a fixed scan route".into());
            };
            seconds += dist(current, *entry) / 1000. / RAPID_MM_MIN * 60.;
            current = *entry;
            for (index, step) in steps.iter().enumerate() {
                if index.is_multiple_of(4096) && self.cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let step = step?;
                seconds += duration(current, step);
                current = step.end;
            }
            Ok(())
        };
        if self.settings.enabled && units.len() > 1 {
            let remaining = resources::available(&[
                occupied,
                resources::bytes(units.len(), std::mem::size_of::<AtomicRun>())?,
            ])?;
            let defaults = path_optimization::OptimizationLimits::default();
            let input = path_optimization::OptimizationInput {
                start,
                runs: units.iter().map(|unit| unit.run.clone()).collect(),
                settings: self.settings.clone(),
                limits: path_optimization::OptimizationLimits {
                    max_scratch_bytes: remaining.min(defaults.max_scratch_bytes),
                    ..defaults
                },
            };
            for ordered in path_optimization::optimize(&input, self.cancel)?.ordered {
                measure(&units[ordered.input_index])?;
            }
        } else {
            for unit in units {
                measure(unit)?;
            }
        }
        Ok(seconds)
    }

    fn candidate(
        &self,
        order: FillOrder,
        retained: usize,
    ) -> Result<(Vec<PreparedUnit>, usize), CandidateError> {
        let Self {
            doc,
            layer,
            stage,
            objects,
            settings,
            feed,
            power,
            cancel,
            mut stable,
            ..
        } = *self;
        let page = doc.page_size();
        let l = &stage.recipe;
        let mut spec = l.fill.clone();
        spec.order = order;
        let mut units = Vec::new();
        let mut memory = PreparedMemory::default();
        let mut occupied = retained;
        let shared_source_id = objects.first().map_or(stable, |o| o.id);
        let shared_priority = objects
            .iter()
            .filter_map(|object| settings.priorities.get(&object.id))
            .copied()
            .max()
            .unwrap_or(0);
        let proposal = fill::generate(self.paths, &spec, 0.01, cancel).map_err(|error| {
            if matches!(error, fill::FillError::WorkLimit(_)) {
                return CandidateError::Unavailable(stage_error(layer, stage, error));
            }
            CandidateError::Failed(match fill_contact_detail(objects, &error) {
                Some(detail) => stage_error(layer, stage, detail),
                None => stage_error(layer, stage, error),
            })
        })?;
        if spec.method == FillMethod::Pattern {
            let count: usize = proposal
                .regions
                .iter()
                .flat_map(|r| &r.sweeps)
                .flat_map(|s| &s.rows)
                .map(|r| r.spans.len())
                .sum();
            if count.saturating_mul(l.passes as usize) > 1_000_000 {
                return Err(CandidateError::Failed(stage_error(
                    layer,
                    stage,
                    "Pattern exceeds the pass limit. Increase tile size or reduce passes.",
                )));
            }
        }
        for region in &proposal.regions {
            let mut captured = Builder::capture(page);
            append_fill_region(
                &mut captured,
                region,
                page[1],
                l.passes,
                feed,
                power,
                cancel,
            )?;
            let source = region.source_path.and_then(|index| objects.get(index));
            let source_id = source.map_or(shared_source_id, |object| object.id);
            let group_id = source.and_then(|object| source_group(doc, object.id));
            let priority = source
                .and_then(|object| settings.priorities.get(&object.id).copied())
                .unwrap_or(shared_priority);
            for (pass, captured, initial_start) in split_capture_by_pass(&captured)? {
                let bucket = ExecutionBucket {
                    pass,
                    ..self.bucket
                };
                push_fixed_unit(
                    &mut units,
                    captured,
                    RunIdentity {
                        stable_id: stable,
                        source_id,
                        group_id,
                        priority,
                    },
                    bucket,
                    UnitProvenance::new(layer, stage, bucket),
                    FixedRouteInput {
                        class: AtomicClass::FillArea,
                        containment_outline: None,
                        initial_start,
                    },
                )?;
                occupied = resources::sum(&[retained, memory.account(&units)?])?;
                resources::admit(&[occupied])?;
                stable += 1;
            }
        }
        Ok((units, occupied))
    }
}
