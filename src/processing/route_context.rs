//! Resolve one placement frame for optimization and final packing.
use super::*;

pub(super) fn resolve(
    units: &[PreparedUnit],
    placement: Option<&placement::Placement>,
    cancel: &AtomicBool,
) -> Result<(GridPoint, Option<placement::Placement>), String> {
    let Some(request) = placement else {
        return Ok(([0, 0], None));
    };
    let mut resolved = request.clone();
    if let Some((anchor, target)) = request.anchor_target {
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut include = |point: GridPoint| {
            bounds[0] = bounds[0].min(point[0]);
            bounds[1] = bounds[1].min(point[1]);
            bounds[2] = bounds[2].max(point[0]);
            bounds[3] = bounds[3].max(point[1]);
        };
        for unit in units {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match &unit.payload {
                PreparedPayload::PlainLine { points, .. } => {
                    for (index, point) in points.iter().enumerate() {
                        if index % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                            return Err("Cancelled".into());
                        }
                        include(*point);
                    }
                }
                PreparedPayload::Fixed { entry, steps, .. } => {
                    let mut previous = *entry;
                    for (index, step) in steps.iter().enumerate() {
                        if index % 4096 == 0 && cancel.load(Ordering::Relaxed) {
                            return Err("Cancelled".into());
                        }
                        let step = step?;
                        if step.kind == 1 {
                            include(previous);
                            include(step.end);
                        }
                        previous = step.end;
                    }
                }
            }
        }
        if bounds[0] > bounds[2] || bounds[1] > bounds[3] {
            return Err("Placement requires powered geometry".into());
        }
        let source = crate::machine::frame_anchor(bounds, anchor);
        for axis in 0..2 {
            resolved.translation_um[axis] = target[axis]
                .checked_sub(source[axis])
                .ok_or("Anchor translation overflow")?;
        }
        resolved.anchor_target = None;
    }
    let mut start = [0; 2];
    for (axis, value) in start.iter_mut().enumerate() {
        *value = request.initial_um[axis]
            .checked_sub(resolved.translation_um[axis])
            .ok_or("Optimizer start overflow")?;
    }
    Ok((start, Some(resolved)))
}
