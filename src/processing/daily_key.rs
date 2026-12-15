//! Immutable identity for one daily preparation input snapshot.

use super::{placement::Placement, scope::PreparationScope, DailyRequest};
use crate::document::{Document, JobId, PageId};
use sha2::{Digest, Sha256};

const MAX_IDENTITY_BYTES: usize = 4_096;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DailyInputKey {
    revision: u64,
    active_job: JobId,
    active_page: PageId,
    request: DailyRequest,
    profile_id: Option<String>,
    profile_fingerprint: Option<String>,
    coordinate_identity: Option<String>,
    fingerprint: String,
}

impl DailyInputKey {
    pub(crate) fn capture(
        document: &Document,
        revision: u64,
        request: &DailyRequest,
        profile: Option<(String, String)>,
        coordinate_identity: Option<String>,
    ) -> Result<Self, String> {
        validate_document_identity(document)?;
        validate_request(request)?;
        let (profile_id, profile_fingerprint) = match profile {
            Some((id, fingerprint)) => {
                validate_identity("Machine profile identity", &id)?;
                validate_identity("Machine profile fingerprint", &fingerprint)?;
                (Some(id), Some(fingerprint))
            }
            None => (None, None),
        };
        if let Some(identity) = &coordinate_identity {
            validate_identity("Captured coordinate identity", identity)?;
        }
        let mut result = Self {
            revision,
            active_job: document.active_job,
            active_page: document.active_page,
            request: request.clone(),
            profile_id,
            profile_fingerprint,
            coordinate_identity,
            fingerprint: String::new(),
        };
        result.fingerprint = result.compute_fingerprint();
        Ok(result)
    }

    pub(crate) fn matches(
        &self,
        document: &Document,
        revision: u64,
        request: &DailyRequest,
        profile: Option<(String, String)>,
        coordinate_identity: Option<String>,
    ) -> bool {
        let (profile_id, profile_fingerprint) = match profile {
            Some((id, fingerprint)) => (Some(id), Some(fingerprint)),
            None => (None, None),
        };
        self.revision == revision
            && self.active_job == document.active_job
            && self.active_page == document.active_page
            && self.request == *request
            && self.profile_id == profile_id
            && self.profile_fingerprint == profile_fingerprint
            && self.coordinate_identity == coordinate_identity
    }

    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    fn compute_fingerprint(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(b"SparkLine daily preparation input v1\0");
        hash_u64(&mut digest, self.revision);
        hash_u64(&mut digest, self.active_job);
        hash_u64(&mut digest, self.active_page);
        hash_request(&mut digest, &self.request);
        hash_optional_string(&mut digest, self.profile_id.as_deref());
        hash_optional_string(&mut digest, self.profile_fingerprint.as_deref());
        hash_optional_string(&mut digest, self.coordinate_identity.as_deref());
        format!("{:x}", digest.finalize())
    }
}

fn validate_document_identity(document: &Document) -> Result<(), String> {
    if !document
        .jobs
        .iter()
        .any(|job| job.id == document.active_job)
    {
        return Err("Active Job identity does not exist".into());
    }
    if !document
        .pages
        .iter()
        .any(|page| page.id == document.active_page && page.job_id == document.active_job)
    {
        return Err("Active Page identity does not belong to the active Job".into());
    }
    Ok(())
}

fn validate_request(request: &DailyRequest) -> Result<(), String> {
    if let PreparationScope::Selected { roots } = &request.scope {
        if roots.is_empty() {
            return Err("Selected-only daily input requires at least one root".into());
        }
    }
    if let Some(placement) = &request.placement {
        validate_identity("Placement signature", &placement.signature)?;
        if placement
            .workspace_mm
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0 || *value > 10_000.0)
        {
            return Err("Placement workspace is invalid".into());
        }
    }
    Ok(())
}

fn validate_identity(label: &str, value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_IDENTITY_BYTES {
        return Err(format!(
            "{label} must contain between 1 and {MAX_IDENTITY_BYTES} bytes"
        ));
    }
    Ok(())
}

fn hash_request(digest: &mut Sha256, request: &DailyRequest) {
    match &request.scope {
        PreparationScope::ActivePage => digest.update([0]),
        PreparationScope::Selected { roots } => {
            digest.update([1]);
            hash_usize(digest, roots.len());
            for root in roots {
                hash_u64(digest, *root);
            }
        }
    }
    match &request.placement {
        None => digest.update([0]),
        Some(placement) => {
            digest.update([1]);
            hash_placement(digest, placement);
        }
    }
}

fn hash_placement(digest: &mut Sha256, placement: &Placement) {
    digest.update([placement.policy.hash_tag()]);
    for value in placement.initial_um {
        digest.update(value.to_le_bytes());
    }
    for value in placement.translation_um {
        digest.update(value.to_le_bytes());
    }
    match placement.anchor_target {
        None => digest.update([0]),
        Some((anchor, target)) => {
            digest.update([1, anchor_code(anchor)]);
            for value in target {
                digest.update(value.to_le_bytes());
            }
        }
    }
    match placement.finish_um {
        None => digest.update([0]),
        Some(point) => {
            digest.update([1]);
            for value in point {
                digest.update(value.to_le_bytes());
            }
        }
    }
    for value in placement.workspace_mm {
        digest.update(value.to_bits().to_le_bytes());
    }
    hash_string(digest, &placement.signature);
}

fn anchor_code(anchor: crate::machine::FrameAnchor) -> u8 {
    use crate::machine::FrameAnchor::*;
    match anchor {
        TopLeft => 0,
        TopCenter => 1,
        TopRight => 2,
        CenterLeft => 3,
        Center => 4,
        CenterRight => 5,
        BottomLeft => 6,
        BottomCenter => 7,
        BottomRight => 8,
    }
}

fn hash_optional_string(digest: &mut Sha256, value: Option<&str>) {
    match value {
        None => digest.update([0]),
        Some(value) => {
            digest.update([1]);
            hash_string(digest, value);
        }
    }
}

fn hash_string(digest: &mut Sha256, value: &str) {
    hash_usize(digest, value.len());
    digest.update(value.as_bytes());
}

fn hash_u64(digest: &mut Sha256, value: u64) {
    digest.update(value.to_le_bytes());
}

fn hash_usize(digest: &mut Sha256, value: usize) {
    digest.update((value as u64).to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;
    use crate::gcode_import::{ImportProfile, ReviewPrimitive};
    use crate::machine::FrameAnchor;
    use crate::processing::{prepare_daily_reported, MachineExportProfile, Motion};
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicBool;

    fn selected(root: u64) -> DailyRequest {
        DailyRequest {
            scope: PreparationScope::Selected {
                roots: BTreeSet::from([root]),
            },
            placement: None,
        }
    }

    fn placed_request(signature: &str) -> DailyRequest {
        DailyRequest {
            scope: PreparationScope::ActivePage,
            placement: Some(Placement {
                policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                initial_um: [5_000, 7_000],
                translation_um: [10_000, 12_000],
                anchor_target: Some((FrameAnchor::Center, [60_000, 70_000])),
                finish_um: Some([8_000, 9_000]),
                workspace_mm: [200.0, 180.0],
                signature: signature.into(),
            }),
        }
    }

    #[test]
    fn exact_input_races_invalidate_the_key() {
        let mut document = Document::default();
        let root = document.add("Root", Geometry::Rectangle, [10.0, 10.0], [20.0, 10.0]);
        let request = selected(root);
        let profile = Some(("machine-a".into(), "profile-a".into()));
        let key = DailyInputKey::capture(
            &document,
            7,
            &request,
            profile.clone(),
            Some("capture-a".into()),
        )
        .unwrap();
        assert!(key.matches(
            &document,
            7,
            &request,
            profile.clone(),
            Some("capture-a".into())
        ));
        assert!(!key.matches(
            &document,
            8,
            &request,
            profile.clone(),
            Some("capture-a".into())
        ));

        let mut other_page = document.clone();
        let page = other_page
            .add_page(other_page.active_job, "Other", [200.0, 180.0], [0.0, 0.0])
            .unwrap();
        other_page.set_active_page(page).unwrap();
        assert!(!key.matches(
            &other_page,
            7,
            &request,
            profile.clone(),
            Some("capture-a".into())
        ));

        let mut other_job = document.clone();
        other_job.add_job("Other Job").unwrap();
        assert!(!key.matches(
            &other_job,
            7,
            &request,
            profile.clone(),
            Some("capture-a".into())
        ));

        let different_selection = selected(root + 1);
        assert!(!key.matches(
            &document,
            7,
            &different_selection,
            profile.clone(),
            Some("capture-a".into())
        ));
        assert!(!key.matches(
            &document,
            7,
            &request,
            Some(("machine-b".into(), "profile-a".into())),
            Some("capture-a".into())
        ));
        assert!(!key.matches(
            &document,
            7,
            &request,
            Some(("machine-a".into(), "profile-b".into())),
            Some("capture-a".into())
        ));
        assert!(!key.matches(&document, 7, &request, profile, Some("capture-b".into())));
    }

    #[test]
    fn placement_and_fingerprint_are_exact_and_stable() {
        let document = Document::default();
        let request = placed_request("capture-a");
        let first = DailyInputKey::capture(&document, 3, &request, None, None).unwrap();
        let second = DailyInputKey::capture(&document, 3, &request, None, None).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.fingerprint().len(), 64);

        let mut changed = request.clone();
        changed.placement.as_mut().unwrap().translation_um[0] += 1;
        assert!(!first.matches(&document, 3, &changed, None, None));
        let changed = DailyInputKey::capture(&document, 3, &changed, None, None).unwrap();
        assert_ne!(first.fingerprint(), changed.fingerprint());
    }

    #[test]
    fn active_page_does_not_capture_an_implicit_selection() {
        let mut document = Document::default();
        let request = DailyRequest::default();
        let key = DailyInputKey::capture(&document, 9, &request, None, None).unwrap();
        document.add("Later", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
        assert!(key.matches(&document, 9, &request, None, None));
    }

    #[test]
    fn constructor_rejects_incomplete_or_unbounded_identities() {
        let document = Document::default();
        assert!(DailyInputKey::capture(
            &document,
            1,
            &DailyRequest::default(),
            Some((String::new(), "fingerprint".into())),
            None,
        )
        .is_err());
        assert!(DailyInputKey::capture(
            &document,
            1,
            &DailyRequest::default(),
            None,
            Some("x".repeat(MAX_IDENTITY_BYTES + 1)),
        )
        .is_err());
    }

    fn primitive_line(primitive: &ReviewPrimitive) -> ([f64; 2], bool, Option<f64>, f64) {
        match primitive {
            ReviewPrimitive::Line {
                to,
                rapid,
                feed_mm_min,
                power,
                ..
            } => (*to, *rapid, *feed_mm_min, *power),
            other => panic!("unexpected source primitive {other:?}"),
        }
    }

    fn assert_motion_matches_primitive(motion: Motion, primitive: &ReviewPrimitive) {
        let (to, rapid, feed, power) = primitive_line(primitive);
        assert_eq!(
            motion.end,
            [
                (to[0] * 1000.0).round() as i32,
                (to[1] * 1000.0).round() as i32
            ]
        );
        assert_eq!(rapid, motion.kind == 0);
        if motion.kind == 0 {
            assert_eq!(feed, None);
            assert_eq!(power, 0.0);
        } else {
            assert_eq!(feed, Some(f64::from(motion.feed) / 1000.0));
            assert_eq!(power, f64::from(motion.power));
        }
    }

    fn emitted_value(token: &str) -> f64 {
        token[1..].parse().unwrap()
    }

    fn assert_emitted_line_matches_motion(line: &str, motion: Motion) {
        let words = line.split_ascii_whitespace().collect::<Vec<_>>();
        assert_eq!(words[0], if motion.kind == 0 { "G0" } else { "G1" });
        assert_eq!(
            motion.end,
            [
                (emitted_value(words[1]) * 1000.0).round() as i32,
                (emitted_value(words[2]) * 1000.0).round() as i32,
            ]
        );
        if motion.kind == 0 {
            assert_eq!(words[3], "S0");
        } else {
            assert_eq!(f64::from(motion.feed) / 1000.0, emitted_value(words[3]));
            let expected_power = if motion.kind == 1 { motion.power } else { 0 };
            assert_eq!(expected_power, emitted_value(words[4]) as u32);
        }
    }

    #[test]
    fn nondefault_emitted_program_matches_independent_review_primitives() {
        let cancel = AtomicBool::new(false);
        let mut document = Document::default();
        let page_height = document.page_size()[1];
        document.add(
            "Placed",
            Geometry::Rectangle,
            [10.0, page_height - 40.0],
            [20.0, 10.0],
        );
        let request = DailyRequest {
            scope: PreparationScope::ActivePage,
            placement: Some(Placement {
                policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                initial_um: [5_000, 7_000],
                translation_um: [15_000, 20_000],
                anchor_target: None,
                finish_um: Some([8_000, 9_000]),
                workspace_mm: [200.0, 180.0],
                signature: "independent-parser-capture".into(),
            }),
        };
        let plan = prepare_daily_reported(&document, &request, &cancel, |_| {}).unwrap();
        let machine = MachineExportProfile {
            air: Default::default(),
            origin: crate::machine::OriginCorner::LowerLeft,
            policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
            s_max: 1_000,
            workspace_mm: [200.0, 180.0],
        };
        let emitted = plan.export_for_machine(&machine, &cancel).unwrap();
        let text = std::str::from_utf8(&emitted.bytes).unwrap();
        let seed = [
            f64::from(plan.initial_position[0]) / 1000.0,
            f64::from(plan.initial_position[1]) / 1000.0,
        ];
        let mut source = format!("G0 X{:.3} Y{:.3}\n", seed[0], seed[1]).into_bytes();
        let emitted_lines = text
            .lines()
            .filter(|line| line.starts_with("G0 X") || line.starts_with("G1 X"))
            .collect::<Vec<_>>();
        assert_eq!(emitted_lines.len(), plan.count);
        for (index, line) in emitted_lines.iter().enumerate() {
            assert_emitted_line_matches_motion(line, plan.motion(index).unwrap());
        }
        source.extend_from_slice(&emitted.bytes);
        let reviewed = crate::gcode_import::review_bytes(
            &source,
            &ImportProfile {
                air: Default::default(),
                workspace_mm: machine.workspace_mm,
                s_max: machine.s_max,
                declared_bounds: true,
                assumes_g54_page_origin: true,
            },
            &cancel,
            |_, _| {},
        )
        .unwrap();
        let mut parsed_lines = reviewed
            .primitives
            .iter()
            .filter(|primitive| matches!(primitive, ReviewPrimitive::Line { .. }))
            .collect::<Vec<_>>();
        if parsed_lines
            .first()
            .is_some_and(|primitive| match **primitive {
                ReviewPrimitive::Line {
                    from, to, rapid, ..
                } => from == [0.0, 0.0] && to == seed && rapid,
                _ => false,
            })
        {
            parsed_lines.remove(0);
        }

        assert_eq!(parsed_lines.len(), plan.count);
        for (index, primitive) in parsed_lines.into_iter().enumerate() {
            assert_motion_matches_primitive(plan.motion(index).unwrap(), primitive);
        }
    }
}
