//! One classified contact authority shared by scissors and endpoint trim/extend.
use super::*;
pub(super) struct Contacts {
    pub(super) had_contact: bool,
    pub(super) crossings: Vec<f64>,
}
pub(super) fn segment_contacts(
    target_segment: &PathSeg,
    cutter: &PathSeg,
    tolerance: f64,
    cancel: &AtomicBool,
    work: &mut usize,
) -> Result<Contacts, String> {
    let mut had_contact = false;
    let mut hits = Vec::new();
    *work += 1;
    if *work > MAX_INTERSECTION_WORK {
        return Err("Path intersection exceeds the complete comparison budget".into());
    }
    if overlapping(target_segment, cutter, tolerance) {
        return Err("Coincident overlapping paths cannot be trimmed unambiguously".into());
    }
    if let PathSeg::Line(line) = cutter {
        for hit in target_segment.intersect_line(*line) {
            if (-1e-10..=1.0 + 1e-10).contains(&hit.segment_t)
                && (-1e-10..=1.0 + 1e-10).contains(&hit.line_t)
            {
                had_contact = true;
                match classify_contact(
                    *target_segment,
                    *cutter,
                    hit.segment_t.clamp(0.0, 1.0),
                    hit.line_t.clamp(0.0, 1.0),
                    tolerance,
                    cancel,
                )? {
                    ContactClass::SeparatingCrossing => hits.push(hit.segment_t),
                    ContactClass::Touch => {}
                }
            }
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Path edit cancelled".into());
        }
    } else {
        let mut candidates = Vec::new();
        intersect_recursive(
            *target_segment,
            *cutter,
            0.,
            1.,
            0.,
            1.,
            tolerance,
            0,
            work,
            &mut candidates,
            cancel,
        )?;
        for (target_t, cutter_t) in coalesce_candidates(*target_segment, candidates, tolerance) {
            had_contact = true;
            let (target_t, cutter_t) =
                refine_contact(*target_segment, *cutter, target_t, cutter_t, tolerance)?;
            match classify_contact(
                *target_segment,
                *cutter,
                target_t,
                cutter_t,
                tolerance,
                cancel,
            )? {
                ContactClass::SeparatingCrossing => hits.push(target_t),
                ContactClass::Touch => {}
            }
        }
    }
    Ok(Contacts {
        had_contact,
        crossings: hits,
    })
}
