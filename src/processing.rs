//! Immutable packed plans shared by preview, playback and export.
use crate::cut_settings::{self, BridgeMode, CutSettings, SpanPower};
use crate::document::{
    ArtworkProcessingPolicy, ContentSource, Document, Geometry, Layer, LayerMode, ProcessingStage,
};
use crate::fill::{self, FillMethod, FillRegion};
use crate::geometry_services::{self, LineJoin, PlanarOptions};
use crate::material_contract::ProcessingFamily;
use crate::path_optimization::{
    self, AtomicClass, AtomicRoute, AtomicRun, AtomicRunKind, ExecutionBucket, GridPoint, LineRun,
    RunOrientation,
};
use kurbo::{BezPath, PathEl, Point};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub mod coordinate_policy;
mod serialization;
#[cfg(test)]
mod signed_tests;
use coordinate_policy::CoordinatePolicy;
pub(crate) mod daily_key;
pub mod daily_options;
pub(crate) mod placement;
mod raster;
use raster::{affine_raster, raster_request};
mod fill_order;
pub(crate) mod resources;
mod route_context;
pub mod scope;
pub(crate) mod verification;

const RECORD: usize = 36;
pub(crate) const UNASSIGNED_ARTWORK_ERROR: &str =
    "Assign a processing layer to all visible unassigned artwork before preparing Preview";
pub(crate) const IMAGE_STAGE_REQUIRED: &str = "Enabled Image stage required on layer ";
pub(crate) const VECTOR_STAGE_REQUIRED: &str = "Enabled Line or Fill stage required on layer ";
const STRIDE: usize = 1024;
const MAX_SAMPLES: usize = 40_000_000;

#[derive(Clone, Debug)]
pub struct Plan {
    pub id: String,
    pub data: Vec<u8>,
    pub count: usize,
    pub seconds: f64,
    pub powered_length_mm: f64,
    pub travel_length_mm: f64,
    pub boundaries: Vec<usize>,
    pub provenance: Vec<PlanProvenance>,
    pub final_position: [i32; 2],
    pub initial_position: [i32; 2],
    placement_identity: Option<String>,
    terminal_return: bool,
    pub coordinate_policy: CoordinatePolicy,
    pub display_bounds: [f64; 4],
    pub page: [f64; 2],
    pub thumbnail: Vec<u8>,
    pub thumbnail_size: [usize; 2],
    /// Artwork with holes has contours that touch or cross, so the cutting
    /// order among them is not guaranteed. A note for review, not a refusal.
    pub contour_contact: bool,
    pub(crate) verification: verification::Report,
    checkpoints: Vec<(usize, f64)>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanProvenance {
    pub air_assist: bool,
    pub start_motion: usize,
    pub end_motion: usize,
    pub layer_id: u64,
    pub stage_id: u64,
    pub stage_name: String,
    pub stage_order: u32,
    pub global_repeat: u32,
    pub local_pass: u32,
    pub sub_layer_order: u32,
}

fn plan_id(
    data: &[u8],
    page: [f64; 2],
    boundaries: &[usize],
    provenance: &[PlanProvenance],
    cancel: &AtomicBool,
) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(id(data, page, boundaries, cancel)?);
    for span in provenance {
        hash.update(span.start_motion.to_le_bytes());
        hash.update(span.end_motion.to_le_bytes());
        hash.update(span.layer_id.to_le_bytes());
        if span.air_assist {
            hash.update(b"air-on");
        }
        hash.update(span.stage_id.to_le_bytes());
        hash.update(span.stage_name.len().to_le_bytes());
        hash.update(span.stage_name.as_bytes());
        hash.update(span.stage_order.to_le_bytes());
        hash.update(span.global_repeat.to_le_bytes());
        hash.update(span.local_pass.to_le_bytes());
        hash.update(span.sub_layer_order.to_le_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    pub end: [i32; 2],
    pub kind: u32,
    pub feed: u32,
    pub power: u32,
    pub segment: u32,
    pub pass: u32,
    pub distance: f64,
}
impl Motion {
    fn decode(r: &[u8]) -> Result<Self, String> {
        if r.len() != RECORD {
            return Err("Invalid packed motion size".into());
        }
        Ok(Self {
            end: [
                i32::from_le_bytes(r[0..4].try_into().unwrap()),
                i32::from_le_bytes(r[4..8].try_into().unwrap()),
            ],
            kind: u32::from_le_bytes(r[8..12].try_into().unwrap()),
            feed: u32::from_le_bytes(r[12..16].try_into().unwrap()),
            power: u32::from_le_bytes(r[16..20].try_into().unwrap()),
            segment: u32::from_le_bytes(r[20..24].try_into().unwrap()),
            pass: u32::from_le_bytes(r[24..28].try_into().unwrap()),
            distance: f64::from_le_bytes(r[28..36].try_into().unwrap()),
        })
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct MachineExportProfile {
    pub air: crate::machine::automation::AirPlan,
    pub origin: crate::machine::OriginCorner,
    pub s_max: u32,
    pub workspace_mm: [f64; 2],
    pub policy: CoordinatePolicy,
}
impl MachineExportProfile {
    pub fn fingerprint(&self) -> Result<String, String> {
        if !(1..=1_000_000).contains(&self.s_max)
            || self
                .workspace_mm
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 100_000.)
        {
            return Err("Invalid machine export profile".into());
        }
        let mut hash = Sha256::new();
        hash.update(b"SparkLine machine export G54 lower-left manual v1");
        if self.origin != crate::machine::OriginCorner::LowerLeft {
            hash.update(self.origin.label_key().as_bytes());
        }
        hash.update(self.s_max.to_le_bytes());
        if self.air != Default::default() {
            hash.update([self.air.output as u8]);
            if self.air.whole_job {
                hash.update(b"whole-job-air-v1");
            }
        }
        for value in self.workspace_mm {
            hash.update(value.to_bits().to_le_bytes());
        }
        if self.policy == CoordinatePolicy::ManualPositioning {
            hash.update(b"signed-manual-v1");
        }
        Ok(format!("{:x}", hash.finalize()))
    }

    pub fn external_import_profile(
        &self,
        declared_bounds: bool,
    ) -> crate::gcode_import::ImportProfile {
        crate::gcode_import::ImportProfile {
            air: self.air.output,
            origin: self.origin,
            workspace_mm: self.workspace_mm,
            s_max: self.s_max,
            declared_bounds,
            assumes_g54_page_origin: true,
        }
    }
}
#[derive(Clone, Debug)]
pub struct BoundProgram {
    pub source_plan_id: String,
    pub profile_fingerprint: String,
    pub program_sha256: String,
    pub bytes: std::sync::Arc<Vec<u8>>,
}

pub(crate) struct ExternalProgram {
    pub source_plan_id: String,
    pub profile_fingerprint: String,
    pub program_sha256: String,
    pub bytes: Arc<Vec<u8>>,
    pub start_mm: [f64; 2],
}

/// Admit the exact byte allocation displayed by external G-code review. This is
/// deliberately separate from `Plan::export_for_machine`: imported modal and arc
/// semantics must never pass through SparkLine's generated-plan serializer.
pub(crate) fn admit_external_program(
    review: &crate::gcode_import::ReviewedGcode,
    profile: &MachineExportProfile,
    declared_bounds: bool,
    cancel: &AtomicBool,
) -> Result<ExternalProgram, String> {
    let profile_fingerprint = profile.fingerprint()?;
    review.validate_integrity(&profile.external_import_profile(declared_bounds), cancel)?;
    Ok(ExternalProgram {
        start_mm: review
            .start_mm()
            .ok_or("Reopen the file with a verified G54 position before running")?,
        source_plan_id: review.program_sha256.clone(),
        profile_fingerprint,
        program_sha256: review.program_sha256.clone(),
        bytes: Arc::clone(&review.bytes),
    })
}
impl Plan {
    pub(crate) fn materialized_bytes(&self) -> Result<usize, String> {
        resources::sum(&[
            self.data.capacity(),
            self.thumbnail.capacity(),
            resources::bytes(self.boundaries.capacity(), std::mem::size_of::<usize>())?,
            resources::bytes(
                self.checkpoints.capacity(),
                std::mem::size_of::<(usize, f64)>(),
            )?,
            resources::bytes(
                self.provenance.capacity(),
                std::mem::size_of::<PlanProvenance>(),
            )?,
        ])
    }
    pub fn display_normalized(&self, point: [f64; 2]) -> [f64; 2] {
        [
            (point[0] - self.display_bounds[0]) / (self.display_bounds[2] - self.display_bounds[0]),
            (point[1] - self.display_bounds[1]) / (self.display_bounds[3] - self.display_bounds[1]),
        ]
    }
    pub fn display_world(&self, point: [f64; 2]) -> [f64; 2] {
        [
            self.display_bounds[0] + point[0] * (self.display_bounds[2] - self.display_bounds[0]),
            self.display_bounds[1] + point[1] * (self.display_bounds[3] - self.display_bounds[1]),
        ]
    }
    pub(crate) fn framing_motion_count(&self) -> usize {
        self.count.saturating_sub(usize::from(self.terminal_return))
    }
    pub(crate) fn is_placed(&self) -> bool {
        self.placement_identity.is_some()
    }
    fn checked_id(&self, cancel: &AtomicBool) -> Result<String, String> {
        let base = plan_id(
            &self.data,
            self.page,
            &self.boundaries,
            &self.provenance,
            cancel,
        )?;
        if let Some(identity) = &self.placement_identity {
            let mut hash = Sha256::new();
            hash.update(b"SparkLine finalized placement v1");
            hash.update(base.as_bytes());
            for value in self.initial_position {
                hash.update(value.to_le_bytes());
            }
            hash.update(identity.as_bytes());
            hash.update([u8::from(self.terminal_return)]);
            if self.coordinate_policy == CoordinatePolicy::ManualPositioning {
                hash.update(b"signed-manual-v1");
                for value in self.display_bounds {
                    hash.update(value.to_bits().to_le_bytes());
                }
            }
            Ok(format!("{:x}", hash.finalize()))
        } else if self.initial_position == [0, 0] && !self.terminal_return {
            Ok(base)
        } else {
            Err("Nonzero start is missing placement identity".into())
        }
    }
    pub fn motion(&self, i: usize) -> Result<Motion, String> {
        let a = i.checked_mul(RECORD).ok_or("Motion index overflow")?;
        Motion::decode(
            self.data
                .get(a..a + RECORD)
                .ok_or("Motion index is out of range")?,
        )
    }
    pub fn needs_air(&self) -> bool {
        self.provenance.iter().any(|span| span.air_assist)
    }
    pub fn export(&self, c: &AtomicBool) -> Result<Vec<u8>, String> {
        self.validate_with_cancel(c)?;
        if self.needs_air() {
            return Err("Choose an Air Assist device before exporting".into());
        }
        if self.placement_identity.is_some() {
            return self.serialize_placed(1000, c);
        }
        serialization::serialize(
            &sparkline_engine::serialize::Request {
                count: self.count,
                pixel_bytes: 0,
                boundaries: self.boundaries.clone(),
                s_max: 1000,
                final_position: self.final_position,
            },
            &self.data,
            c,
            |_, _| {},
        )
    }
    pub fn export_for_machine(
        &self,
        profile: &MachineExportProfile,
        cancel: &AtomicBool,
    ) -> Result<BoundProgram, String> {
        let profile_fingerprint = profile.fingerprint()?;
        if self.is_placed() && self.coordinate_policy != profile.policy {
            return Err("Reviewed coordinate policy differs from the device".into());
        }
        if profile.policy == CoordinatePolicy::DeclaredBounds
            && self
                .page
                .iter()
                .zip(profile.workspace_mm)
                .any(|(page, machine)| *page > machine)
        {
            return Err("The reviewed page exceeds the declared machine workspace".into());
        }
        self.validate_with_cancel(cancel)?;
        resources::admit(&[
            self.materialized_bytes()?,
            if self.placement_identity.is_none() && profile.s_max != 1000 {
                self.data.len()
            } else {
                0
            },
            resources::serialized_scratch(self.count, self.boundaries.len())?,
        ])?;
        if self.needs_air()
            || profile.air.whole_job
            || profile.air.output.is_native()
            || self.placement_identity.is_some()
            || profile.origin != crate::machine::OriginCorner::LowerLeft
        {
            let bytes = self.serialize_oriented(
                profile.s_max,
                profile.origin,
                profile.workspace_mm,
                profile.policy,
                profile.air,
                cancel,
            )?;
            resources::admit(&[self.materialized_bytes()?, bytes.capacity()])?;
            return Ok(BoundProgram {
                source_plan_id: self.id.clone(),
                profile_fingerprint,
                program_sha256: format!("{:x}", Sha256::digest(&bytes)),
                bytes: Arc::new(bytes),
            });
        }
        let mut scaled = Vec::new();
        let data = if profile.s_max == 1000 {
            self.data.as_slice()
        } else {
            scaled
                .try_reserve_exact(self.data.len())
                .map_err(|_| "Not enough memory to bind machine power")?;
            scaled.extend_from_slice(&self.data);
            for (i, record) in scaled.chunks_exact_mut(RECORD).enumerate() {
                if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let power = u32::from_le_bytes(record[16..20].try_into().unwrap());
                let bound = ((u64::from(power) * u64::from(profile.s_max) + 500) / 1000) as u32;
                if power > 0 && bound == 0 {
                    return Err(
                        "A powered motion rounds to zero at this controller power resolution"
                            .into(),
                    );
                }
                record[16..20].copy_from_slice(&bound.to_le_bytes());
            }
            scaled.as_slice()
        };
        let bytes = serialization::serialize(
            &sparkline_engine::serialize::Request {
                count: self.count,
                pixel_bytes: 0,
                boundaries: self.boundaries.clone(),
                s_max: profile.s_max,
                final_position: self.final_position,
            },
            data,
            cancel,
            |_, _| {},
        )?;
        resources::admit(&[
            self.materialized_bytes()?,
            scaled.capacity(),
            bytes.capacity(),
        ])?;
        let program_sha256 = format!("{:x}", Sha256::digest(&bytes));
        Ok(BoundProgram {
            source_plan_id: self.id.clone(),
            profile_fingerprint,
            program_sha256,
            bytes: std::sync::Arc::new(bytes),
        })
    }
    /// Navigate existing motion boundaries without allocating a second timeline.
    pub fn step_time(&self, seconds: f64, forward: bool) -> f64 {
        if self.count == 0 || self.checkpoints.is_empty() || !seconds.is_finite() {
            return 0.;
        }
        let target = seconds.clamp(0., self.seconds);
        let checkpoint = self
            .checkpoints
            .partition_point(|&(_, time)| time < target)
            .saturating_sub(1);
        let (start, mut time) = self.checkpoints[checkpoint];
        let mut position = if start == 0 {
            self.initial_position
        } else {
            self.motion(start - 1).expect("validated plan").end
        };
        let mut previous = time;
        for index in start..self.count {
            if time > target {
                return if forward { time } else { previous };
            }
            if time < target {
                previous = time;
            }
            let motion = self.motion(index).expect("validated plan");
            time += duration(position, motion);
            position = motion.end;
            if !forward && time >= target {
                return previous;
            }
        }
        if forward {
            self.seconds
        } else {
            previous
        }
    }

    /// Nominal time at which `done` motions are complete.
    pub fn seconds_at_motion(&self, done: usize) -> f64 {
        if done == 0 || self.checkpoints.is_empty() {
            return 0.;
        }
        if done >= self.count {
            return self.seconds;
        }
        let c = self
            .checkpoints
            .partition_point(|&(index, _)| index <= done)
            .saturating_sub(1);
        let (start, mut time) = self.checkpoints[c];
        let mut position = if start == 0 {
            self.initial_position
        } else {
            match self.motion(start - 1) {
                Ok(motion) => motion.end,
                Err(_) => return time,
            }
        };
        for index in start..done {
            let Ok(motion) = self.motion(index) else {
                break;
            };
            time += duration(position, motion);
            position = motion.end;
        }
        time.min(self.seconds)
    }

    /// Number of motions completed at a time; the next one is in progress.
    pub fn motion_index_at(&self, seconds: f64) -> usize {
        if !seconds.is_finite() || seconds <= 0. || self.checkpoints.is_empty() {
            return 0;
        }
        if seconds >= self.seconds {
            return self.count;
        }
        let c = self
            .checkpoints
            .partition_point(|&(_, t)| t <= seconds)
            .saturating_sub(1);
        let (start, mut time) = self.checkpoints[c];
        let mut position = if start == 0 {
            Ok(self.initial_position)
        } else {
            self.motion(start - 1).map(|motion| motion.end)
        };
        for index in start..self.count {
            let (Ok(from), Ok(motion)) = (&position, self.motion(index)) else {
                return index;
            };
            time += duration(*from, motion);
            if time > seconds {
                return index;
            }
            position = Ok(motion.end);
        }
        self.count
    }

    /// Current executed segment from the same sparse timeline as playback.
    pub fn motion_at(&self, seconds: f64) -> Option<Motion> {
        if !seconds.is_finite()
            || self.count == 0
            || self.checkpoints.is_empty()
            || seconds >= self.seconds
        {
            return None;
        }
        let target = seconds.max(0.);
        let c = self
            .checkpoints
            .partition_point(|&(_, t)| t <= target)
            .saturating_sub(1);
        let (start, mut time) = self.checkpoints[c];
        let mut position = if start == 0 {
            self.initial_position
        } else {
            self.motion(start - 1).ok()?.end
        };
        for index in start..self.count {
            let motion = self.motion(index).ok()?;
            time += duration(position, motion);
            if time > target {
                return Some(motion);
            }
            position = motion.end;
        }
        None
    }

    pub fn position_at(&self, s: f64) -> [f64; 2] {
        if self.count == 0 || self.checkpoints.is_empty() {
            return self.initial_position.map(|value| f64::from(value) / 1000.);
        };
        let target = s.clamp(0., self.seconds);
        if target >= self.seconds {
            return [
                self.final_position[0] as f64 / 1000.,
                self.final_position[1] as f64 / 1000.,
            ];
        }
        let c = self
            .checkpoints
            .partition_point(|&(_, t)| t <= target)
            .saturating_sub(1);
        let (start, mut time) = self.checkpoints[c];
        let mut p = if start == 0 {
            self.initial_position
        } else {
            self.motion(start - 1)
                .map(|m| m.end)
                .unwrap_or(self.initial_position)
        };
        for i in start..self.count {
            let Ok(m) = self.motion(i) else { break };
            let d = duration(p, m);
            if time + d >= target {
                let f = if d > 0. { (target - time) / d } else { 1. };
                return [
                    (p[0] as f64 + (m.end[0] - p[0]) as f64 * f) / 1000.,
                    (p[1] as f64 + (m.end[1] - p[1]) as f64 * f) / 1000.,
                ];
            };
            time += d;
            p = m.end
        }
        [p[0] as f64 / 1000., p[1] as f64 / 1000.]
    }
    #[cfg(test)]
    fn validate(&self) -> Result<(), String> {
        self.validate_with_cancel(&AtomicBool::new(false))
    }

    fn validate_with_cancel(&self, cancel: &AtomicBool) -> Result<(), String> {
        self.validate_structure_with_cancel(cancel, true)
    }

    fn validate_structure_with_cancel(
        &self,
        cancel: &AtomicBool,
        verify_checksum: bool,
    ) -> Result<(), String> {
        self.coordinate_policy
            .validate_point(self.initial_position, self.page)?;
        if self.display_bounds.iter().any(|value| !value.is_finite())
            || self.display_bounds[2] <= self.display_bounds[0]
            || self.display_bounds[3] <= self.display_bounds[1]
            || (self.coordinate_policy == CoordinatePolicy::DeclaredBounds
                && self.display_bounds != [0., 0., self.page[0], self.page[1]])
            || (!self.is_placed() && self.coordinate_policy != CoordinatePolicy::DeclaredBounds)
        {
            return Err("Invalid plan display bounds or coordinate policy".into());
        }
        if self.count == 0
            || self.data.len() != self.count.checked_mul(RECORD).ok_or("Plan overflow")?
            || self.boundaries.is_empty()
            || self.boundaries[0] == 0
            || self.boundaries.last() != Some(&self.count)
            || self.boundaries.windows(2).any(|x| x[0] >= x[1])
            || self.thumbnail.len()
                != self.thumbnail_size[0]
                    .checked_mul(self.thumbnail_size[1])
                    .and_then(|n| n.checked_mul(4))
                    .ok_or("Thumbnail overflow")?
        {
            return Err("Invalid complete packed plan".into());
        }
        if self.terminal_return {
            let last = self.motion(self.count - 1)?;
            if self.count < 2 || last.kind != 0 || last.power != 0 || last.feed != 0 {
                return Err("Invalid finalized terminal travel".into());
            }
        }
        let (mut p, mut sum, mut bi, mut powered) = (self.initial_position, 0., 0, false);
        for i in 0..self.count {
            if i % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let m = self.motion(i)?;
            validate_motion_policy(m, p, self.page, self.coordinate_policy)?;
            sum += dist(p, m.end);
            if (m.distance - sum).abs() > 1e-7_f64.max(sum * 1e-12) {
                return Err("Invalid or discontinuous packed motion".into());
            }
            powered |= m.kind == 1;
            if i + 1 == self.boundaries[bi] {
                if !powered {
                    return Err("Boundary has no powered motion".into());
                }
                powered = false;
                bi += 1
            }
            p = m.end
        }
        if p != self.final_position || (verify_checksum && self.checked_id(cancel)? != self.id) {
            return Err("Plan checksum or final position does not match".into());
        }
        let invalid_provenance = !self.provenance.is_empty()
            && (self.provenance[0].start_motion != 0
                || self.provenance.last().map(|span| span.end_motion) != Some(self.count)
                || self.provenance.windows(2).any(|spans| {
                    spans[0].end_motion != spans[1].start_motion
                        || spans[0].start_motion >= spans[0].end_motion
                })
                || self.provenance.last().is_some_and(|span| {
                    span.start_motion >= span.end_motion
                        || span.stage_id == 0
                        || span.stage_name.trim().is_empty()
                        || span.local_pass == 0
                })
                || self.provenance.iter().any(|span| {
                    span.start_motion >= span.end_motion
                        || span.stage_id == 0
                        || span.stage_name.trim().is_empty()
                        || span.local_pass == 0
                }));
        if invalid_provenance {
            return Err("Invalid processing-stage provenance".into());
        }
        Ok(())
    }
}
fn dist(a: [i32; 2], b: [i32; 2]) -> f64 {
    (f64::from(b[0]) - f64::from(a[0])).hypot(f64::from(b[1]) - f64::from(a[1]))
}
/// Playback duration of one motion, as every plan total counts it.
pub(crate) fn motion_seconds(from: [i32; 2], motion: Motion) -> f64 {
    duration(from, motion)
}
const RAPID_MM_MIN: f64 = 6000.;
fn duration(a: [i32; 2], m: Motion) -> f64 {
    dist(a, m.end)
        / 1000.
        / if m.kind == 0 {
            RAPID_MM_MIN
        } else {
            m.feed as f64 / 1000.
        }
        * 60.
}
pub(crate) const OUTSIDE_PAGE_SUFFIX: &str = " exceeds the page; no partial plan was adopted";
pub(crate) const PAGE_MOTION_ERROR: &str = "Plan coordinates exceed the page";
fn validate_motion(m: Motion, a: [i32; 2], page: [f64; 2]) -> Result<(), String> {
    validate_motion_policy(m, a, page, CoordinatePolicy::DeclaredBounds).map_err(|error| {
        if error == coordinate_policy::WORKSPACE_ERROR {
            PAGE_MOTION_ERROR.into()
        } else {
            error
        }
    })
}
fn validate_motion_policy(
    m: Motion,
    a: [i32; 2],
    page: [f64; 2],
    policy: CoordinatePolicy,
) -> Result<(), String> {
    policy.validate_point(m.end, page)?;
    if m.end == a || !m.distance.is_finite() || (m.kind != 0 && m.segment == 0) || m.pass == 0 {
        return Err("Invalid prepared motion coordinates".into());
    }
    match m.kind {
        0 if m.feed == 0 && m.power == 0 => Ok(()),
        2 if m.feed > 0 && m.feed <= 1_000_000_000 && m.power == 0 => Ok(()),
        1 if m.feed > 0 && m.feed <= 1_000_000_000 && m.power > 0 && m.power <= 1000 => Ok(()),
        _ => Err("Invalid prepared motion feed or power".into()),
    }
}

struct Builder {
    data: Vec<u8>,
    current: [i32; 2],
    sum: f64,
    boundaries: Vec<usize>,
    provenance: Vec<PlanProvenance>,
    seconds: f64,
    powered: f64,
    travel: f64,
    checkpoints: Vec<(usize, f64)>,
    page: [f64; 2],
    thumb: Vec<u8>,
    size: [usize; 2],
    capture_only: bool,
}
impl Builder {
    fn new(page: [f64; 2]) -> Result<Self, String> {
        let s = 900. / page[0].max(page[1]);
        let size = [
            (page[0] * s).ceil().max(1.) as usize,
            (page[1] * s).ceil().max(1.) as usize,
        ];
        let n = size[0]
            .checked_mul(size[1])
            .and_then(|x| x.checked_mul(4))
            .ok_or("Thumbnail overflow")?;
        Ok(Self {
            data: vec![],
            current: [0, 0],
            sum: 0.,
            boundaries: vec![],
            provenance: vec![],
            seconds: 0.,
            powered: 0.,
            travel: 0.,
            checkpoints: vec![],
            page,
            thumb: vec![255; n],
            size,
            capture_only: false,
        })
    }
    fn capture(page: [f64; 2]) -> Self {
        Self {
            data: Vec::new(),
            current: [0, 0],
            sum: 0.0,
            boundaries: Vec::new(),
            provenance: Vec::new(),
            seconds: 0.0,
            powered: 0.0,
            travel: 0.0,
            checkpoints: Vec::new(),
            page,
            thumb: vec![255; 4],
            size: [1, 1],
            capture_only: true,
        }
    }
    fn append(
        &mut self,
        end: [i32; 2],
        kind: u32,
        feed: u32,
        power: u32,
        metadata: (u32, u32),
        draw: bool,
    ) -> Result<(), String> {
        let (segment, pass) = metadata;
        if end == self.current {
            return if kind == 1 {
                Err("Powered geometry does not survive 0.001 mm output precision".into())
            } else {
                Ok(())
            };
        }
        let delta = dist(self.current, end);
        let m = Motion {
            end,
            kind,
            feed,
            power,
            segment,
            pass,
            distance: self.sum + delta,
        };
        validate_motion(m, self.current, self.page)?;
        self.sum += delta;
        if !self.capture_only {
            let count = self.data.len() / RECORD;
            if count.is_multiple_of(STRIDE) {
                self.checkpoints.push((count, self.seconds));
            }
            self.seconds += duration(self.current, m);
            if kind != 1 {
                self.travel += delta / 1000.;
            }
            if draw && kind == 1 {
                self.line(self.current, end, power);
            }
        }
        // Line admission compares powered length before and after capture.
        if kind == 1 {
            self.powered += delta / 1000.;
        }
        resources::reserve(&mut self.data, RECORD)?;
        for v in end {
            self.data.extend_from_slice(&v.to_le_bytes())
        }
        for v in [kind, feed, power, segment, pass] {
            self.data.extend_from_slice(&v.to_le_bytes())
        }
        self.data.extend_from_slice(&self.sum.to_le_bytes());
        self.current = end;
        Ok(())
    }
    fn pixel(&mut self, x: i32, y: i32, c: u8) {
        if x >= 0 && y >= 0 && (x as usize) < self.size[0] && (y as usize) < self.size[1] {
            let i = (y as usize * self.size[0] + x as usize) * 4;
            self.thumb[i..i + 3].fill(c);
            self.thumb[i + 3] = 255;
        }
    }
    fn line(&mut self, a: [i32; 2], z: [i32; 2], power: u32) {
        let map = |p: [i32; 2]| {
            [
                (p[0] as f64 / (self.page[0] * 1000.) * (self.size[0] - 1) as f64).round() as i32,
                ((1. - p[1] as f64 / (self.page[1] * 1000.)) * (self.size[1] - 1) as f64).round()
                    as i32,
            ]
        };
        let (a, z) = (map(a), map(z));
        let n = (z[0] - a[0]).abs().max((z[1] - a[1]).abs()).max(1);
        let c = (255. - power.min(1000) as f64 / 1000. * 210.) as u8;
        for i in 0..=n {
            self.pixel(
                a[0] + (z[0] - a[0]) * i / n,
                a[1] + (z[1] - a[1]) * i / n,
                c,
            )
        }
    }
    fn raster_thumb(
        &mut self,
        o: [f64; 2],
        s: [f64; 2],
        w: usize,
        h: usize,
        p: &[u8],
    ) -> Result<(), String> {
        if w == 0
            || h == 0
            || p.len()
                != w.checked_mul(h)
                    .and_then(|n| n.checked_mul(4))
                    .ok_or("Raster preview overflow")?
        {
            return Err("Invalid raster preview".into());
        }
        let (sx, sy) = (
            self.size[0] as f64 / self.page[0],
            self.size[1] as f64 / self.page[1],
        );
        let (x0, y0) = ((o[0] * sx).floor() as i32, (o[1] * sy).floor() as i32);
        let (tw, th) = (
            (s[0] * sx).ceil().max(1.) as usize,
            (s[1] * sy).ceil().max(1.) as usize,
        );
        for y in 0..th {
            for x in 0..tw {
                let i = ((y * h / th).min(h - 1) * w + (x * w / tw).min(w - 1)) * 4;
                let q = u32::from_le_bytes(p[i..i + 4].try_into().unwrap());
                self.pixel(
                    x0 + x as i32,
                    y0 + y as i32,
                    (255. - q.min(1000) as f64 / 1000. * 255.) as u8,
                )
            }
        }
        Ok(())
    }
    fn finish(self, c: &AtomicBool) -> Result<Plan, String> {
        if c.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if self.powered == 0. {
            return Err("The job has no enabled powered paths".into());
        }
        let count = self.data.len() / RECORD;
        let id = plan_id(&self.data, self.page, &self.boundaries, &self.provenance, c)?;
        let plan = Plan {
            id,
            data: self.data,
            count,
            seconds: self.seconds,
            powered_length_mm: self.powered,
            travel_length_mm: self.travel,
            boundaries: self.boundaries,
            provenance: self.provenance,
            final_position: self.current,
            initial_position: [0, 0],
            placement_identity: None,
            terminal_return: false,
            coordinate_policy: CoordinatePolicy::DeclaredBounds,
            display_bounds: [0., 0., self.page[0], self.page[1]],
            page: self.page,
            thumbnail: self.thumb,
            thumbnail_size: self.size,
            contour_contact: false,
            verification: Default::default(),
            checkpoints: self.checkpoints,
        };
        plan.validate_structure_with_cancel(c, false)?;
        Ok(plan)
    }
}

/// Validated record range sharing its immutable source allocation. Splitting an
/// atomic raster pass must not allocate another complete per-motion payload.
struct CapturedSteps {
    data: Arc<Vec<u8>>,
    range: std::ops::Range<usize>,
}
impl CapturedSteps {
    fn len(&self) -> usize {
        self.range.len() / RECORD
    }
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn iter(&self) -> impl Iterator<Item = Result<Motion, String>> + '_ {
        self.data[self.range.clone()]
            .chunks_exact(RECORD)
            .map(Motion::decode)
    }
}

enum PreparedPayload {
    PlainLine {
        points: Arc<Vec<GridPoint>>,
        feed: u32,
        power: u32,
        pass: u32,
    },
    Fixed {
        entry: GridPoint,
        entry_segment: u32,
        entry_pass: u32,
        steps: CapturedSteps,
        boundaries: Vec<usize>,
    },
}

/// Incremental accounting; shared immutable pass/contour payloads count once.
#[derive(Default)]
struct PreparedMemory {
    seen: std::collections::HashSet<usize>,
    retained: usize,
    next: usize,
}
impl PreparedMemory {
    fn shared<T>(&mut self, value: &Arc<Vec<T>>) -> Result<(), String> {
        if value.capacity() != 0 && self.seen.insert(Arc::as_ptr(value) as usize) {
            self.retained = resources::sum(&[
                self.retained,
                resources::bytes(value.capacity(), std::mem::size_of::<T>())?,
            ])?;
        }
        Ok(())
    }
    fn account(&mut self, units: &Vec<PreparedUnit>) -> Result<usize, String> {
        for unit in &units[self.next..] {
            match &unit.payload {
                PreparedPayload::PlainLine { points, .. } => self.shared(points)?,
                PreparedPayload::Fixed {
                    steps, boundaries, ..
                } => {
                    self.shared(&steps.data)?;
                    self.retained = resources::sum(&[
                        self.retained,
                        resources::bytes(boundaries.capacity(), std::mem::size_of::<usize>())?,
                    ])?;
                }
            }
            if let Some(outline) = &unit.run.containment_outline {
                self.shared(outline)?;
            }
            self.retained =
                resources::sum(&[self.retained, unit.provenance.stage_name.capacity()])?;
        }
        self.next = units.len();
        let total = resources::sum(&[
            self.retained,
            resources::bytes(units.capacity(), std::mem::size_of::<PreparedUnit>())?,
        ])?;
        resources::admit(&[total])?;
        Ok(total)
    }
}

struct PreparedUnit {
    run: AtomicRun,
    payload: PreparedPayload,
    provenance: UnitProvenance,
}

#[derive(Clone)]
struct UnitProvenance {
    layer_id: u64,
    stage_id: u64,
    stage_name: String,
    stage_order: u32,
    global_repeat: u32,
    local_pass: u32,
    sub_layer_order: u32,
}

impl UnitProvenance {
    fn new(layer: &Layer, stage: &ProcessingStage, bucket: ExecutionBucket) -> Self {
        Self {
            layer_id: layer.id,
            stage_id: stage.id,
            stage_name: stage.name.clone(),
            stage_order: bucket.stage_order,
            global_repeat: bucket.global_repeat,
            local_pass: bucket.pass,
            sub_layer_order: bucket.sub_layer_order,
        }
    }
}

fn oriented_line_points(
    points: &[GridPoint],
    orientation: RunOrientation,
) -> Result<Box<dyn Iterator<Item = GridPoint> + '_>, String> {
    match orientation {
        RunOrientation::Canonical => Ok(Box::new(points.iter().copied())),
        RunOrientation::Reversed => Ok(Box::new(points.iter().rev().copied())),
        RunOrientation::Rotated { vertex_index } => {
            if points.len() < 2 || points.first() != points.last() {
                return Err("Invalid optimized closed Line start".into());
            }
            let vertices = &points[..points.len() - 1];
            if vertex_index >= vertices.len() {
                return Err("Invalid optimized Line start".into());
            }
            Ok(Box::new(
                vertices[vertex_index..]
                    .iter()
                    .chain(vertices[..vertex_index].iter())
                    .chain(std::iter::once(&vertices[vertex_index]))
                    .copied(),
            ))
        }
    }
}

/// Complete outlines are ordered first; coverage follows that exact execution
/// order, retaining containment decisions and one scope per physical pass.
fn shared_cut_fragments(
    doc: &Document,
    tolerance_um: u32,
    units: &[PreparedUnit],
    ordered: &[path_optimization::OrderedRun],
    cancel: &AtomicBool,
    retained_bytes: usize,
) -> Result<(Vec<Vec<crate::common_line::Fragment>>, usize), String> {
    use crate::common_line::{self, Segment};
    let mut limits = common_line::Limits::default();
    resources::admit(&[
        retained_bytes,
        resources::shared_coverage_scratch(0, units.len())?,
    ])?;
    let mut local_passes = Vec::new();
    for layer in doc
        .active_job_layers()
        .filter(|layer| layer.is_processing_output())
    {
        if !units
            .iter()
            .any(|unit| unit.provenance.layer_id == layer.id)
        {
            continue;
        }
        if layer
            .program
            .stages()
            .iter()
            .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Line)
        {
            common_line::qualify_program(&layer.program)?;
            let stage = layer
                .program
                .stages()
                .iter()
                .find(|stage| stage.enabled)
                .ok_or("Shared-cut Line stage is missing")?;
            local_passes
                .try_reserve(1)
                .map_err(|_| "Not enough memory for shared-cut recipes")?;
            local_passes.push((layer.id, stage.recipe.passes, layer.air_assist));
        }
    }
    local_passes.sort_unstable_by_key(|entry| entry.0);
    let mut count = 0usize;
    for item in ordered {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let unit = units
            .get(item.input_index)
            .ok_or("Shared-cut run is missing")?;
        if local_passes
            .binary_search_by_key(&unit.provenance.layer_id, |entry| entry.0)
            .is_err()
        {
            continue;
        }
        let PreparedPayload::PlainLine { points, .. } = &unit.payload else {
            return Err("Shared cuts require unaugmented finalized Line runs".into());
        };
        count = resources::sum(&[count, points.len().saturating_sub(1)])?;
        if count > limits.segments {
            return Err("Shared-cut segment limit exceeded".into());
        }
    }
    resources::admit(&[
        retained_bytes,
        resources::shared_coverage_scratch(count, units.len())?,
    ])?;
    limits.fragments = limits.fragments.min(resources::bytes(count, 2)?);
    let mut segments = Vec::new();
    let mut owners = Vec::new();
    segments
        .try_reserve_exact(count)
        .map_err(|_| "Not enough memory for shared-cut input")?;
    owners
        .try_reserve_exact(count)
        .map_err(|_| "Not enough memory for shared-cut owners")?;
    for item in ordered {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let unit = units
            .get(item.input_index)
            .ok_or("Shared-cut run is missing")?;
        let Ok(recipe) =
            local_passes.binary_search_by_key(&unit.provenance.layer_id, |entry| entry.0)
        else {
            continue;
        };
        let passes = local_passes[recipe].1;
        let PreparedPayload::PlainLine { points, .. } = &unit.payload else {
            return Err("Shared cuts require unaugmented finalized Line runs".into());
        };
        let pass_scope = u64::from(unit.provenance.global_repeat)
            .checked_mul(u64::from(passes))
            .and_then(|base| base.checked_add(u64::from(unit.provenance.local_pass)))
            // A shared edge with different Air Assist requirements is not the same operation.
            .and_then(|pass| pass.checked_mul(2))
            .and_then(|pass| pass.checked_add(u64::from(local_passes[recipe].2)))
            .ok_or("Shared-cut pass scope overflow")?;
        let mut vertices = oriented_line_points(points, item.orientation)?;
        let mut start = vertices.next().ok_or("Shared-cut Line is empty")?;
        for end in vertices {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            if segments.len() >= limits.segments {
                return Err("Shared-cut segment limit exceeded".into());
            }
            segments.push(Segment {
                start,
                end,
                scope: pass_scope,
            });
            owners.push(item.input_index);
            start = end;
        }
    }
    let mut source_owners = Vec::new();
    source_owners
        .try_reserve_exact(owners.len())
        .map_err(|_| "Not enough memory for shared-cut source identities")?;
    source_owners.extend(owners.iter().map(|index| units[*index].run.source_id));
    let coverage = common_line::subtract_with_tolerance(
        &segments,
        &source_owners,
        tolerance_um,
        limits,
        cancel,
    )?;
    let mut counts = Vec::new();
    counts
        .try_reserve_exact(units.len())
        .map_err(|_| "Not enough memory for shared-cut owners")?;
    counts.resize(units.len(), 0usize);
    for fragment in &coverage.fragments {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        counts[owners[fragment.source_index]] += 1;
    }
    let mut fragments = Vec::new();
    fragments
        .try_reserve_exact(units.len())
        .map_err(|_| "Not enough memory for shared-cut output")?;
    for count in counts {
        let mut row = Vec::new();
        row.try_reserve_exact(count)
            .map_err(|_| "Not enough memory for shared-cut output")?;
        fragments.push(row);
    }
    for fragment in coverage.fragments {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        fragments[owners[fragment.source_index]].push(fragment);
    }
    let total = fragments
        .iter()
        .try_fold(0usize, |n, row| resources::sum(&[n, row.len()]))?;
    let longest = fragments.iter().map(Vec::len).max().unwrap_or(0);
    let name = units
        .iter()
        .map(|unit| unit.provenance.stage_name.capacity())
        .max()
        .unwrap_or(0);
    let rows_bytes = fragments.iter().try_fold(
        resources::bytes(
            fragments.capacity(),
            std::mem::size_of::<Vec<common_line::Fragment>>(),
        )?,
        |n, row| {
            resources::sum(&[
                n,
                resources::bytes(row.capacity(), std::mem::size_of::<common_line::Fragment>())?,
            ])
        },
    )?;
    let emitted_metadata = resources::bytes(
        resources::bytes(total, 2)?,
        resources::sum(&[
            std::mem::size_of::<UnitProvenance>(),
            std::mem::size_of::<usize>(),
            name,
        ])?,
    )?;
    let emission = resources::sum(&[
        rows_bytes,
        emitted_metadata,
        resources::bytes(resources::sum(&[longest, 1])?, 24)?,
        name,
    ])?;
    resources::admit(&[retained_bytes, emission])?;
    Ok((fragments, emission))
}

impl PreparedUnit {
    fn emit_shared(
        &self,
        fragments: &[crate::common_line::Fragment],
        builder: &mut Builder,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let PreparedPayload::PlainLine {
            feed, power, pass, ..
        } = &self.payload
        else {
            return Err("Shared-cut emission requires a Line payload".into());
        };
        let mut index = 0;
        while index < fragments.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let mut points = Vec::new();
            points
                .try_reserve_exact(2)
                .map_err(|_| "Not enough memory for shared-cut chain")?;
            points.extend([fragments[index].start, fragments[index].end]);
            index += 1;
            while index < fragments.len() && points.last() == Some(&fragments[index].start) {
                points
                    .try_reserve(1)
                    .map_err(|_| "Not enough memory for shared-cut chain")?;
                points.push(fragments[index].end);
                index += 1;
            }
            let unit = PreparedUnit {
                run: self.run.clone(),
                payload: PreparedPayload::PlainLine {
                    points: Arc::new(points),
                    feed: *feed,
                    power: *power,
                    pass: *pass,
                },
                provenance: self.provenance.clone(),
            };
            unit.emit(RunOrientation::Canonical, builder, cancel)?;
        }
        // Entirely covered contours legitimately emit no new motion/provenance.
        Ok(())
    }

    fn emit(
        &self,
        orientation: RunOrientation,
        builder: &mut Builder,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let start_motion = builder.data.len() / RECORD;
        match &self.payload {
            PreparedPayload::PlainLine {
                points,
                feed,
                power,
                pass,
            } => {
                let mut ordered = oriented_line_points(points, orientation)?;
                let first = ordered.next().ok_or("Optimized Line is empty")?;
                builder.append(first, 0, 0, 0, (1, *pass), false)?;
                for (index, end) in ordered.enumerate() {
                    if index.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                        return Err("Cancelled".into());
                    }
                    builder.append(
                        end,
                        1,
                        *feed,
                        *power,
                        ((index + 2) as u32, *pass),
                        *pass == 1,
                    )?;
                }
                builder.boundaries.push(builder.data.len() / RECORD);
            }
            PreparedPayload::Fixed {
                entry,
                entry_segment,
                entry_pass,
                steps,
                boundaries,
            } => {
                builder.append(*entry, 0, 0, 0, (*entry_segment, *entry_pass), false)?;
                let mut boundary = 0usize;
                for (index, step) in steps.iter().enumerate() {
                    if index.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                        return Err("Cancelled".into());
                    }
                    let step = step?;
                    builder.append(
                        step.end,
                        step.kind,
                        step.feed,
                        step.power,
                        (step.segment, step.pass),
                        step.kind == 1 && step.pass == 1,
                    )?;
                    if boundaries
                        .get(boundary)
                        .is_some_and(|end| *end == index + 1)
                    {
                        builder.boundaries.push(builder.data.len() / RECORD);
                        boundary += 1;
                    }
                }
                if boundary != boundaries.len() {
                    return Err("Invalid optimized atomic run boundaries".into());
                }
            }
        }
        let end_motion = builder.data.len() / RECORD;
        if start_motion >= end_motion {
            return Err("Optimized processing unit produced no motion".into());
        }
        builder.provenance.push(PlanProvenance {
            air_assist: false,
            start_motion,
            end_motion,
            layer_id: self.provenance.layer_id,
            stage_id: self.provenance.stage_id,
            stage_name: self.provenance.stage_name.clone(),
            stage_order: self.provenance.stage_order,
            global_repeat: self.provenance.global_repeat,
            local_pass: self.provenance.local_pass,
            sub_layer_order: self.provenance.sub_layer_order,
        });
        Ok(())
    }
}

fn capture_fixed(
    builder: Builder,
    entry: GridPoint,
) -> Result<(PreparedPayload, AtomicRoute), String> {
    let count = builder.data.len() / RECORD;
    let data = Arc::new(builder.data);
    capture_fixed_records(
        data,
        0..count * RECORD,
        builder.boundaries,
        entry,
        builder.page,
        None,
    )
}

fn capture_fixed_records(
    data: Arc<Vec<u8>>,
    range: std::ops::Range<usize>,
    boundaries: Vec<usize>,
    entry: GridPoint,
    page: [f64; 2],
    cancel: Option<&AtomicBool>,
) -> Result<(PreparedPayload, AtomicRoute), String> {
    if range.start > range.end
        || range.end > data.len()
        || !range.start.is_multiple_of(RECORD)
        || !range.end.is_multiple_of(RECORD)
    {
        return Err("Invalid captured record range".into());
    }
    let records = &data[range.clone()];
    let first = Motion::decode(
        records
            .get(..RECORD)
            .ok_or("Captured machining run is empty")?,
    )?;
    let removed = usize::from(first.kind == 0 && first.end == entry);
    let mut previous = [0, 0];
    let mut first_powered = None;
    let mut last_powered = None;
    let mut bounds = [entry[0], entry[1], entry[0], entry[1]];
    for (index, record) in records.chunks_exact(RECORD).enumerate() {
        if index.is_multiple_of(4096) && cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Err("Cancelled".into());
        }
        let motion = Motion::decode(record)?;
        // Each source was checked before capture; recheck at this ownership
        // boundary, allowing only the removable leading travel at the origin.
        if !(index == 0 && motion.kind == 0 && motion.end == previous) {
            validate_motion(motion, previous, page)?;
        } else if motion.feed != 0
            || motion.power != 0
            || motion.pass == 0
            || !motion.distance.is_finite()
        {
            return Err("Invalid captured initial travel".into());
        }
        if motion.kind == 1 {
            first_powered.get_or_insert([previous, motion.end]);
            last_powered = Some([previous, motion.end]);
        }
        previous = motion.end;
        bounds = [
            bounds[0].min(motion.end[0]),
            bounds[1].min(motion.end[1]),
            bounds[2].max(motion.end[0]),
            bounds[3].max(motion.end[1]),
        ];
    }
    let count = records.len() / RECORD;
    if boundaries.first().is_none_or(|end| *end <= removed)
        || boundaries.last().copied() != Some(count)
        || boundaries.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err("Captured machining run is incomplete".into());
    }
    let boundaries = boundaries.into_iter().map(|end| end - removed).collect();
    let steps = CapturedSteps {
        data,
        range: range.start + removed * RECORD..range.end,
    };
    if steps.is_empty() {
        return Err("Captured machining run is incomplete".into());
    }
    let route = AtomicRoute {
        entry,
        exit: previous,
        first_segment: first_powered.ok_or("Finalized atomic run has no powered motion")?,
        last_segment: last_powered.ok_or("Finalized atomic run has no powered motion")?,
        bounds,
    };
    Ok((
        PreparedPayload::Fixed {
            entry,
            entry_segment: first.segment,
            entry_pass: first.pass,
            steps,
            boundaries,
        },
        route,
    ))
}

/// The pinned raster engine reports one contiguous range per pass. Keep those
/// exact records, validating the partition instead of rebuilding pass Builders.
fn capture_raster_passes(
    data: Vec<u8>,
    boundaries: &[[usize; 2]],
    page: [f64; 2],
    cancel: &AtomicBool,
) -> Result<Vec<(u32, PreparedPayload, AtomicRoute)>, String> {
    if !data.len().is_multiple_of(RECORD) || boundaries.is_empty() {
        return Err("Invalid raster pass boundaries".into());
    }
    let count = data.len() / RECORD;
    let data = Arc::new(data);
    let mut result = Vec::with_capacity(boundaries.len());
    let mut expected_start = 0;
    let mut previous = [0, 0];
    for (ordinal, &[start, end]) in boundaries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if start != expected_start || start >= end || end > count {
            return Err("Invalid raster pass boundaries".into());
        }
        let pass = u32::try_from(ordinal + 1).map_err(|_| "Raster pass identity overflow")?;
        let range = start * RECORD..end * RECORD;
        let first = Motion::decode(&data[range.start..range.start + RECORD])?;
        let entry = if first.kind == 0 { first.end } else { previous };
        for (index, record) in data[range.clone()].chunks_exact(RECORD).enumerate() {
            if index.is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let motion = Motion::decode(record)?;
            if motion.pass != pass {
                return Err("Raster pass identity differs from its boundary".into());
            }
        }
        let (payload, route) = capture_fixed_records(
            Arc::clone(&data),
            range,
            vec![end - start],
            entry,
            page,
            Some(cancel),
        )?;
        previous = route.exit;
        result.push((pass, payload, route));
        expected_start = end;
    }
    if expected_start != count {
        return Err("Raster pass boundaries are incomplete".into());
    }
    Ok(result)
}

fn split_capture_by_pass(builder: &Builder) -> Result<Vec<(u32, Builder, GridPoint)>, String> {
    let mut result = Vec::new();
    let mut previous = [0, 0];
    let mut current: Option<(u32, Builder, GridPoint)> = None;
    let mut boundary_index = 0;
    for (index, record) in builder.data.chunks_exact(RECORD).enumerate() {
        let motion = Motion::decode(record)?;
        if current
            .as_ref()
            .is_some_and(|(pass, _, _)| *pass != motion.pass)
        {
            let completed = current.take().unwrap();
            if completed.1.boundaries.last().copied() != Some(completed.1.data.len() / RECORD) {
                return Err("Captured pass boundaries are incomplete".into());
            }
            result.push(completed);
        }
        let (_, part, _) =
            current.get_or_insert_with(|| (motion.pass, Builder::capture(builder.page), previous));
        part.append(
            motion.end,
            motion.kind,
            motion.feed,
            motion.power,
            (motion.segment, motion.pass),
            false,
        )?;
        if builder.boundaries.get(boundary_index) == Some(&(index + 1)) {
            part.boundaries.push(part.data.len() / RECORD);
            boundary_index += 1;
        }
        previous = motion.end;
    }
    if let Some(completed) = current {
        if completed.1.boundaries.last().copied() != Some(completed.1.data.len() / RECORD) {
            return Err("Captured pass boundaries are incomplete".into());
        }
        result.push(completed);
    }
    if boundary_index != builder.boundaries.len() {
        return Err("Captured pass boundaries are incomplete".into());
    }
    Ok(result)
}

fn id(data: &[u8], page: [f64; 2], bs: &[usize], cancel: &AtomicBool) -> Result<String, String> {
    let mut h = Sha256::new();
    for chunk in data.chunks(1024 * 1024) {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        h.update(chunk);
    }
    for p in page {
        h.update(p.to_le_bytes())
    }
    for b in bs {
        h.update((*b as u64).to_le_bytes())
    }
    Ok(format!("{:x}", h.finalize()))
}
fn quantize(v: f64) -> Result<i32, String> {
    if !v.is_finite() || v.abs() > 10000. {
        return Err("Invalid output coordinate".into());
    }
    let s = v * 1000.;
    if (s.abs().fract() - 0.5).abs() > 1e-7 {
        return Ok(s.round() as i32);
    }
    let text = v.abs().to_string();
    let (mut digits, mut decimals, mut frac) = (0_i128, 0_u32, false);
    for b in text.bytes() {
        if b == b'.' {
            frac = true
        } else if b.is_ascii_digit() {
            digits = digits
                .checked_mul(10)
                .and_then(|n| n.checked_add((b - b'0') as i128))
                .ok_or("Decimal overflow")?;
            decimals += u32::from(frac)
        } else {
            return Err("Unsupported decimal coordinate".into());
        }
    }
    let d = 10_i128.checked_pow(decimals).ok_or("Decimal overflow")?;
    let r = (digits * 1000 + d / 2) / d;
    i32::try_from(if v < 0. { -r } else { r }).map_err(|_| "Coordinate overflow".into())
}
fn u32_scaled(v: f64, s: f64, label: &str, max: u32) -> Result<u32, String> {
    let n = (v * s).round();
    if !v.is_finite() || n < 1. || n > max as f64 {
        Err(format!("Invalid or unsupported {label}"))
    } else {
        Ok(n as u32)
    }
}
// Only the f64 artwork preflight absorbs arithmetic noise. Packed motions,
// the physical workspace and the controller retain their exact limits.
pub(crate) const PAGE_ROUNDOFF_MM: f64 = 1e-9;

fn source_bounds(d: &Document, o: &crate::document::Object) -> Result<(), String> {
    // A semantic code's quiet zone is reserved physical artwork even though it
    // has no powered geometry. Keep the complete footprint on the page.
    let b = if matches!(o.content_source, Some(ContentSource::Code(_))) {
        o.placement.map_bounds(kurbo::Rect::new(
            o.origin[0],
            o.origin[1],
            o.origin[0] + o.size[0],
            o.origin[1] + o.size[1],
        ))
    } else {
        o.bounds()
    };
    if [b.x0, b.y0, b.x1, b.y1].iter().any(|v| !v.is_finite())
        || b.x0 < -PAGE_ROUNDOFF_MM
        || b.y0 < -PAGE_ROUNDOFF_MM
        || b.x1 > d.page_size()[0] + PAGE_ROUNDOFF_MM
        || b.y1 > d.page_size()[1] + PAGE_ROUNDOFF_MM
    {
        Err(format!("{}{OUTSIDE_PAGE_SUFFIX}", o.name))
    } else {
        Ok(())
    }
}

fn output_point(point: Point, page_height: f64) -> Result<[i32; 2], String> {
    Ok([quantize(point.x)?, quantize(page_height - point.y)?])
}

fn route_from_points(points: &[GridPoint]) -> Result<AtomicRoute, String> {
    if points.len() < 2 || points.windows(2).any(|segment| segment[0] == segment[1]) {
        return Err("A Line optimization run contains invalid segments".into());
    }
    let mut bounds = [points[0][0], points[0][1], points[0][0], points[0][1]];
    for point in &points[1..] {
        bounds = [
            bounds[0].min(point[0]),
            bounds[1].min(point[1]),
            bounds[2].max(point[0]),
            bounds[3].max(point[1]),
        ];
    }
    Ok(AtomicRoute {
        entry: points[0],
        exit: *points.last().unwrap(),
        first_segment: [points[0], points[1]],
        last_segment: [points[points.len() - 2], points[points.len() - 1]],
        bounds,
    })
}

const COLLAPSED_LINE: &str = "Line contour does not survive 0.001 mm output precision";

// Signed area alone would reject a surviving figure eight. Reject only a
// genuine loss of dimension. Preserve intentional out-and-back paths.
fn check_closed_dimension(source: &[Point], points: &[GridPoint]) -> Result<(), String> {
    if source.first() != source.last() || source.len() < 4 {
        return Ok(());
    }
    let Some(&next) = points.iter().find(|p| **p != points[0]) else {
        return Err(COLLAPSED_LINE.into());
    };
    let delta = |p: GridPoint| {
        [
            i64::from(p[0]) - i64::from(points[0][0]),
            i64::from(p[1]) - i64::from(points[0][1]),
        ]
    };
    let [x, y] = delta(next);
    if points.iter().any(|&p| {
        let [a, b] = delta(p);
        x * b != y * a
    }) {
        return Ok(());
    }
    let start = source[0];
    let axis = source
        .iter()
        .map(|p| *p - start)
        .max_by(|a, b| a.hypot2().total_cmp(&b.hypot2()))
        .unwrap();
    if source
        .iter()
        .any(|p| axis.cross(*p - start).abs() > axis.hypot() * PAGE_ROUNDOFF_MM)
    {
        return Err(COLLAPSED_LINE.into());
    }
    Ok(())
}

fn finalized_line_points(
    source: &BezPath,
    page_height: f64,
    cancel: &AtomicBool,
) -> Result<Arc<Vec<GridPoint>>, String> {
    let vertices = flatten_contour(source, cancel)?;
    let mut points = vertices
        .iter()
        .copied()
        .map(|point| output_point(point, page_height))
        .collect::<Result<Vec<_>, _>>()?;
    points.dedup();
    if points.len() < 2 {
        return Err(COLLAPSED_LINE.into());
    }
    check_closed_dimension(&vertices, &points)?;
    Ok(Arc::new(points))
}

fn source_group(doc: &Document, source_id: u64) -> Option<u64> {
    doc.groups
        .iter()
        .find(|group| group.member_ids.contains(&source_id))
        .map(|group| group.id)
}

/// Stable detail of a Fill refusal for two distinct objects in contact. The two
/// object names follow as JSON strings joined by `" and "`.
pub(crate) const FILL_OBJECTS_IN_CONTACT: &str = "Fill objects touch, cross or overlap: ";
/// Stable detail of a contour Fill refusal for one object whose own contours are
/// in contact. The object name follows as a JSON string.
pub(crate) const CONTOUR_FILL_OBJECT_IN_CONTACT: &str =
    "Contour Fill object has contours that touch, cross or overlap: ";

/// Objects named by a Fill contact refusal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FillContact {
    Between(String, String),
    Within(String),
}

fn quoted_name(name: &str) -> String {
    serde_json::to_string(name).unwrap_or_else(|_| format!("{name:?}"))
}

fn fill_contact_detail(
    objects: &[&crate::document::Object],
    error: &fill::FillError,
) -> Option<String> {
    let fill::FillError::TopologyContact {
        left_path,
        right_path,
        ..
    } = error
    else {
        return None;
    };
    let (left, right) = (objects.get(*left_path)?, objects.get(*right_path)?);
    Some(if left_path == right_path {
        format!(
            "{CONTOUR_FILL_OBJECT_IN_CONTACT}{}",
            quoted_name(&left.name)
        )
    } else {
        format!(
            "{FILL_OBJECTS_IN_CONTACT}{} and {}",
            quoted_name(&left.name),
            quoted_name(&right.name)
        )
    })
}

/// Reads the objects back from a preparation failure detail written by
/// `fill_contact_detail`, wherever a layer and stage prefix left it.
pub(crate) fn fill_contact(detail: &str) -> Option<FillContact> {
    fn names(text: &str) -> Option<Vec<String>> {
        let mut names = Vec::new();
        let mut rest = text;
        loop {
            let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<String>();
            names.push(stream.next()?.ok()?);
            rest = &rest[stream.byte_offset()..];
            if rest.is_empty() {
                return Some(names);
            }
            rest = rest.strip_prefix(" and ")?;
        }
    }
    for (marker, single) in [
        (FILL_OBJECTS_IN_CONTACT, false),
        (CONTOUR_FILL_OBJECT_IN_CONTACT, true),
    ] {
        for (start, _) in detail.match_indices(marker) {
            let Some(mut names) = names(&detail[start + marker.len()..]) else {
                continue;
            };
            match (single, names.len()) {
                (true, 1) => return Some(FillContact::Within(names.remove(0))),
                (false, 2) => {
                    let second = names.remove(1);
                    return Some(FillContact::Between(names.remove(0), second));
                }
                _ => {}
            }
        }
    }
    None
}

/// What a preparation failure detail is about, when its prefix names it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum FailureScope {
    Stage { layer: String, stage: String },
    Object(String),
}

/// Finds the layer and stage, or the object, that a failure detail starts with.
///
/// Details are plain text written as `"<layer> / <stage>: ..."` by `stage_error`
/// or `"<object>: ..."` by the per-object checks. Names are free text, so the
/// prefix is matched against the names the document really has and the longest
/// match wins; nothing is guessed from punctuation alone.
pub(crate) fn failure_scope(doc: &Document, detail: &str) -> Option<FailureScope> {
    let mut best: Option<(usize, FailureScope)> = None;
    let mut consider = |length: usize, scope: &dyn Fn() -> FailureScope| {
        if best.as_ref().is_none_or(|(current, _)| length > *current) {
            best = Some((length, scope()));
        }
    };
    for layer in &doc.layers {
        let Some(rest) = detail
            .strip_prefix(layer.name.as_str())
            .and_then(|rest| rest.strip_prefix(" / "))
        else {
            continue;
        };
        for stage in layer.program.stages() {
            if rest
                .strip_prefix(stage.name.as_str())
                .is_some_and(|rest| rest.starts_with(": "))
            {
                consider(layer.name.len() + stage.name.len() + 5, &|| {
                    FailureScope::Stage {
                        layer: layer.name.clone(),
                        stage: stage.name.clone(),
                    }
                });
            }
        }
    }
    for object in &doc.objects {
        if !object.name.is_empty()
            && detail
                .strip_prefix(object.name.as_str())
                .is_some_and(|rest| rest.starts_with(": "))
        {
            consider(object.name.len() + 2, &|| {
                FailureScope::Object(object.name.clone())
            });
        }
    }
    best.map(|(_, scope)| scope)
}

fn stage_error(layer: &Layer, stage: &ProcessingStage, error: impl std::fmt::Display) -> String {
    let message = error.to_string();
    if message.to_ascii_lowercase().contains("cancel") {
        "Cancelled".into()
    } else {
        format!("{} / {}: {message}", layer.name, stage.name)
    }
}

#[derive(Clone)]
struct PreparedLineContour {
    points: Vec<Point>,
    manual_centers_mm: Vec<f64>,
    skip_bridges: bool,
    source_index: usize,
}

struct AugmentedLineContext<'a> {
    page_height: f64,
    feed: u32,
    layer_power: u32,
    cancel: &'a AtomicBool,
}

fn split_subpaths(path: &BezPath) -> Result<Vec<BezPath>, String> {
    let mut paths = Vec::new();
    let mut current = BezPath::new();
    for element in path.elements() {
        match *element {
            PathEl::MoveTo(point) => {
                if !current.is_empty() {
                    paths.push(current);
                    current = BezPath::new();
                }
                current.move_to(point);
            }
            PathEl::LineTo(point) => current.line_to(point),
            PathEl::QuadTo(control, point) => current.quad_to(control, point),
            PathEl::CurveTo(first, second, point) => current.curve_to(first, second, point),
            PathEl::ClosePath => current.close_path(),
        }
    }
    if !current.is_empty() {
        paths.push(current);
    }
    if paths.is_empty() {
        Err("Line artwork contains no usable contour".into())
    } else {
        Ok(paths)
    }
}

fn flatten_contour(path: &BezPath, cancel: &AtomicBool) -> Result<Vec<Point>, String> {
    let mut points = Vec::new();
    crate::curve_flatten::flatten(
        path.elements().iter().copied(),
        0.01,
        cancel,
        resources::LIMIT,
        |element| {
            let point = match element {
                PathEl::MoveTo(point) | PathEl::LineTo(point) => Some(point),
                PathEl::ClosePath => points
                    .first()
                    .copied()
                    .filter(|first| points.last() != Some(first)),
                PathEl::QuadTo(..) | PathEl::CurveTo(..) => unreachable!("flatten emits lines"),
            };
            if let Some(point) = point {
                crate::curve_flatten::push(&mut points, point, resources::LIMIT)
                    .map_err(crate::curve_flatten::message)?;
            }
            Ok::<_, String>(())
        },
    )
    .map_err(|error| match error {
        crate::curve_flatten::FlattenError::Output(message) => message,
        other => crate::curve_flatten::message(other),
    })?;
    if points.len() < 2 {
        Err("Line artwork contains no usable contour".into())
    } else {
        Ok(points)
    }
}

fn prepare_line_contours(
    objects: &[&crate::document::Object],
    settings: &CutSettings,
    cancel: &AtomicBool,
) -> Result<Vec<PreparedLineContour>, String> {
    let mut contours: Vec<(Vec<Point>, Arc<Vec<Point>>, usize)> = Vec::new();
    let empty_anchors = Arc::new(Vec::new());
    for (object_index, object) in objects.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let anchors = if matches!(settings.bridges.mode, BridgeMode::Manual) {
            let mut anchors = Vec::new();
            anchors
                .try_reserve_exact(object.manual_bridge_anchors.len())
                .map_err(|_| "Not enough memory for preparation materialization")?;
            for (index, anchor) in object.manual_bridge_anchors.iter().enumerate() {
                if index.is_multiple_of(1024) && cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                anchors.push(object.placement.map_point(Point::new(anchor[0], anchor[1])));
            }
            Arc::new(anchors)
        } else {
            Arc::clone(&empty_anchors)
        };
        for source in split_subpaths(&object.path())? {
            let paths = if settings.kerf_offset_mm == 0.0 {
                vec![source]
            } else {
                let proposal = geometry_services::offset_closed(
                    &[source],
                    settings.kerf_offset_mm,
                    LineJoin::Miter,
                    PlanarOptions {
                        flatten_tolerance_mm: 0.005,
                        grid_mm: 0.001,
                    },
                )
                .map_err(|error| format!("Kerf compensation failed: {error}"))?;
                let single_contour = proposal.paths.len() == 1
                    && !proposal.paths[0]
                        .elements()
                        .iter()
                        .skip(1)
                        .any(|element| matches!(element, PathEl::MoveTo(_)));
                if !single_contour {
                    return Err(
                        "Kerf compensation split or collapsed a contour; no plan was adopted"
                            .into(),
                    );
                }
                proposal.paths
            };
            for path in paths {
                contours.push((
                    flatten_contour(&path, cancel)?,
                    Arc::clone(&anchors),
                    object_index,
                ));
            }
        }
    }

    let inner = if matches!(
        settings.bridges.mode,
        BridgeMode::Automatic {
            skip_inner: true,
            ..
        }
    ) {
        let mut borrowed = Vec::new();
        borrowed
            .try_reserve_exact(contours.len())
            .map_err(|_| "Not enough memory for preparation materialization")?;
        borrowed.extend(contours.iter().map(|item| item.0.as_slice()));
        cut_settings::classify_inner_contours(&borrowed, 1e-7, cancel)?
    } else {
        vec![false; contours.len()]
    };

    let mut manual_by_contour: Vec<Vec<f64>> = Vec::new();
    manual_by_contour
        .try_reserve_exact(contours.len())
        .map_err(|_| "Not enough memory for preparation materialization")?;
    manual_by_contour.resize_with(contours.len(), Vec::new);
    if matches!(settings.bridges.mode, BridgeMode::Manual) {
        for (contour_index, (points, anchors, _)) in contours.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            for anchor in anchors.iter() {
                let tolerance = settings.kerf_offset_mm.abs() + 0.02;
                match cut_settings::project_manual_centers(points, &[*anchor], tolerance, cancel) {
                    Ok(mut centers) => {
                        manual_by_contour[contour_index]
                            .try_reserve_exact(centers.len())
                            .map_err(|_| "Not enough memory for preparation materialization")?;
                        manual_by_contour[contour_index].append(&mut centers);
                    }
                    Err(_) if cancel.load(Ordering::Relaxed) => return Err("Cancelled".into()),
                    Err(error) if error == "Not enough memory for preparation materialization" => {
                        return Err(error)
                    }
                    Err(_) => {}
                }
            }
        }
        for (object_index, object) in objects.iter().enumerate() {
            let projected = contours
                .iter()
                .enumerate()
                .filter(|(_, contour)| contour.2 == object_index)
                .map(|(contour_index, _)| manual_by_contour[contour_index].len())
                .sum::<usize>();
            if projected != object.manual_bridge_anchors.len() {
                return Err(
                    "Every manual bridge anchor must match exactly one finalized contour".into(),
                );
            }
        }
    }

    contours
        .into_iter()
        .enumerate()
        .map(|(index, (points, _, source_index))| {
            let manual_centers_mm = if inner[index] {
                Vec::new()
            } else {
                std::mem::take(&mut manual_by_contour[index])
            };
            Ok(PreparedLineContour {
                points,
                manual_centers_mm,
                skip_bridges: inner[index],
                source_index,
            })
        })
        .collect()
}

fn append_augmented_contour(
    builder: &mut Builder,
    contour: &PreparedLineContour,
    settings: &CutSettings,
    context: &AugmentedLineContext<'_>,
    pass: u32,
    segment: &mut u32,
) -> Result<(), String> {
    let mut effective = settings.clone();
    if contour.skip_bridges {
        effective.bridges.mode = BridgeMode::Disabled;
    }
    let spans = cut_settings::augment_contour(
        &contour.points,
        &effective,
        &contour.manual_centers_mm,
        context.cancel,
    )?;
    let before = builder.powered;
    for span in spans {
        *segment = segment
            .checked_add(1)
            .ok_or("Line segment identity overflow")?;
        if segment.is_multiple_of(4096) && context.cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let start = output_point(span.start, context.page_height)?;
        let end = output_point(span.end, context.page_height)?;
        if builder.current != start {
            builder.append(start, 0, 0, 0, (*segment, pass), false)?;
        }
        match span.power {
            SpanPower::Layer => builder.append(
                end,
                1,
                context.feed,
                context.layer_power,
                (*segment, pass),
                pass == 1,
            )?,
            SpanPower::Bridge(fraction) if fraction > 0.0 => {
                let power = (context.layer_power as f64 * fraction).round() as u32;
                if power == 0 {
                    return Err("Bridge power rounds to zero; increase it or use zero".into());
                }
                builder.append(end, 1, context.feed, power, (*segment, pass), pass == 1)?
            }
            SpanPower::Bridge(_) => {
                builder.append(end, 2, context.feed, 0, (*segment, pass), false)?
            }
            SpanPower::OffRapid => builder.append(end, 0, 0, 0, (*segment, pass), false)?,
        }
    }
    if builder.powered <= before {
        return Err("Line contour has no powered motion after augmentation".into());
    }
    builder.boundaries.push(builder.data.len() / RECORD);
    Ok(())
}

fn append_fill_region(
    builder: &mut Builder,
    region: &FillRegion,
    page_height: f64,
    passes: u32,
    feed: u32,
    power: u32,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut segment = 0u32;
    for pass in 1..=passes {
        for sweep in &region.sweeps {
            for row in &sweep.rows {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                segment = segment
                    .checked_add(1)
                    .ok_or("Fill segment identity overflow")?;
                let before = builder.powered;
                let lead_in = output_point(row.lead_in, page_height)?;
                builder.append(lead_in, 0, 0, 0, (segment, pass), false)?;
                for span in &row.spans {
                    let start = output_point(span.start, page_height)?;
                    let end = output_point(span.end, page_height)?;
                    if builder.current != start {
                        builder.append(start, 2, feed, 0, (segment, pass), false)?;
                    }
                    builder.append(end, 1, feed, power, (segment, pass), pass == 1)?;
                }
                let lead_out = output_point(row.lead_out, page_height)?;
                if builder.current != lead_out {
                    builder.append(lead_out, 2, feed, 0, (segment, pass), false)?;
                }
                if builder.powered <= before {
                    return Err("Fill row has no powered motion after finalization".into());
                }
                builder.boundaries.push(builder.data.len() / RECORD);
            }
        }
    }
    Ok(())
}

fn captured_entry(builder: &Builder, initial_start: GridPoint) -> Result<GridPoint, String> {
    let first = builder
        .data
        .get(..RECORD)
        .ok_or("Captured machining run is empty")?;
    let motion = Motion::decode(first)?;
    Ok(if motion.kind == 0 {
        motion.end
    } else {
        initial_start
    })
}

struct RunIdentity {
    stable_id: u64,
    source_id: u64,
    group_id: Option<u64>,
    priority: u16,
}

struct FixedRouteInput {
    class: AtomicClass,
    containment_outline: Option<Arc<Vec<GridPoint>>>,
    initial_start: GridPoint,
}

fn push_fixed_unit(
    units: &mut Vec<PreparedUnit>,
    builder: Builder,
    identity: RunIdentity,
    bucket: ExecutionBucket,
    provenance: UnitProvenance,
    route_input: FixedRouteInput,
) -> Result<(), String> {
    let FixedRouteInput {
        class,
        containment_outline,
        initial_start,
    } = route_input;
    let RunIdentity {
        stable_id,
        source_id,
        group_id,
        priority,
    } = identity;
    let entry = captured_entry(&builder, initial_start)?;
    let (payload, route) = capture_fixed(builder, entry)?;
    units.push(PreparedUnit {
        run: AtomicRun {
            stable_id,
            source_id,
            group_id,
            priority,
            bucket,
            kind: AtomicRunKind::Atomic(class),
            route,
            containment_outline,
        },
        payload,
        provenance,
    });
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PreparationProgress {
    Artwork { completed: usize, total: usize },
    RasterRows { completed: usize, total: usize },
    ImagePlanRows { completed: usize, total: usize },
    ImageResourceRows { completed: usize, total: usize },
    Optimizing,
    Finalizing,
}

fn artwork_family(geometry: &Geometry) -> ProcessingFamily {
    match geometry {
        Geometry::Image { .. } => ProcessingFamily::Image,
        _ => ProcessingFamily::Vector,
    }
}

/// None means no matching enabled stage. Some(0) means explicitly zero power.
fn powered_stage_count(layer: &Layer, family: ProcessingFamily) -> Option<usize> {
    let mut matching = layer
        .program
        .stages()
        .iter()
        .filter(|stage| stage.enabled && family.contains(stage.recipe.mode))
        .peekable();
    matching.peek()?;
    Some(
        matching
            .filter(|stage| stage.recipe.power_percent > 0.)
            .count(),
    )
}

fn prepare_optimized_reported<'a>(
    doc: &'a Document,
    settings: path_optimization::OptimizationSettings,
    scope: &scope::PreparationScope,
    placement: Option<&placement::Placement>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(PreparationProgress),
) -> Result<(Plan, std::borrow::Cow<'a, Document>), String> {
    let source = doc;
    let requested = scope;
    let scope = scope.resolve(doc)?;
    validate_plan_processing_policies(doc, &scope, cancel)?;
    doc.validate()?;
    if settings.remove_shared_cuts {
        crate::common_line::qualify_document_lines(doc, cancel)?;
    }
    crate::linked_artwork::require_document_fresh(doc)?;
    crate::calibration_integrity::verify_job(doc, doc.active_job, cancel).map_err(|error| {
        if cancel.load(Ordering::Relaxed) {
            "Cancelled".to_owned()
        } else {
            format!("Calibration integrity: {error}")
        }
    })?;

    let expanded = crate::calibration_processing::expand_verified_job(doc, doc.active_job, cancel)
        .map_err(|error| {
            if cancel.load(Ordering::Relaxed) {
                "Cancelled".to_owned()
            } else {
                error
            }
        })?;
    let doc = expanded.as_ref();
    let page = doc.page_size();
    let scope = &scope;
    let objects_for = |layer_id| {
        doc.active_objects().filter(move |object| {
            object.layer_id == layer_id
                && scope.emits(object.id)
                && object.visible
                && object.processing_assigned
                && object.processing_policy != ArtworkProcessingPolicy::ReferenceOnly
        })
    };
    // Validate coverage after calibration expansion, before filtering by stage.
    // An unused stage is fine, an eligible object with no matching stage is not.
    let mut total = 0;
    for layer in doc.active_job_layers().filter(|l| l.is_processing_output()) {
        let vectors = powered_stage_count(layer, ProcessingFamily::Vector);
        let images = powered_stage_count(layer, ProcessingFamily::Image);
        if vectors.unwrap_or(0) + images.unwrap_or(0) == 0 {
            continue;
        }
        for object in objects_for(layer.id) {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let (count, reason) = match artwork_family(&object.geometry) {
                ProcessingFamily::Image => (images, IMAGE_STAGE_REQUIRED),
                ProcessingFamily::Vector => (vectors, VECTOR_STAGE_REQUIRED),
            };
            let Some(count) = count else {
                return Err(format!(
                    "{reason}{}: {}",
                    layer.palette_label(),
                    object.name
                ));
            };
            total += count * layer.program.global_passes() as usize;
        }
    }
    let total = total.max(1);
    let (mut units, mut stable, mut done) = (Vec::new(), 1_u64, 0usize);
    let mut prepared_memory = PreparedMemory::default();
    let mut raster_thumbnail = Builder::new(page)?;
    raster_thumbnail.thumb.fill(0);
    for (layer_order, layer) in doc.active_job_layers().enumerate() {
        if !layer.is_processing_output() {
            continue;
        }
        for global_repeat in 0..layer.program.global_passes() {
            for (stage_order, stage) in layer.program.stages().iter().enumerate() {
                if !stage.enabled || stage.recipe.power_percent == 0.0 {
                    continue;
                }
                let l = &stage.recipe;
                let feed = u32_scaled(l.speed_mm_min, 1000., "stage speed", 1_000_000_000)?;
                let power = u32_scaled(l.power_percent, 10., "stage power", 1000)?;
                let objects: Vec<_> = objects_for(layer.id)
                    .filter(|object| artwork_family(&object.geometry).contains(l.mode))
                    .collect();
                if objects.is_empty() {
                    continue;
                }
                if l.mode == LayerMode::Fill {
                    let mut paths = Vec::with_capacity(objects.len());
                    let mut contacts = Vec::with_capacity(objects.len());
                    for object in &objects {
                        source_bounds(doc, object)?;
                        if matches!(object.geometry, Geometry::Image { .. }) {
                            return Err(format!(
                                "{}: Fill requires closed vector artwork",
                                object.name
                            ));
                        }
                        paths.push(object.path());
                        contacts.push(matches!(
                            object.content_source,
                            Some(ContentSource::Code(_))
                        ));
                    }
                    match l.fill.method {
                        FillMethod::Scan | FillMethod::Pattern => {
                            if l.fill.method == FillMethod::Pattern
                                && contacts.iter().any(|&code| code)
                            {
                                return Err(stage_error(layer, stage, "Codes require Scan Fill"));
                            }
                            let scan = fill_order::Scan {
                                doc,
                                layer,
                                stage,
                                paths: &paths,
                                objects: &objects,
                                settings: &settings,
                                feed,
                                power,
                                stable,
                                cancel,
                                bucket: ExecutionBucket {
                                    layer_order: layer_order as u32,
                                    global_repeat,
                                    stage_order: stage_order as u32,
                                    sub_layer_order: 0,
                                    pass: 1,
                                },
                            };
                            let chosen = scan.choose(
                                units.last(),
                                placement,
                                resources::sum(&[
                                    prepared_memory.account(&units)?,
                                    raster_thumbnail.thumb.capacity(),
                                ])?,
                            )?;
                            stable += chosen.len() as u64;
                            units.extend(chosen);
                        }
                        FillMethod::Offset => {
                            if contacts.iter().any(|trusted| *trusted) {
                                return Err(format!(
                                    "{} / {}: codes require Scan Fill",
                                    layer.name, stage.name
                                ));
                            }
                            let proposal = crate::offset_fill::generate(
                                &paths,
                                crate::offset_fill::ContourFillOptions {
                                    spacing_mm: l.fill.spacing_mm,
                                    join: LineJoin::Round,
                                    planar: PlanarOptions {
                                        flatten_tolerance_mm: 0.01,
                                        grid_mm: 0.001,
                                    },
                                    ..Default::default()
                                },
                                cancel,
                            )
                            .map_err(|error| {
                                let contact = match &error {
                                    crate::offset_fill::ContourFillError::Topology(inner) => {
                                        fill_contact_detail(&objects, inner)
                                    }
                                    _ => None,
                                };
                                match contact {
                                    Some(detail) => stage_error(layer, stage, detail),
                                    None => stage_error(layer, stage, error),
                                }
                            })?;
                            for (sequence, level) in proposal.levels.iter().enumerate() {
                                let source_id = objects[level.source_path].id;
                                let group_id = source_group(doc, source_id);
                                let priority =
                                    settings.priorities.get(&source_id).copied().unwrap_or(0);
                                for path in &level.paths {
                                    for contour in split_subpaths(path)? {
                                        let points =
                                            finalized_line_points(&contour, page[1], cancel)?;
                                        for pass in 1..=l.passes {
                                            let route = route_from_points(&points)?;
                                            let bucket = ExecutionBucket {
                                                layer_order: layer_order as u32,
                                                global_repeat,
                                                stage_order: stage_order as u32,
                                                sub_layer_order: sequence as u32,
                                                pass,
                                            };
                                            units.push(PreparedUnit {
                                                run: AtomicRun {
                                                    stable_id: stable,
                                                    source_id,
                                                    group_id,
                                                    priority,
                                                    bucket,
                                                    kind: AtomicRunKind::Line(LineRun {
                                                        vertices: Arc::clone(&points),
                                                        allow_start_rotation: true,
                                                        allow_reverse: true,
                                                    }),
                                                    route,
                                                    containment_outline: None,
                                                },
                                                payload: PreparedPayload::PlainLine {
                                                    points: Arc::clone(&points),
                                                    feed,
                                                    power,
                                                    pass,
                                                },
                                                provenance: UnitProvenance::new(
                                                    layer, stage, bucket,
                                                ),
                                            });
                                            stable += 1;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    prepared_memory.account(&units)?;
                    done += objects.len();
                    progress(PreparationProgress::Artwork {
                        completed: done,
                        total,
                    });
                    continue;
                }
                if l.mode == LayerMode::Line && !l.cut.is_default() && !settings.remove_shared_cuts
                {
                    for object in &objects {
                        source_bounds(doc, object)?;
                        if matches!(object.geometry, Geometry::Image { .. }) {
                            return Err(format!(
                                "{}: choose an Image layer before preparing",
                                object.name
                            ));
                        }
                    }
                    let contours = prepare_line_contours(&objects, &l.cut, cancel)
                        .map_err(|error| stage_error(layer, stage, error))?;
                    let context = AugmentedLineContext {
                        page_height: page[1],
                        feed,
                        layer_power: power,
                        cancel,
                    };
                    let mut segment = 0u32;
                    for pass in 1..=l.passes {
                        for contour in &contours {
                            let mut captured = Builder::capture(page);
                            append_augmented_contour(
                                &mut captured,
                                contour,
                                &l.cut,
                                &context,
                                pass,
                                &mut segment,
                            )
                            .map_err(|error| stage_error(layer, stage, error))?;
                            let source = objects[contour.source_index];
                            let outline = Arc::new(
                                contour
                                    .points
                                    .iter()
                                    .copied()
                                    .map(|point| output_point(point, page[1]))
                                    .collect::<Result<Vec<_>, _>>()?,
                            );
                            let containment = (outline.len() > 3
                                && outline.first() == outline.last())
                            .then_some(outline);
                            let bucket = ExecutionBucket {
                                layer_order: layer_order as u32,
                                global_repeat,
                                stage_order: stage_order as u32,
                                sub_layer_order: 0,
                                pass,
                            };
                            push_fixed_unit(
                                &mut units,
                                captured,
                                RunIdentity {
                                    stable_id: stable,
                                    source_id: source.id,
                                    group_id: source_group(doc, source.id),
                                    priority: settings
                                        .priorities
                                        .get(&source.id)
                                        .copied()
                                        .unwrap_or(0),
                                },
                                bucket,
                                UnitProvenance::new(layer, stage, bucket),
                                FixedRouteInput {
                                    class: AtomicClass::Compound,
                                    containment_outline: containment,
                                    initial_start: [0, 0],
                                },
                            )?;
                            stable += 1;
                        }
                    }
                    prepared_memory.account(&units)?;
                    done += objects.len();
                    progress(PreparationProgress::Artwork {
                        completed: done,
                        total,
                    });
                    continue;
                }
                for object in objects {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("Cancelled".into());
                    }
                    source_bounds(doc, object)?;
                    match &object.geometry {
                        Geometry::Image {
                            width,
                            height,
                            rgba,
                        } => {
                            if l.mode != LayerMode::Image {
                                return Err(format!(
                                    "{}: choose an Image layer before preparing",
                                    object.name
                                ));
                            }
                            let bounds = object.bounds();
                            let physical = [bounds.width(), bounds.height()];
                            let (w, h) = (
                                (physical[0] / l.sample_interval_mm).ceil() as usize,
                                (physical[1] / l.sample_interval_mm).ceil() as usize,
                            );
                            if w == 0 || h == 0 || w.checked_mul(h).is_none_or(|n| n > MAX_SAMPLES)
                            {
                                return Err(
                                    "Image sampling exceeds this session's memory budget".into()
                                );
                            }
                            let retained = prepared_memory.account(&units)?;
                            let pixels = resources::bytes(w, h)?;
                            let needs_transform = !object.placement.preserves_raster_axis_order();
                            let source_pixels = if needs_transform {
                                pixels
                            } else {
                                resources::bytes(*width as usize, *height as usize)?
                            };
                            resources::admit(&[
                                retained,
                                raster_thumbnail.thumb.capacity(),
                                resources::raster_scratch(
                                    source_pixels,
                                    pixels,
                                    w,
                                    needs_transform,
                                )?,
                            ])?;
                            let transformed;
                            let (sw, sh, source): (usize, usize, &[u8]) =
                                if object.placement.preserves_raster_axis_order() {
                                    (*width as usize, *height as usize, rgba.as_slice())
                                } else {
                                    transformed = affine_raster(
                                        object,
                                        *width as usize,
                                        *height as usize,
                                        rgba,
                                        w,
                                        h,
                                        cancel,
                                    )?;
                                    (w, h, transformed.as_slice())
                                };
                            let samples = sparkline_engine::raster(
                                &raster_request(object, l.image_tone, sw, sh, w, h),
                                source,
                                cancel,
                                |completed, total| {
                                    progress(PreparationProgress::RasterRows { completed, total });
                                },
                            )?;
                            let image_request = sparkline_engine::image_plan::ImagePlanRequest {
                                origin: [bounds.x0, page[1] - bounds.y1],
                                size: physical,
                                rotation: 0.,
                                workspace: page,
                                minimum: 0.,
                                maximum: l.power_percent / 100.,
                                overscan: l.fill.overscan_mm,
                                bidirectional: l.fill.bidirectional,
                                feed,
                                power: 1000,
                                passes: l.passes,
                            };
                            let motion_bound = resources::image_motion_bound_reported(
                                &samples,
                                w,
                                h,
                                &image_request,
                                cancel,
                                |completed, total| {
                                    progress(PreparationProgress::ImageResourceRows {
                                        completed,
                                        total,
                                    })
                                },
                            )?;
                            resources::admit(&[
                                retained,
                                raster_thumbnail.thumb.capacity(),
                                if needs_transform {
                                    resources::bytes(pixels, 4)?
                                } else {
                                    0
                                },
                                resources::image_scratch(
                                    motion_bound,
                                    pixels,
                                    w,
                                    l.passes,
                                    samples.capacity(),
                                )?,
                            ])?;
                            let (raw, stats) = sparkline_engine::image_plan::image_plan(
                                &image_request,
                                &samples,
                                w,
                                h,
                                cancel,
                                |completed, total| {
                                    progress(PreparationProgress::ImagePlanRows {
                                        completed,
                                        total,
                                    });
                                },
                            )?;
                            if stats.count > motion_bound {
                                return Err("Image plan exceeded its admitted motion bound".into());
                            }
                            resources::admit(&[
                                retained,
                                raw.capacity(),
                                samples.capacity(),
                                raster_thumbnail.thumb.capacity(),
                            ])?;
                            let n = stats
                                .count
                                .checked_mul(RECORD)
                                .ok_or("Raster plan overflow")?;
                            let (_, pixels) = raw
                                .split_at_checked(n)
                                .ok_or("Invalid raster plan payload")?;
                            raster_thumbnail.raster_thumb(
                                [bounds.x0, bounds.y0],
                                physical,
                                w,
                                h,
                                pixels,
                            )?;
                            drop(samples);
                            let mut records = raw;
                            records.truncate(n);
                            for (pass, payload, route) in
                                capture_raster_passes(records, &stats.boundaries, page, cancel)?
                            {
                                let bucket = ExecutionBucket {
                                    layer_order: layer_order as u32,
                                    global_repeat,
                                    stage_order: stage_order as u32,
                                    sub_layer_order: 0,
                                    pass,
                                };
                                units.push(PreparedUnit {
                                    run: AtomicRun {
                                        stable_id: stable,
                                        source_id: object.id,
                                        group_id: source_group(doc, object.id),
                                        priority: settings
                                            .priorities
                                            .get(&object.id)
                                            .copied()
                                            .unwrap_or(0),
                                        bucket,
                                        kind: AtomicRunKind::Atomic(AtomicClass::ImageRaster),
                                        route,
                                        containment_outline: None,
                                    },
                                    payload,
                                    provenance: UnitProvenance::new(layer, stage, bucket),
                                });
                                stable += 1;
                            }
                        }
                        _ => {
                            if l.mode != LayerMode::Line {
                                return Err(format!(
                                    "{}: choose a Line layer for vector artwork",
                                    object.name
                                ));
                            }
                            for contour in split_subpaths(&object.path())? {
                                let points = finalized_line_points(&contour, page[1], cancel)?;
                                for pass in 1..=l.passes {
                                    let route = route_from_points(&points)?;
                                    let bucket = ExecutionBucket {
                                        layer_order: layer_order as u32,
                                        global_repeat,
                                        stage_order: stage_order as u32,
                                        sub_layer_order: 0,
                                        pass,
                                    };
                                    units.push(PreparedUnit {
                                        run: AtomicRun {
                                            stable_id: stable,
                                            source_id: object.id,
                                            group_id: source_group(doc, object.id),
                                            priority: settings
                                                .priorities
                                                .get(&object.id)
                                                .copied()
                                                .unwrap_or(0),
                                            bucket,
                                            kind: AtomicRunKind::Line(LineRun {
                                                vertices: Arc::clone(&points),
                                                allow_start_rotation: true,
                                                allow_reverse: true,
                                            }),
                                            route,
                                            containment_outline: None,
                                        },
                                        payload: PreparedPayload::PlainLine {
                                            points: Arc::clone(&points),
                                            feed,
                                            power,
                                            pass,
                                        },
                                        provenance: UnitProvenance::new(layer, stage, bucket),
                                    });
                                    stable += 1;
                                }
                            }
                        }
                    }
                    prepared_memory.account(&units)?;
                    done += 1;
                    progress(PreparationProgress::Artwork {
                        completed: done,
                        total,
                    });
                }
            }
        }
    }
    let retained = prepared_memory.account(&units)?;
    resources::admit(&[
        retained,
        raster_thumbnail.thumb.capacity(),
        resources::bytes(units.len(), std::mem::size_of::<AtomicRun>())?,
    ])?;
    let mut runs = Vec::new();
    runs.try_reserve_exact(units.len())
        .map_err(|_| "Not enough memory for preparation materialization")?;
    runs.extend(units.iter().map(|unit| unit.run.clone()));
    let remaining = resources::available(&[
        retained,
        raster_thumbnail.thumb.capacity(),
        resources::bytes(runs.capacity(), std::mem::size_of::<AtomicRun>())?,
    ])?;
    let defaults = path_optimization::OptimizationLimits::default();
    let remove_shared_cuts = settings.remove_shared_cuts;
    let shared_cut_tolerance_um = settings.shared_cut_tolerance_um;
    let (route_start, resolved_placement) = route_context::resolve(&units, placement, cancel)?;
    let input = path_optimization::OptimizationInput {
        start: route_start,
        runs,
        settings,
        limits: path_optimization::OptimizationLimits {
            max_scratch_bytes: remaining.min(defaults.max_scratch_bytes),
            ..defaults
        },
    };
    progress(PreparationProgress::Optimizing);
    let mut proposal = path_optimization::optimize(&input, cancel)?;
    let emitted: std::collections::HashSet<_> = input.runs.iter().map(|r| r.source_id).collect();
    let mut cutouts = std::collections::HashSet::new();
    let mut holed = std::collections::HashSet::new();
    for object in doc.active_objects().filter(|o| emitted.contains(&o.id)) {
        let layer = doc.layer(object.layer_id).ok_or("Missing cut-out layer")?;
        if !layer
            .program
            .stages()
            .iter()
            .any(|s| s.enabled && s.recipe.power_percent > 0. && s.recipe.mode == LayerMode::Line)
        {
            continue;
        }
        if object.nesting_role == crate::document::ArtworkNestingRole::CutoutPart {
            crate::nesting_host::validate_cutout_program(&layer.program)?;
            cutouts.insert(object.id);
        } else if crate::nesting_host::source_has_material_holes(object, cancel)? {
            crate::nesting_host::validate_hole_artwork_program(&layer.program)?;
            holed.insert(object.id);
        }
    }
    let contour_contact = path_optimization::enforce_cutout_precedence(
        &input,
        &mut proposal,
        &cutouts,
        &holed,
        cancel,
    )?;
    progress(PreparationProgress::Finalizing);
    if proposal.ordered.len() != units.len() {
        return Err("Optimized order omits prepared runs".into());
    }
    let proposal_bytes = resources::bytes(
        proposal.ordered.capacity(),
        std::mem::size_of::<path_optimization::OrderedRun>(),
    )?;
    resources::admit(&[
        retained,
        raster_thumbnail.thumb.capacity(),
        proposal_bytes,
        resources::bytes(input.runs.capacity(), std::mem::size_of::<AtomicRun>())?,
        resources::bytes(units.len(), std::mem::size_of::<bool>())?,
    ])?;
    let mut seen = Vec::new();
    seen.try_reserve_exact(units.len())
        .map_err(|_| "Not enough memory for preparation materialization")?;
    seen.resize(units.len(), false);
    for ordered in &proposal.ordered {
        let slot = seen
            .get_mut(ordered.input_index)
            .ok_or("Optimized order references an unknown run")?;
        if std::mem::replace(slot, true) {
            return Err("Optimized order repeats a prepared run".into());
        }
    }
    drop(seen);
    drop(input);
    let (shared_fragments, shared_bytes) = if remove_shared_cuts {
        let (fragments, bytes) = shared_cut_fragments(
            doc,
            shared_cut_tolerance_um,
            &units,
            &proposal.ordered,
            cancel,
            resources::sum(&[retained, raster_thumbnail.thumb.capacity(), proposal_bytes])?,
        )?;
        (Some(fragments), bytes)
    } else {
        (None, 0)
    };
    let mut verification = verification::Report::default();
    verification.compare(
        doc,
        &units,
        shared_fragments.as_deref(),
        cancel,
        resources::available(&[
            retained,
            shared_bytes,
            raster_thumbnail.thumb.capacity(),
            proposal_bytes,
        ])?,
    )?;
    verification.sources(doc, source, requested, false, cancel)?;
    let old_headers = resources::bytes(units.capacity(), std::mem::size_of::<PreparedUnit>())?;
    resources::admit(&[
        retained,
        shared_bytes,
        raster_thumbnail.thumb.capacity(),
        proposal_bytes,
        resources::bytes(units.len(), std::mem::size_of::<Option<PreparedUnit>>())?,
    ])?;
    let mut final_units = Vec::new();
    final_units
        .try_reserve_exact(units.len())
        .map_err(|_| "Not enough memory for preparation materialization")?;
    final_units.extend(units.into_iter().map(Some));
    let mut units = final_units;
    let retained = resources::sum(&[
        retained
            .checked_sub(old_headers)
            .ok_or("Invalid prepared header accounting")?,
        resources::bytes(
            units.capacity(),
            std::mem::size_of::<Option<PreparedUnit>>(),
        )?,
        proposal_bytes,
        shared_bytes,
    ])?;
    let mut builder = Builder::new(page)?;
    let maximum_records = units.iter().enumerate().try_fold(
        0usize,
        |sum, (index, unit)| -> Result<usize, String> {
            let Some(unit) = unit else { return Ok(sum) };
            let records = if let Some(rows) = &shared_fragments {
                resources::bytes(rows[index].len(), 3)?.max(match &unit.payload {
                    PreparedPayload::PlainLine { points, .. } => points.len(),
                    PreparedPayload::Fixed { steps, .. } => steps
                        .len()
                        .checked_add(1)
                        .ok_or("Prepared motion count overflow")?,
                })
            } else {
                match &unit.payload {
                    PreparedPayload::PlainLine { points, .. } => points.len(),
                    PreparedPayload::Fixed { steps, .. } => steps
                        .len()
                        .checked_add(1)
                        .ok_or("Prepared motion count overflow")?,
                }
            };
            sum.checked_add(records)
                .ok_or_else(|| "Prepared motion count overflow".to_owned())
        },
    )?;
    let maximum_bytes = maximum_records
        .checked_mul(RECORD)
        .ok_or("Packed plan size overflow")?;
    resources::admit(&[
        retained,
        raster_thumbnail.thumb.capacity(),
        builder.thumb.capacity(),
        maximum_bytes,
    ])?;
    builder
        .data
        .try_reserve_exact(maximum_bytes)
        .map_err(|_| "Not enough memory for the complete plan")?;
    for ordered in proposal.ordered {
        let unit = units[ordered.input_index]
            .take()
            .ok_or("Optimized order repeats a prepared run")?;
        let line_layer = doc.layer(unit.provenance.layer_id).is_some_and(|layer| {
            layer
                .program
                .stages()
                .iter()
                .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Line)
        });
        if let Some(fragments) = &shared_fragments {
            if line_layer {
                unit.emit_shared(&fragments[ordered.input_index], &mut builder, cancel)?;
            } else {
                unit.emit(ordered.orientation, &mut builder, cancel)?;
            }
        } else {
            unit.emit(ordered.orientation, &mut builder, cancel)?;
        }
    }
    for (target, raster) in builder
        .thumb
        .chunks_exact_mut(4)
        .zip(raster_thumbnail.thumb.chunks_exact(4))
    {
        if raster[3] != 0 {
            target.copy_from_slice(raster);
        }
    }
    for span in &mut builder.provenance {
        span.air_assist = doc
            .layer(span.layer_id)
            .is_some_and(|layer| layer.air_assist);
    }
    let mut plan = builder.finish(cancel)?;
    plan.contour_contact = contour_contact;
    plan.verification = verification;
    if let Some(placement) = resolved_placement {
        plan = plan.finalize(&placement, cancel)?;
    }
    Ok((plan, expanded))
}

fn validate_plan_processing_policies(
    doc: &Document,
    scope: &scope::ResolvedScope,
    cancel: &AtomicBool,
) -> Result<(), String> {
    for object in doc
        .active_objects()
        .filter(|object| scope.emits(object.id) && object.visible)
    {
        if object.nesting_role == crate::document::ArtworkNestingRole::CutoutPart {
            crate::nesting_host::validate_stock_regions(object, cancel)?;
        }
        if object.processing_policy == ArtworkProcessingPolicy::ReferenceOnly {
            if object.processing_assigned {
                return Err(format!(
                    "{} is reference-only artwork and cannot be prepared for machining",
                    object.name
                ));
            }
            continue;
        }
        if !object.processing_assigned {
            return Err(UNASSIGNED_ARTWORK_ERROR.into());
        }
        let layer = doc
            .layer(object.layer_id)
            .ok_or("Artwork references a missing processing layer")?;
        if !object.processing_policy.allows_program(&layer.program) {
            return Err(format!(
                "{} is incompatible with its processing layer",
                object.name
            ));
        }
    }
    Ok(())
}

pub fn prepare(
    doc: &Document,
    cancel: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> Result<Plan, String> {
    let mut progress = progress;
    prepare_reported(doc, cancel, |event| {
        if let PreparationProgress::Artwork { completed, total } = event {
            progress(completed, total);
        }
    })
}

pub(crate) fn prepare_reported(
    doc: &Document,
    cancel: &AtomicBool,
    progress: impl FnMut(PreparationProgress),
) -> Result<Plan, String> {
    prepare_daily_reported(doc, &DailyRequest::default(), cancel, progress)
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DailyRequest {
    pub scope: scope::PreparationScope,
    pub placement: Option<placement::Placement>,
}

pub(crate) fn prepare_daily_reported(
    doc: &Document,
    request: &DailyRequest,
    cancel: &AtomicBool,
    progress: impl FnMut(PreparationProgress),
) -> Result<Plan, String> {
    prepare_daily_with_sources(doc, request, cancel, progress).map(|(plan, _)| plan)
}

/// The legend needs the actual working layers, including expanded calibration cells.
pub(crate) fn prepare_daily_with_sources<'a>(
    doc: &'a Document,
    request: &DailyRequest,
    cancel: &AtomicBool,
    progress: impl FnMut(PreparationProgress),
) -> Result<(Plan, std::borrow::Cow<'a, Document>), String> {
    let settings = doc
        .jobs
        .iter()
        .find(|job| job.id == doc.active_job)
        .and_then(|job| job.optimization.as_ref())
        .map(|profile| profile.settings.clone())
        .unwrap_or_default();
    prepare_optimized_reported(
        doc,
        settings,
        &request.scope,
        request.placement.as_ref(),
        cancel,
        progress,
    )
}

#[cfg(test)]
pub(crate) fn prepare_scoped_reported(
    doc: &Document,
    scope: &scope::PreparationScope,
    cancel: &AtomicBool,
    progress: impl FnMut(PreparationProgress),
) -> Result<Plan, String> {
    prepare_daily_reported(
        doc,
        &DailyRequest {
            scope: scope.clone(),
            placement: None,
        },
        cancel,
        progress,
    )
}

pub(crate) fn prepare_with_optimization(
    doc: &Document,
    settings: path_optimization::OptimizationSettings,
    cancel: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> Result<Plan, String> {
    let mut progress = progress;
    prepare_optimized_reported(
        doc,
        settings,
        &scope::PreparationScope::ActivePage,
        None,
        cancel,
        |event| {
            if let PreparationProgress::Artwork { completed, total } = event {
                progress(completed, total);
            }
        },
    )
    .map(|(plan, _)| plan)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod laser_regression_tests;

#[cfg(test)]
#[path = "processing/qualification_tests.rs"]
mod qualification_tests;
