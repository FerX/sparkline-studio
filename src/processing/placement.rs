//! Host finalization: source artwork stays untouched; every consumer sees one plan.
use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placement {
    pub policy: CoordinatePolicy,
    pub initial_um: [i32; 2],
    pub translation_um: [i32; 2],
    pub anchor_target: Option<(crate::machine::FrameAnchor, [i32; 2])>,
    pub finish_um: Option<[i32; 2]>,
    pub workspace_mm: [f64; 2],
    /// Immutable input signature, including any coordinate capture identity.
    pub signature: String,
}

impl Plan {
    /// Consume the sole mutable plan before publication. Reuses its packed allocation.
    pub(crate) fn finalize(
        mut self,
        placement: &Placement,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        self.validate_with_cancel(cancel)?;
        if self.placement_identity.is_some() {
            return Err("Plan is already finalized".into());
        }
        if (placement.signature.is_empty() || placement.signature.len() > 4096)
            || placement
                .workspace_mm
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 10_000.)
        {
            return Err("Invalid finalized placement request".into());
        }
        let in_bounds = |point| {
            placement
                .policy
                .validate_point(point, placement.workspace_mm)
                .is_ok()
        };
        placement
            .policy
            .validate_point(placement.initial_um, placement.workspace_mm)?;
        if let Some(finish) = placement.finish_um {
            placement
                .policy
                .validate_point(finish, placement.workspace_mm)?;
        }
        let translation = if let Some((anchor, target)) = placement.anchor_target {
            let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
            let mut previous = self.initial_position;
            for index in 0..self.count {
                if index % 4096 == 0 && cancel.load(Ordering::Acquire) {
                    return Err("Cancelled".into());
                }
                let motion = self.motion(index)?;
                if motion.kind == 1 {
                    for point in [previous, motion.end] {
                        bounds[0] = bounds[0].min(point[0]);
                        bounds[1] = bounds[1].min(point[1]);
                        bounds[2] = bounds[2].max(point[0]);
                        bounds[3] = bounds[3].max(point[1]);
                    }
                }
                previous = motion.end;
            }
            let source = crate::machine::frame_anchor(bounds, anchor);
            [
                target[0]
                    .checked_sub(source[0])
                    .ok_or("Anchor translation overflow")?,
                target[1]
                    .checked_sub(source[1])
                    .ok_or("Anchor translation overflow")?,
            ]
        } else {
            placement.translation_um
        };
        let source_start = [
            self.initial_position[0]
                .checked_add(translation[0])
                .ok_or("Placed start overflow")?,
            self.initial_position[1]
                .checked_add(translation[1])
                .ok_or("Placed start overflow")?,
        ];
        if self.motion(0)?.kind != 0 && source_start != placement.initial_um {
            if !in_bounds(source_start) {
                return Err("Placed source start exceeds workspace".into());
            }
            // Preserve a powered path whose source begins exactly at zero: insert
            // an explicit laser-off approach rather than changing its start.
            let old_len = self.data.len();
            self.data
                .try_reserve(RECORD)
                .map_err(|_| "Not enough memory for placed approach")?;
            self.data.resize(old_len + RECORD, 0);
            self.data.copy_within(0..old_len, RECORD);
            self.data[..RECORD].fill(0);
            for axis in 0..2 {
                self.data[axis * 4..axis * 4 + 4]
                    .copy_from_slice(&self.initial_position[axis].to_le_bytes());
            }
            self.data[24..28].copy_from_slice(&1_u32.to_le_bytes());
            self.count += 1;
            for boundary in &mut self.boundaries {
                *boundary += 1;
            }
            for (index, span) in self.provenance.iter_mut().enumerate() {
                if index != 0 {
                    span.start_motion += 1;
                }
                span.end_motion += 1;
            }
        }
        let mut metrics = Builder::new(placement.workspace_mm)?;
        metrics.current = placement.initial_um;
        let mut position = placement.initial_um;
        let mut written = 0;
        let mut removed_first = false;
        for index in 0..self.count {
            if index % 4096 == 0 && cancel.load(Ordering::Acquire) {
                return Err("Cancelled".into());
            }
            let mut motion = self.motion(index)?;
            for (axis, offset) in translation.iter().enumerate() {
                motion.end[axis] = motion.end[axis]
                    .checked_add(*offset)
                    .ok_or("Placed motion coordinate overflow")?;
            }
            // Only a redundant first laser-off approach may disappear. A powered
            // segment cannot collapse through integer translation.
            if index == 0 && motion.kind == 0 && motion.end == position {
                removed_first = true;
                continue;
            }
            validate_motion_policy(motion, position, placement.workspace_mm, placement.policy)?;
            let length = dist(position, motion.end);
            if written % STRIDE == 0 {
                metrics.checkpoints.push((written, metrics.seconds));
            }
            metrics.sum += length;
            metrics.seconds += duration(position, motion);
            if motion.kind == 1 {
                metrics.powered += length / 1000.;
            } else {
                metrics.travel += length / 1000.;
            }
            motion.distance = metrics.sum;
            let offset = written * RECORD;
            self.data
                .copy_within(index * RECORD..(index + 1) * RECORD, offset);
            self.data[offset..offset + 4].copy_from_slice(&motion.end[0].to_le_bytes());
            self.data[offset + 4..offset + 8].copy_from_slice(&motion.end[1].to_le_bytes());
            self.data[offset + 28..offset + 36].copy_from_slice(&motion.distance.to_le_bytes());
            position = motion.end;
            written += 1;
        }
        self.data.truncate(written * RECORD);
        if removed_first {
            for boundary in &mut self.boundaries {
                *boundary -= 1;
            }
            for span in &mut self.provenance {
                span.start_motion = span.start_motion.saturating_sub(1);
                span.end_motion -= 1;
            }
        }
        let mut terminal_return = false;
        if let Some(finish) = placement.finish_um.filter(|p| *p != position) {
            terminal_return = true;
            let motion = Motion {
                end: finish,
                kind: 0,
                feed: 0,
                power: 0,
                segment: 0,
                pass: 1,
                distance: metrics.sum + dist(position, finish),
            };
            validate_motion_policy(motion, position, placement.workspace_mm, placement.policy)?;
            if written % STRIDE == 0 {
                metrics.checkpoints.push((written, metrics.seconds));
            }
            metrics.seconds += duration(position, motion);
            metrics.travel += dist(position, finish) / 1000.;
            self.data
                .try_reserve(RECORD)
                .map_err(|_| "Not enough memory for final return")?;
            for value in finish {
                self.data.extend_from_slice(&value.to_le_bytes());
            }
            for value in [0_u32, 0, 0, 0, 1] {
                self.data.extend_from_slice(&value.to_le_bytes());
            }
            self.data.extend_from_slice(&motion.distance.to_le_bytes());
            written += 1;
            *self.boundaries.last_mut().ok_or("Missing final boundary")? = written;
            if let Some(span) = self.provenance.last_mut() {
                span.end_motion = written;
            }
            position = finish;
        }
        let display_bounds = if placement.policy == CoordinatePolicy::ManualPositioning {
            let x = f64::from(translation[0]) / 1000.;
            let y = f64::from(translation[1]) / 1000.;
            let mut bounds = [x, y, x + self.page[0], y + self.page[1]];
            for point in [placement.initial_um, position] {
                bounds[0] = bounds[0].min(f64::from(point[0]) / 1000.);
                bounds[1] = bounds[1].min(f64::from(point[1]) / 1000.);
                bounds[2] = bounds[2].max(f64::from(point[0]) / 1000.);
                bounds[3] = bounds[3].max(f64::from(point[1]) / 1000.);
            }
            bounds
        } else {
            [0., 0., placement.workspace_mm[0], placement.workspace_mm[1]]
        };
        let extent = [
            display_bounds[2] - display_bounds[0],
            display_bounds[3] - display_bounds[1],
        ];
        let scale = 900. / extent[0].max(extent[1]);
        metrics.size = extent.map(|v| (v * scale).ceil().max(1.) as usize);
        metrics.thumb = vec![255; metrics.size[0] * metrics.size[1] * 4];
        // Thumbnails are display-only. Reproject the retained raster/vector
        // surface instead of replacing raster tones with scan-line strokes.
        if extent[0].max(extent[1]) > self.page[0].max(self.page[1]) {
            // In a reduction, inverse nearest sampling can miss thin features entirely.
            // Project each source sample and retain the strongest ink per display pixel.
            let [sw, sh] = self.thumbnail_size;
            let [dw, dh] = metrics.size;
            let [dx, dy] = translation.map(|v| f64::from(v) / 1000.);
            for (y, row) in self.thumbnail.chunks_exact(sw * 4).enumerate() {
                if y.is_multiple_of(32) && cancel.load(Ordering::Acquire) {
                    return Err("Cancelled".into());
                }
                let wy = (1. - y as f64 / (sh - 1).max(1) as f64) * self.page[1] + dy;
                let ty = ((display_bounds[3] - wy) / extent[1] * (dh - 1) as f64).round();
                if ty < 0. || ty >= dh as f64 {
                    continue;
                }
                for (x, pixel) in row.chunks_exact(4).enumerate() {
                    if pixel[0] == 255 {
                        continue;
                    }
                    let wx = x as f64 / (sw - 1).max(1) as f64 * self.page[0] + dx;
                    let tx = ((wx - display_bounds[0]) / extent[0] * (dw - 1) as f64).round();
                    if tx < 0. || tx >= dw as f64 {
                        continue;
                    }
                    let target = (ty as usize * dw + tx as usize) * 4;
                    if pixel[0] < metrics.thumb[target] {
                        metrics.thumb[target..target + 4].copy_from_slice(pixel);
                    }
                }
            }
        } else {
            for y in 0..metrics.size[1] {
                if y % 32 == 0 && cancel.load(Ordering::Acquire) {
                    return Err("Cancelled".into());
                }
                for x in 0..metrics.size[0] {
                    let world_x = x as f64 / (metrics.size[0] - 1).max(1) as f64
                        * (display_bounds[2] - display_bounds[0])
                        + display_bounds[0]
                        - f64::from(translation[0]) / 1000.;
                    let world_y = (1. - y as f64 / (metrics.size[1] - 1).max(1) as f64)
                        * (display_bounds[3] - display_bounds[1])
                        + display_bounds[1]
                        - f64::from(translation[1]) / 1000.;
                    if world_x < 0.
                        || world_y < 0.
                        || world_x > self.page[0]
                        || world_y > self.page[1]
                    {
                        continue;
                    }
                    let source_x = (world_x / self.page[0] * (self.thumbnail_size[0] - 1) as f64)
                        .round() as i64;
                    let source_y = ((1. - world_y / self.page[1])
                        * (self.thumbnail_size[1] - 1) as f64)
                        .round() as i64;
                    if source_x >= 0
                        && source_y >= 0
                        && source_x < self.thumbnail_size[0] as i64
                        && source_y < self.thumbnail_size[1] as i64
                    {
                        let source =
                            (source_y as usize * self.thumbnail_size[0] + source_x as usize) * 4;
                        let target = (y * metrics.size[0] + x) * 4;
                        metrics.thumb[target..target + 4]
                            .copy_from_slice(&self.thumbnail[source..source + 4]);
                    }
                }
            }
        }
        self.coordinate_policy = placement.policy;
        self.display_bounds = display_bounds;
        self.count = written;
        self.terminal_return = terminal_return;
        self.initial_position = placement.initial_um;
        self.placement_identity = Some(placement.signature.clone());
        self.page = placement.workspace_mm;
        self.seconds = metrics.seconds;
        self.powered_length_mm = metrics.powered;
        self.travel_length_mm = metrics.travel;
        self.checkpoints = metrics.checkpoints;
        self.thumbnail = metrics.thumb;
        self.thumbnail_size = metrics.size;
        self.final_position = position;
        self.id = self.checked_id(cancel)?;
        self.validate_with_cancel(cancel)?;
        Ok(self)
    }

    /// A nondefault plan must never pass through the engine's zero-start serializer.
    pub(super) fn serialize_placed(
        &self,
        s_max: u32,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, String> {
        self.serialize_oriented(
            s_max,
            crate::machine::OriginCorner::LowerLeft,
            self.page,
            self.coordinate_policy,
            Default::default(),
            cancel,
        )
    }

    pub(super) fn serialize_oriented(
        &self,
        s_max: u32,
        origin: crate::machine::OriginCorner,
        workspace: [f64; 2],
        policy: CoordinatePolicy,
        air_plan: crate::machine::automation::AirPlan,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, String> {
        self.validate_with_cancel(cancel)?;
        if !(1..=1_000_000).contains(&s_max) {
            return Err("Invalid controller power maximum".into());
        }
        let mut output = Vec::new();
        resources::reserve(&mut output, 256)?;
        output.extend_from_slice(b"(SparkLine finalized GRBL 1.1h M4)\n");
        if self.is_placed() {
            output.extend_from_slice(b"(Captured G54 start; explicit finalized travel)\n");
        } else {
            output.extend_from_slice(b"(Offline G54 start; explicit finalized travel)\n");
        }
        output.extend_from_slice(b"M5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nM4 S0\n");
        // A placed path may omit its first rapid when already at the start.
        // Establish both absolute axes with power off even in a standalone file.
        if !self.is_placed() || self.motion(0)?.kind != 0 {
            let initial = origin.map_um(self.initial_position, workspace)?;
            policy.validate_point(initial, workspace)?;
            resources::reserve(&mut output, 128)?;
            super::serialization::motion_line(&mut output, initial, 0, 0, 0);
        }
        let mut boundary = 0;
        let air = air_plan.output;
        if (air_plan.whole_job || self.needs_air()) && air == Default::default() {
            return Err("Air Assist is required by a layer but unavailable on this device".into());
        }
        let mut spans = self.provenance.iter().peekable();
        let mut air_on = false;
        if air.is_native() {
            output.extend_from_slice(air.command(false));
        }
        for index in 0..self.count {
            if index % 4096 == 0 && cancel.load(Ordering::Acquire) {
                return Err("Cancelled".into());
            }
            let motion = self.motion(index)?;
            while spans.peek().is_some_and(|span| span.end_motion <= index) {
                spans.next();
            }
            let requested = !(self.terminal_return && index + 1 == self.count)
                && (air_plan.whole_job
                    || spans
                        .peek()
                        .is_some_and(|span| span.start_motion <= index && span.air_assist));
            if requested != air_on {
                resources::reserve(&mut output, 32)?;
                output.extend_from_slice(b"S0\n");
                output.extend_from_slice(air.command(requested));
                air_on = requested;
            }
            let power = ((u64::from(motion.power) * u64::from(s_max) + 500) / 1000) as u32;
            if motion.power > 0 && power == 0 {
                return Err(
                    "A powered motion rounds to zero at this controller power resolution".into(),
                );
            }
            let native = origin.map_um(motion.end, workspace)?;
            policy.validate_point(native, workspace)?;
            resources::reserve(&mut output, 128)?;
            super::serialization::motion_line(&mut output, native, motion.kind, motion.feed, power);
            if index + 1 == self.boundaries[boundary] {
                output.extend_from_slice(b"S0\n");
                boundary += 1;
            }
        }
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        resources::reserve(&mut output, 32)?;
        if air_on {
            output.extend_from_slice(b"S0\n");
            output.extend_from_slice(air.command(false));
        }
        output.extend_from_slice(b"M5\nS0\n");
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Plan {
        let mut builder = Builder::new([400., 400.]).unwrap();
        builder
            .append([10_000, 10_000], 0, 0, 0, (1, 1), false)
            .unwrap();
        for point in [
            [30_000, 10_000],
            [30_000, 30_000],
            [10_000, 30_000],
            [10_000, 10_000],
        ] {
            builder
                .append(point, 1, 1_000_000, 200, (1, 1), true)
                .unwrap();
        }
        builder.boundaries.push(5);
        builder.provenance.push(PlanProvenance {
            air_assist: false,
            start_motion: 0,
            end_motion: 5,
            layer_id: 1,
            stage_id: 1,
            stage_name: "Line".into(),
            stage_order: 0,
            global_repeat: 0,
            local_pass: 1,
            sub_layer_order: 0,
        });
        builder.finish(&AtomicBool::new(false)).unwrap()
    }
    fn placement() -> Placement {
        Placement {
            policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
            initial_um: [50_000, 50_000],
            translation_um: [40_000, 40_000],
            anchor_target: None,
            finish_um: None,
            workspace_mm: [400., 400.],
            signature: "captured-epoch1-sequence3".into(),
        }
    }

    #[test]
    fn quality870_placed_program_round_trips_without_sidecar() {
        use crate::gcode_import::{review_bytes, ReviewPrimitive};
        let c = AtomicBool::new(false);
        let placed = fixture().finalize(&placement(), &c).unwrap();
        for origin in crate::machine::OriginCorner::ALL {
            let profile = MachineExportProfile {
                origin,
                workspace_mm: [400.; 2],
                s_max: 1000,
                policy: CoordinatePolicy::DeclaredBounds,
                air: Default::default(),
            };
            let bound = placed.export_for_machine(&profile, &c).unwrap();
            let reviewed = review_bytes(
                &bound.bytes,
                &profile.external_import_profile(true),
                &c,
                |_, _| {},
            )
            .unwrap();
            let cuts: Vec<_> = reviewed
                .primitives
                .iter()
                .filter_map(|p| match p {
                    ReviewPrimitive::Line {
                        from, to, power, ..
                    } if *power > 0. => Some((*from, *to)),
                    _ => None,
                })
                .collect();
            assert_eq!(cuts.len(), placed.count);
            let mut last = placed.initial_position;
            for (i, (from, to)) in cuts.into_iter().enumerate() {
                let end = placed.motion(i).unwrap().end;
                assert_eq!(from, last.map(|v| f64::from(v) / 1000.));
                assert_eq!(to, end.map(|v| f64::from(v) / 1000.));
                last = end;
            }
        }
    }
    #[test]
    fn quality870_origin_changes_invalidate_external_review() {
        let mut p = MachineExportProfile {
            origin: crate::machine::OriginCorner::LowerLeft,
            workspace_mm: [400.; 2],
            s_max: 1000,
            policy: CoordinatePolicy::DeclaredBounds,
            air: Default::default(),
        };
        let c = AtomicBool::new(false);
        let b = fixture().export_for_machine(&p, &c).unwrap();
        let r = crate::gcode_import::review_bytes(
            &b.bytes,
            &p.external_import_profile(true),
            &c,
            |_, _| {},
        )
        .unwrap();
        p.origin = crate::machine::OriginCorner::UpperRight;
        assert!(admit_external_program(&r, &p, true, &c).is_err());
        let offline = fixture().export_for_machine(&p, &c).unwrap();
        assert!(!String::from_utf8_lossy(&offline.bytes).contains("Captured G54 start"));
    }

    #[test]
    fn quality870_downsampling_does_not_erase_a_thin_mark() {
        let mut plan = fixture();
        plan.thumbnail.fill(255);
        let offset = (121 * plan.thumbnail_size[0] + 101) * 4;
        plan.thumbnail[offset..offset + 4].copy_from_slice(&[21, 22, 23, 255]);
        let mut config = placement();
        config.workspace_mm = [1600., 1600.];
        let placed = plan.finalize(&config, &AtomicBool::new(false)).unwrap();
        assert!(placed
            .thumbnail
            .chunks_exact(4)
            .any(|p| p == [21, 22, 23, 255]));
    }

    #[test]
    fn placement_preserves_retained_raster_tones_instead_of_scanline_substitution() {
        let mut plan = fixture();
        let offset = (225 * plan.thumbnail_size[0] + 225) * 4;
        plan.thumbnail[offset..offset + 4].copy_from_slice(&[23, 45, 67, 255]);
        let placed = plan
            .finalize(&placement(), &AtomicBool::new(false))
            .unwrap();
        let target = (135 * placed.thumbnail_size[0] + 315) * 4;
        assert_eq!(&placed.thumbnail[target..target + 4], &[23, 45, 67, 255]);
        assert_eq!(&placed.thumbnail[..4], &[255; 4]);
    }
    #[test]
    fn placed_plan_reuses_allocation_and_removes_only_redundant_first_travel() {
        let plan = fixture();
        let count = plan.count;
        let allocation = plan.data.as_ptr();
        let placed = plan
            .finalize(&placement(), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(placed.data.as_ptr(), allocation);
        assert_eq!(placed.count, count - 1);
        assert_eq!(placed.initial_position, [50_000, 50_000]);
        assert_eq!(placed.position_at(0.), [50., 50.]);
        assert_eq!(placed.motion(0).unwrap().kind, 1);
        assert_eq!(placed.powered_length_mm, 80.);
        assert_eq!(placed.travel_length_mm, 0.);
        placed.validate().unwrap();
    }
    #[test]
    fn explicit_finish_is_one_laser_off_motion_with_complete_provenance() {
        let mut options = placement();
        options.finish_um = Some([5_000, 6_000]);
        let placed = fixture()
            .finalize(&options, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(placed.final_position, [5_000, 6_000]);
        let last = placed.motion(placed.count - 1).unwrap();
        assert_eq!((last.kind, last.power, last.feed), (0, 0, 0));
        assert_eq!(placed.provenance.last().unwrap().end_motion, placed.count);
        assert_eq!(*placed.boundaries.last().unwrap(), placed.count);
        assert_eq!(placed.position_at(placed.seconds), [5., 6.]);
        placed.validate().unwrap();
        let code = String::from_utf8(placed.export(&AtomicBool::new(false)).unwrap()).unwrap();
        assert!(!code.contains("G0 X0.000 Y0.000"));
        assert_eq!(code.matches("G0 X5.000 Y6.000 S0").count(), 1);
    }
    #[test]
    fn placement_rejects_overflow_workspace_cancellation_and_double_finalization() {
        let cancel = AtomicBool::new(false);
        let mut options = placement();
        options.translation_um = [i32::MAX, 0];
        assert!(fixture().finalize(&options, &cancel).is_err());
        options = placement();
        options.initial_um = [-1, 0];
        assert!(fixture().finalize(&options, &cancel).is_err());
        options = placement();
        options.finish_um = Some([400_001, 0]);
        assert!(fixture().finalize(&options, &cancel).is_err());
        assert!(fixture()
            .finalize(&placement(), &AtomicBool::new(true))
            .is_err());
        let placed = fixture().finalize(&placement(), &cancel).unwrap();
        assert!(placed.finalize(&placement(), &cancel).is_err());
    }
    #[test]
    fn identity_pins_initial_position_and_signature_even_for_same_endpoints() {
        let cancel = AtomicBool::new(false);
        let mut options = placement();
        options.initial_um = [40_000, 40_000];
        let first = fixture().finalize(&options, &cancel).unwrap();
        options.signature.push_str("-new-basis");
        let second = fixture().finalize(&options, &cancel).unwrap();
        assert_eq!(first.data, second.data);
        assert_ne!(first.id, second.id);
        let mut tampered = first.clone();
        tampered.initial_position[0] += 1;
        assert!(tampered.validate().is_err());
    }
    #[test]
    fn placed_power_binding_preserves_coordinates_and_rejects_zero_power_rounding() {
        let cancel = AtomicBool::new(false);
        let placed = fixture().finalize(&placement(), &cancel).unwrap();
        let bound = placed
            .export_for_machine(
                &MachineExportProfile {
                    air: Default::default(),
                    origin: crate::machine::OriginCorner::LowerLeft,
                    policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                    s_max: 2000,
                    workspace_mm: [400., 400.],
                },
                &cancel,
            )
            .unwrap();
        let text = std::str::from_utf8(&bound.bytes).unwrap();
        assert!(text.contains(" S400\n"));
        assert!(!text.contains("G0 X0.000 Y0.000"));
        assert_eq!(bound.source_plan_id, placed.id);
        assert_eq!(
            bound.program_sha256,
            format!("{:x}", Sha256::digest(bound.bytes.as_slice()))
        );
        assert!(placed
            .export_for_machine(
                &MachineExportProfile {
                    air: Default::default(),
                    origin: crate::machine::OriginCorner::LowerLeft,
                    policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                    s_max: 1,
                    workspace_mm: [400., 400.]
                },
                &cancel
            )
            .is_err());
    }
}

#[cfg(test)]
mod anchor_tests {
    use super::*;
    #[test]
    fn all_nine_anchors_preserve_exact_odd_micrometre_geometry() {
        let cancel = AtomicBool::new(false);
        let mut document = Document::default();
        document.add(
            "Odd",
            Geometry::Rectangle,
            [10.001, 20.003],
            [20.001, 30.003],
        );
        let base = prepare(&document, &cancel, |_, _| {}).unwrap();
        let target = [100_000, 100_000];
        let page_height = (document.page_size()[1] * 1000.).round() as i32;
        let bounds = [10_001, page_height - 50_006, 30_002, page_height - 20_003];
        for anchor in crate::machine::FrameAnchor::ALL {
            let placement = Placement {
                policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                initial_um: target,
                translation_um: [0, 0],
                anchor_target: Some((anchor, target)),
                finish_um: None,
                workspace_mm: [400., 400.],
                signature: format!("anchor-{anchor:?}"),
            };
            let placed = base.clone().finalize(&placement, &cancel).unwrap();
            let source = crate::machine::frame_anchor(bounds, anchor);
            let delta = [target[0] - source[0], target[1] - source[1]];
            let removed_first = usize::from(placed.count < base.count);
            for index in removed_first..base.count {
                let original = base.motion(index).unwrap();
                let motion = placed.motion(index - removed_first).unwrap();
                assert_eq!(
                    motion.end,
                    [original.end[0] + delta[0], original.end[1] + delta[1]]
                );
                assert_eq!(
                    (motion.kind, motion.feed, motion.power),
                    (original.kind, original.feed, original.power)
                );
            }
            assert_eq!(placed.powered_length_mm, base.powered_length_mm);
            placed.validate().unwrap();
        }
    }
    #[test]
    fn default_daily_request_retains_exact_identity_metrics_pixels_and_bytes() {
        let cancel = AtomicBool::new(false);
        let mut document = Document::default();
        document.add("Exact", Geometry::Rectangle, [10., 20.], [20., 30.]);
        let settings = path_optimization::OptimizationSettings::default();
        let (oracle, _) = super::super::prepare_optimized_reported(
            &document,
            settings,
            &scope::PreparationScope::ActivePage,
            None,
            &cancel,
            |_| {},
        )
        .unwrap();
        let daily = super::super::prepare_daily_reported(
            &document,
            &DailyRequest::default(),
            &cancel,
            |_| {},
        )
        .unwrap();
        assert_eq!(oracle.id, daily.id);
        assert_eq!(oracle.data, daily.data);
        assert_eq!(oracle.thumbnail, daily.thumbnail);
        assert_eq!(oracle.seconds.to_bits(), daily.seconds.to_bits());
        assert_eq!(
            oracle.export(&cancel).unwrap(),
            daily.export(&cancel).unwrap()
        );
        assert_eq!(oracle.checkpoints, daily.checkpoints);
    }
}

#[cfg(test)]
mod initial_edge_tests {
    use super::*;
    #[test]
    fn source_powered_at_zero_gets_explicit_approach_for_nonmatching_capture() {
        let cancel = AtomicBool::new(false);
        let mut builder = Builder::new([400., 400.]).unwrap();
        builder
            .append([10_000, 0], 1, 1_000_000, 200, (1, 1), true)
            .unwrap();
        builder
            .append([10_000, 10_000], 1, 1_000_000, 200, (2, 1), true)
            .unwrap();
        builder.boundaries.push(2);
        let base = builder.finish(&cancel).unwrap();
        assert_eq!(base.motion(0).unwrap().kind, 1);
        let placed = base
            .clone()
            .finalize(
                &Placement {
                    policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                    initial_um: [50_000, 50_000],
                    translation_um: [10_000, 20_000],
                    anchor_target: None,
                    finish_um: None,
                    workspace_mm: [400., 400.],
                    signature: "source-at-zero".into(),
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(placed.count, base.count + 1);
        assert_eq!(placed.motion(0).unwrap().end, [10_000, 20_000]);
        assert_eq!(placed.motion(0).unwrap().kind, 0);
        assert_eq!(placed.motion(1).unwrap().kind, 1);
        assert_eq!(placed.powered_length_mm, base.powered_length_mm);
        placed.validate().unwrap();
    }
}

#[cfg(test)]
mod resource_tests {
    use super::*;
    #[test]
    #[ignore = "Explicit local million-motion resource measurement"]
    fn million_motion_finalization_reuses_packed_buffer() {
        let cancel = AtomicBool::new(false);
        let mut builder = Builder::capture([400., 400.]);
        for index in 0..1_000_000 {
            let end = if index % 2 == 0 {
                [1_000, 1_000]
            } else {
                [2_000, 1_000]
            };
            builder
                .append(end, 1, 1_000_000, 200, (1, 1), false)
                .unwrap();
        }
        builder.boundaries.push(1_000_000);
        let base = builder.finish(&cancel).unwrap();
        let allocation = base.data.as_ptr();
        let started = std::time::Instant::now();
        let placed = base
            .finalize(
                &Placement {
                    policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                    initial_um: [10_000, 10_000],
                    translation_um: [10_000, 10_000],
                    anchor_target: None,
                    finish_um: None,
                    workspace_mm: [400., 400.],
                    signature: "million-motion-resource".into(),
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(placed.data.as_ptr(), allocation);
        assert_eq!(placed.count, 1_000_000);
        eprintln!(
            "finalization_seconds={:.6} packed_bytes={} thumbnail_bytes={} checkpoints={}",
            started.elapsed().as_secs_f64(),
            placed.data.len(),
            placed.thumbnail.len(),
            placed.checkpoints.len()
        );
    }
}

#[cfg(test)]
mod frame_daily_tests {
    use super::*;
    #[test]
    fn frame_uses_captured_start_and_excludes_terminal_return() {
        let cancel = AtomicBool::new(false);
        let mut builder = Builder::new([400., 400.]).unwrap();
        builder
            .append([10_000, 0], 1, 1_000_000, 200, (1, 1), true)
            .unwrap();
        builder
            .append([10_000, 10_000], 1, 1_000_000, 200, (2, 1), true)
            .unwrap();
        builder.boundaries.push(2);
        let base = builder.finish(&cancel).unwrap();
        let placed = base
            .finalize(
                &Placement {
                    policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
                    initial_um: [50_000, 60_000],
                    translation_um: [50_000, 60_000],
                    anchor_target: None,
                    finish_um: Some([1_000, 2_000]),
                    workspace_mm: [400., 400.],
                    signature: "frame-finalized".into(),
                },
                &cancel,
            )
            .unwrap();
        assert_eq!(placed.motion(0).unwrap().kind, 1);
        let outline = crate::machine::build_frame_outline_cancellable(
            &placed,
            crate::machine::FrameShape::Rectangle,
            &cancel,
        )
        .unwrap();
        assert_eq!(outline.source_bounds_um, [50_000, 60_000, 60_000, 70_000]);
        assert_eq!(outline.source_plan_id, placed.id);
        assert_eq!(placed.framing_motion_count(), placed.count - 1);
    }
}
