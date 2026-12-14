//! Exact native calibration publication, shared by UI workers and automation.
use super::ownership;
use crate::calibration::{self, CalibrationArtwork, GeneratedCalibration, ProcessMode};
use crate::document::{ContentSource, Document, GeneratorSource, Geometry, GroupId, Op};
use crate::palette::PaletteKey;
use kurbo::{PathEl, Shape};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub(crate) fn publish_proposal_with_cancel(
    document: &mut Document,
    proposal: &GeneratedCalibration,
    replace_group: Option<GroupId>,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    let mut draft = document.clone();
    let first = publish_proposal_inner(&mut draft, proposal, replace_group, cancel)?;
    draft.validate()?;
    if cancel.load(Ordering::Relaxed) {
        return Err("Calibration publication cancelled".into());
    }
    *document = draft;
    Ok(first)
}

fn claim_calibration_palette_layer(
    document: &mut Document,
    key: PaletteKey,
    name: &str,
    reusable: &std::collections::HashSet<u64>,
) -> Result<u64, String> {
    if let Some(existing) = document
        .active_job_layers()
        .find(|layer| layer.palette_key == Some(key))
    {
        if !reusable.contains(&existing.id)
            || document
                .objects
                .iter()
                .any(|object| object.layer_id == existing.id)
        {
            return Err(format!(
                "The calibration {} layer is already used outside this test; separate that artwork or create a new test",
                key.stable_name()
            ));
        }
    }
    let id = document.resolve_palette_layer(key)?;
    let unique = unique_layer_name(document, name);
    let layer = document
        .layers
        .iter_mut()
        .find(|layer| layer.id == id)
        .ok_or("Calibration palette layer disappeared")?;
    layer.name = unique;
    layer.color = key.display_rgb();
    layer.palette_key = Some(key);
    layer.enabled = true;
    layer.view_enabled = true;
    Ok(id)
}

fn publish_proposal_inner(
    document: &mut Document,
    proposal: &GeneratedCalibration,
    replace_group: Option<GroupId>,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    let checkpoint = || {
        if cancel.load(Ordering::Relaxed) {
            Err("Calibration publication cancelled".to_string())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    proposal.stored.validate().map_err(|e| e.to_string())?;
    let language = proposal.stored.config.output_language;
    if proposal.pages.is_empty() || proposal.cells.is_empty() {
        return Err("Calibration proposal is empty".into());
    }
    let size = proposal.pages[0].size_mm;
    if proposal
        .pages
        .iter()
        .enumerate()
        .any(|(i, p)| p.index != i || p.size_mm != size)
    {
        return Err("Calibration proposal has inconsistent Pages".into());
    }
    let previous = replace_group
        .map(|id| ownership::resolve_with_cancel(document, id, cancel))
        .transpose()?;
    let mut candidate_layers = std::collections::HashSet::new();
    let mut page_ids;
    let instance_id;
    if let Some(previous) = &previous {
        if !previous.stored.results.is_empty()
            && (previous.stored.config != proposal.stored.config
                || previous.stored.results != proposal.stored.results)
        {
            return Err("Recorded observations belong to the saved test. Create a separate test to change its definition".into());
        }
        document.set_active_page(previous.pages[0])?;
        debug_assert_eq!(document.active_job, previous.job_id);
        let removed: std::collections::HashSet<_> = document
            .groups
            .iter()
            .filter(|g| previous.groups.contains(&g.id))
            .flat_map(|g| g.member_ids.iter().copied())
            .collect();
        candidate_layers.extend(
            document
                .objects
                .iter()
                .filter(|o| removed.contains(&o.id))
                .map(|o| o.layer_id),
        );
        // An edited Page with unrelated artwork is not resized implicitly.
        for &page in previous.pages.iter().take(proposal.pages.len()) {
            let current = document
                .pages
                .iter()
                .find(|p| p.id == page)
                .ok_or("Saved test Page is missing")?;
            if current.size != size
                && document
                    .objects
                    .iter()
                    .any(|o| o.location.is_page(page) && !removed.contains(&o.id))
            {
                return Err("This test Page contains other artwork. Keep its size or create a separate test".into());
            }
        }
        for &id in &previous.groups {
            document.remove_group(id)?;
        }
        document.objects.retain(|o| !removed.contains(&o.id));
        page_ids = previous
            .pages
            .iter()
            .copied()
            .take(proposal.pages.len())
            .collect::<Vec<_>>();
        instance_id = previous
            .stored
            .publication
            .as_ref()
            .map_or(document.next_group_id, |p| p.instance_id);
    } else {
        let y = document
            .pages
            .iter()
            .map(|p| p.origin[1] + p.size[1])
            .fold(0.0_f64, f64::max)
            + 40.;
        document.add_job(&language.text("lab.output.job"))?;
        let page = document
            .pages
            .iter_mut()
            .find(|p| p.id == document.active_page)
            .unwrap();
        page.name = language.numbered("lab.output.page", 1);
        page.origin = [0., y];
        page_ids = vec![page.id];
        candidate_layers.insert(document.active_layer_id());
        instance_id = document.next_group_id;
    }
    if let Some(previous) = &previous {
        let old_language = previous.stored.config.output_language;
        let job = document
            .jobs
            .iter_mut()
            .find(|job| job.id == previous.job_id)
            .unwrap();
        if job.name == old_language.text("lab.output.job") {
            job.name = language.text("lab.output.job");
        }
        for (index, id) in page_ids.iter().enumerate() {
            let page = document
                .pages
                .iter_mut()
                .find(|page| page.id == *id)
                .unwrap();
            if page.name == old_language.numbered("lab.output.page", index + 1) {
                page.name = language.numbered("lab.output.page", index + 1);
            }
        }
    }
    for &id in &page_ids {
        document.pages.iter_mut().find(|p| p.id == id).unwrap().size = size;
    }
    let active = document.active_page_record()?.clone();
    for page in proposal.pages.iter().skip(page_ids.len()) {
        let id = document.add_page(
            active.job_id,
            &language.numbered("lab.output.page", page.index + 1),
            page.size_mm,
            [
                active.origin[0] + page.index as f64 * (size[0] + 40.),
                active.origin[1],
            ],
        )?;
        page_ids.push(id);
    }
    let center_offsets: Vec<_> = proposal
        .pages
        .iter()
        .map(|page| {
            [
                (page.size_mm[0] - proposal.footprint_mm[0]).max(0.0) / 2.0,
                (page.size_mm[1] - proposal.footprint_mm[1]).max(0.0) / 2.0,
            ]
        })
        .collect();
    // Only obsolete layers owned by this replacement may release their names.
    for id in &candidate_layers {
        if !document.objects.iter().any(|object| object.layer_id == *id) {
            if let Some(layer) = document.layers.iter_mut().find(|layer| layer.id == *id) {
                layer.name = format!("__replaced_test_layer_{id}");
            }
        }
    }
    let mut members = vec![Vec::<u64>::new(); proposal.pages.len()];
    let mut roles = vec![Vec::<String>::new(); proposal.pages.len()];
    let mut publication_groups = Vec::with_capacity(proposal.pages.len());
    let mut first_object = None;
    let first_cell = proposal
        .cells
        .first()
        .ok_or("Calibration proposal has no sample recipe")?;
    let sample_layer = claim_calibration_palette_layer(
        document,
        PaletteKey::Blue,
        &language.text("lab.output.samples"),
        &candidate_layers,
    )?;
    let exact_program = first_cell.recipe.processing_program()?;
    let sample_layer_record = document
        .layers
        .iter_mut()
        .find(|layer| layer.id == sample_layer)
        .ok_or("Calibration sample layer disappeared")?;
    let allocated_id = sample_layer_record.program.stages()[0].id;
    let exact_stage = exact_program
        .stages()
        .first()
        .filter(|_| exact_program.stages().len() == 1)
        .ok_or("Calibration sample recipe must contain one processing stage")?;
    sample_layer_record.replace_program(crate::document::ProcessingProgram::new(
        vec![crate::document::ProcessingStage {
            id: allocated_id,
            name: exact_stage.name.clone(),
            enabled: exact_stage.enabled,
            recipe: exact_stage.recipe.clone(),
        }],
        exact_program.global_passes(),
    )?)?;
    for cell in &proposal.cells {
        checkpoint()?;
        let page_id = *page_ids
            .get(cell.page)
            .ok_or("Calibration cell references a missing page")?;
        let offset = center_offsets[cell.page];
        let origin = [cell.origin_mm[0] + offset[0], cell.origin_mm[1] + offset[1]];
        let (geometry, image_source) = match &cell.artwork {
            CalibrationArtwork::Vector(paths) => (normalized_paths(paths, cell.size_mm)?, None),
            CalibrationArtwork::Raster {
                width,
                height,
                rgba,
            } => {
                let rgba = Arc::new(rgba.clone());
                let original = crate::image_tools::ImageSource::new(
                    *width,
                    *height,
                    Arc::clone(&rgba),
                    cell.size_mm,
                )
                .map_err(|error| format!("Invalid calibration raster: {error:?}"))?;
                let mut source = crate::image_tools::StoredImageEdits::new(original);
                source.tone.dither = match cell.recipe.dither {
                    calibration::DitherAlgorithm::None => crate::image_tools::Dither::None,
                    calibration::DitherAlgorithm::Threshold => {
                        crate::image_tools::Dither::Threshold
                    }
                    calibration::DitherAlgorithm::Ordered => crate::image_tools::Dither::Ordered4x4,
                    calibration::DitherAlgorithm::FloydSteinberg => {
                        crate::image_tools::Dither::FloydSteinberg
                    }
                    calibration::DitherAlgorithm::Atkinson => crate::image_tools::Dither::Atkinson,
                    calibration::DitherAlgorithm::Stucki => crate::image_tools::Dither::Stucki,
                };
                (
                    Geometry::Image {
                        width: *width,
                        height: *height,
                        rgba,
                    },
                    Some(ContentSource::Image(Box::new(source))),
                )
            }
        };
        let id = document.add(
            &language.numbered("lab.output.sample", &cell.id),
            geometry,
            origin,
            cell.size_mm,
        );
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.location = (page_id).into();
        object.layer_id = sample_layer;
        object.color = PaletteKey::Blue.display_rgb();
        object.fill =
            (cell.recipe.mode == ProcessMode::Fill).then_some(PaletteKey::Blue.display_rgb());
        object.stroke_width_mm = if cell.recipe.mode == ProcessMode::Line {
            0.1
        } else {
            0.0
        };
        object.content_source = image_source;
        members[cell.page].push(id);
        roles[cell.page].push(format!("sample:{}", cell.id));
        first_object.get_or_insert(id);
    }
    let labels_layer = if proposal
        .pages
        .iter()
        .any(|page| !page.header_paths.is_empty() || !page.grid_paths.is_empty())
    {
        let layer = claim_calibration_palette_layer(
            document,
            PaletteKey::Gray,
            &language.text("lab.output.annotations"),
            &candidate_layers,
        )?;
        let annotation = proposal.stored.config.annotation_recipe();
        let record = document
            .layers
            .iter_mut()
            .find(|candidate| candidate.id == layer)
            .ok_or("Calibration annotation layer disappeared")?;
        let allocated_id = record
            .program
            .stages()
            .first()
            .map(|stage| stage.id)
            .ok_or("Calibration annotation layer has no processing stage")?;
        record.replace_program(crate::document::ProcessingProgram::single(
            crate::document::ProcessingStage {
                id: allocated_id,
                name: "Line".into(),
                enabled: true,
                recipe: crate::document::StageRecipe::line(
                    annotation.speed_mm_min,
                    annotation.power_percent,
                ),
            },
        )?)?;
        Some(layer)
    } else {
        None
    };
    for (index, page) in proposal.pages.iter().enumerate() {
        checkpoint()?;
        let mut paths = page.header_paths.clone();
        paths.extend(page.grid_paths.clone());
        if !paths.is_empty() {
            let (geometry, origin, size) =
                normalized_absolute_paths(&paths, center_offsets[index])?;
            let id = document.add(
                &language.text("lab.output.annotation_geometry"),
                geometry,
                origin,
                size,
            );
            let object = document
                .objects
                .iter_mut()
                .find(|object| object.id == id)
                .unwrap();
            object.location = (page_ids[index]).into();
            object.layer_id = labels_layer.unwrap();
            object.color = PaletteKey::Gray.display_rgb();
            object.stroke_width_mm = 0.1;
            members[index].push(id);
            roles[index].push("annotations".into());
        }
        let group_id = document.create_group(
            page_ids[index],
            &language.text("lab.output.group"),
            &members[index],
        )?;
        publication_groups.push(group_id);
        let group = document
            .groups
            .iter_mut()
            .find(|group| group.id == group_id)
            .unwrap();
        let mut stored = proposal.stored.clone();
        stored.schema_version = 2;
        stored.publication = Some(calibration::CalibrationPublication {
            instance_id,
            page_index: index,
            page_count: proposal.pages.len(),
            page_size_mm: size,
            margin_mm: proposal.margin_mm,
            integrity: None,
        });
        group.source = Some(GeneratorSource::Calibration(Box::new(stored)));
    }
    if let Some(labels) = labels_layer {
        let at = document
            .layers
            .iter()
            .position(|layer| layer.id == labels)
            .unwrap();
        let annotation = document.layers.remove(at);
        let first_sample = document
            .layers
            .iter()
            .position(|layer| layer.id == sample_layer)
            .ok_or("Calibration sample layer disappeared while ordering annotations")?;
        document.layers.insert(first_sample, annotation);
    }
    let first = first_object.ok_or("Calibration proposal created no artwork")?;
    let first_layer = document
        .objects
        .iter()
        .find(|o| o.id == first)
        .unwrap()
        .layer_id;
    document.set_active_layer(first_layer)?;
    for id in candidate_layers {
        if !document.objects.iter().any(|o| o.layer_id == id) {
            document.remove_layer(id)?;
        }
    }
    if let Some(previous) = previous {
        let surplus = &previous.pages[page_ids.len().min(previous.pages.len())..];
        document.remove_pages_if_empty(surplus)?;
    }
    // Capture the final staged artifact, including final processing order. Runtime
    // identity allocation is intentionally outside the canonical manifest.
    for (index, group_id) in publication_groups.iter().enumerate() {
        checkpoint()?;
        let group = document
            .groups
            .iter_mut()
            .find(|g| g.id == *group_id)
            .ok_or("Calibration publication group disappeared")?;
        let Some(GeneratorSource::Calibration(stored)) = &mut group.source else {
            return Err("Calibration publication source disappeared".into());
        };
        // Schema 4 selects the compact-publication manifest domain. This pending
        // state exists only inside the unpublished candidate and is completed below.
        stored.schema_version = 4;
        let group = document
            .groups
            .iter()
            .find(|g| g.id == *group_id)
            .ok_or("Calibration publication group disappeared")?;
        let integrity =
            crate::calibration_integrity::capture_page(document, group, &roles[index], cancel)?;
        let group = document
            .groups
            .iter_mut()
            .find(|g| g.id == *group_id)
            .unwrap();
        let Some(GeneratorSource::Calibration(stored)) = &mut group.source else {
            return Err("Calibration publication source disappeared".into());
        };
        stored.publication.as_mut().unwrap().integrity = Some(integrity);
    }
    crate::calibration_integrity::verify_job(document, active.job_id, cancel)?;
    Ok(first)
}

fn normalized_paths(paths: &[kurbo::BezPath], size: [f64; 2]) -> Result<Geometry, String> {
    if size[0] <= 0.0 || size[1] <= 0.0 {
        return Err("Calibration sample size is invalid".into());
    }
    let mut ops = vec![];
    for path in paths {
        append_normalized_ops(&mut ops, path, [0.0, 0.0], size);
    }
    if ops.is_empty() {
        Err("Calibration sample geometry is empty".into())
    } else {
        Ok(Geometry::Path { ops })
    }
}

fn normalized_absolute_paths(
    paths: &[kurbo::BezPath],
    offset: [f64; 2],
) -> Result<(Geometry, [f64; 2], [f64; 2]), String> {
    let mut bounds = None;
    for path in paths {
        let value = path.bounding_box();
        bounds = Some(bounds.map_or(value, |current: kurbo::Rect| current.union(value)));
    }
    let bounds = bounds.ok_or("Calibration annotation geometry is empty")?;
    let size = [bounds.width().max(1e-9), bounds.height().max(1e-9)];
    let mut ops = vec![];
    for path in paths {
        append_normalized_ops(&mut ops, path, [bounds.x0, bounds.y0], size);
    }
    Ok((
        Geometry::Path { ops },
        [bounds.x0 + offset[0], bounds.y0 + offset[1]],
        size,
    ))
}

fn append_normalized_ops(
    ops: &mut Vec<Op>,
    path: &kurbo::BezPath,
    origin: [f64; 2],
    size: [f64; 2],
) {
    let point = |p: kurbo::Point| [(p.x - origin[0]) / size[0], (p.y - origin[1]) / size[1]];
    for element in path.elements() {
        ops.push(match *element {
            PathEl::MoveTo(p) => Op::M(point(p)),
            PathEl::LineTo(p) => Op::L(point(p)),
            PathEl::QuadTo(a, b) => Op::Q(point(a), point(b)),
            PathEl::CurveTo(a, b, c) => Op::C(point(a), point(b), point(c)),
            PathEl::ClosePath => Op::Z,
        });
    }
}

fn unique_layer_name(document: &Document, base: &str) -> String {
    if !document
        .layers
        .iter()
        .any(|layer| layer.job_id == document.active_job && layer.name == base)
    {
        return base.into();
    }
    (2..)
        .map(|index| format!("{base} {index}"))
        .find(|name| {
            !document
                .layers
                .iter()
                .any(|layer| layer.job_id == document.active_job && layer.name == *name)
        })
        .unwrap()
}
