use crate::document::{ArtworkLocation, ArtworkProcessingPolicy, Document};
use crate::linked_artwork::dependency_closure;
use std::collections::BTreeSet;

/// The artwork population requested for one preparation run.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum PreparationScope {
    /// Preserve the existing behavior: prepare eligible artwork on the active Page.
    #[default]
    ActivePage,
    /// Prepare only the explicitly selected roots. Dependencies may be evaluated,
    /// but are never emitted merely because a selected root depends on them.
    Selected { roots: BTreeSet<u64> },
}

/// Canonical, deterministic scope resolved against one document revision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedScope {
    roots: BTreeSet<u64>,
    evaluation_ids: BTreeSet<u64>,
}

impl PreparationScope {
    pub fn resolve(&self, document: &Document) -> Result<ResolvedScope, String> {
        let roots = match self {
            Self::ActivePage => document
                .active_objects()
                .filter(|object| !object.is_no_go())
                .map(|object| object.id)
                .collect(),
            Self::Selected { roots } => {
                validate_selected_roots(document, roots)?;
                roots.clone()
            }
        };
        let selected = roots.iter().copied().collect::<Vec<_>>();
        let evaluation_ids = dependency_closure(&document.linked_artwork, &selected);
        Ok(ResolvedScope {
            roots,
            evaluation_ids,
        })
    }
}

impl ResolvedScope {
    /// Whether an evaluated object is an output root for this preparation.
    pub fn emits(&self, object_id: u64) -> bool {
        self.roots.contains(&object_id)
    }

    pub fn roots(&self) -> &BTreeSet<u64> {
        &self.roots
    }

    /// Object identities needed to evaluate roots, including linked dependencies.
    pub fn evaluation_ids(&self) -> &BTreeSet<u64> {
        &self.evaluation_ids
    }
}

fn validate_selected_roots(document: &Document, roots: &BTreeSet<u64>) -> Result<(), String> {
    if roots.is_empty() {
        return Err("Selected-only preparation requires at least one artwork object".into());
    }

    let mut found = BTreeSet::new();
    for object in &document.objects {
        let id = &object.id;
        if !roots.contains(id) {
            continue;
        }
        if !found.insert(*id) {
            return Err(format!("Selected artwork identity {id} is duplicated"));
        }
        if object.location != ArtworkLocation::Page(document.active_page) {
            return Err(format!("Selected artwork {id} is not on the active Page"));
        }
        if !object.visible {
            return Err(format!("Selected artwork {id} is hidden"));
        }
        if object.is_no_go() {
            return Err(format!(
                "Selected artwork {id} is a no-go zone and cannot be machined"
            ));
        }
        if !object.processing_assigned {
            return Err(format!(
                "Selected artwork {id} is not assigned to processing"
            ));
        }
        if object.processing_policy == ArtworkProcessingPolicy::ReferenceOnly {
            return Err(format!("Selected artwork {id} is reference-only"));
        }
        let layer = document
            .layer(object.layer_id)
            .ok_or_else(|| format!("Selected artwork {id} has no processing layer"))?;
        if layer.job_id != document.active_job || !layer.is_processing_output() {
            return Err(format!(
                "Selected artwork {id} is not assigned to an enabled output layer"
            ));
        }
        if !object.processing_policy.allows_program(&layer.program) {
            return Err(format!(
                "Selected artwork {id} is incompatible with its processing program"
            ));
        }
    }
    if let Some(id) = roots.difference(&found).next() {
        return Err(format!("Selected artwork {id} does not exist"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Geometry, LayerMode};
    use crate::linked_artwork::{LinkKind, LinkedArtwork};
    use crate::palette::PaletteKey;
    use crate::processing::{prepare_reported, prepare_scoped_reported, Plan};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn selected(ids: impl IntoIterator<Item = u64>) -> PreparationScope {
        PreparationScope::Selected {
            roots: ids.into_iter().collect(),
        }
    }

    fn prepare_scope(document: &Document, scope: &PreparationScope) -> Plan {
        prepare_scoped_reported(document, scope, &AtomicBool::new(false), |_| {}).unwrap()
    }

    fn powered_x(plan: &Plan) -> Vec<i32> {
        (0..plan.count)
            .map(|index| plan.motion(index).unwrap())
            .filter(|motion| motion.kind == 1)
            .map(|motion| motion.end[0])
            .collect()
    }

    #[test]
    fn active_page_signature_is_canonical_and_excludes_other_locations() {
        let mut document = Document::default();
        let first = document.add("First", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        let second = document.add("Second", Geometry::Ellipse, [20.0, 0.0], [10.0, 10.0]);
        document.objects[1].location = ArtworkLocation::Unplaced {
            unplaced_job: document.active_job,
        };

        let resolved = PreparationScope::ActivePage.resolve(&document).unwrap();
        assert_eq!(resolved.roots(), &BTreeSet::from([first]));
        assert_eq!(resolved.evaluation_ids(), &BTreeSet::from([first]));
        assert!(resolved.emits(first));
        assert!(!resolved.emits(second));
    }

    #[test]
    fn selected_scope_evaluates_link_dependencies_without_emitting_them() {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        let output = document.add("Output", Geometry::Rectangle, [20.0, 0.0], [10.0, 10.0]);
        document.linked_artwork.push(LinkedArtwork {
            id: 1,
            source_id: source,
            additional_source_ids: Vec::new(),
            clone_frame: None,
            output_id: output,
            output_anchor: [20.0, 0.0],
            kind: LinkKind::Clone,
            resolved_input_sha256: "input".into(),
            resolved_output_sha256: "output".into(),
        });

        let resolved = selected([output]).resolve(&document).unwrap();
        assert_eq!(resolved.roots(), &BTreeSet::from([output]));
        assert_eq!(resolved.evaluation_ids(), &BTreeSet::from([source, output]));
        assert!(resolved.emits(output));
        assert!(!resolved.emits(source));
        assert_eq!(resolved, selected([output]).resolve(&document).unwrap());
    }

    #[test]
    fn selected_scope_rejects_empty_missing_and_non_active_roots() {
        let mut document = Document::default();
        assert!(selected([]).resolve(&document).is_err());
        assert!(selected([999]).resolve(&document).is_err());

        let id = document.add("Detached", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        document.objects[0].location = ArtworkLocation::Unplaced {
            unplaced_job: document.active_job,
        };
        assert!(selected([id]).resolve(&document).is_err());
    }

    #[test]
    fn selected_scope_rejects_ineligible_processing_roots() {
        let mut document = Document::default();
        let id = document.add("Root", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);

        document.objects[0].visible = false;
        assert!(selected([id]).resolve(&document).is_err());
        document.objects[0].visible = true;

        document.objects[0].processing_assigned = false;
        assert!(selected([id]).resolve(&document).is_err());
        document.objects[0].processing_assigned = true;

        document.objects[0].processing_policy = ArtworkProcessingPolicy::ReferenceOnly;
        assert!(selected([id]).resolve(&document).is_err());
        document.objects[0].processing_policy = ArtworkProcessingPolicy::Any;

        document.layers[0].enabled = false;
        assert!(selected([id]).resolve(&document).is_err());
        document.layers[0].enabled = true;

        document.layers[0].palette_key = Some(PaletteKey::Tool1);
        assert!(selected([id]).resolve(&document).is_err());
        document.layers[0].palette_key = None;

        document.objects[0].processing_policy = ArtworkProcessingPolicy::FillOnly;
        assert!(selected([id]).resolve(&document).is_err());
    }

    #[test]
    fn selected_line_preparation_emits_only_the_requested_root() {
        let mut document = Document::default();
        let selected_id = document.add("Selected", Geometry::Rectangle, [10.0, 10.0], [20.0, 20.0]);
        document.add(
            "Not selected",
            Geometry::Rectangle,
            [120.0, 10.0],
            [20.0, 20.0],
        );

        let plan = prepare_scope(&document, &selected([selected_id]));
        let x = powered_x(&plan);
        assert!(!x.is_empty());
        assert!(x.iter().all(|coordinate| *coordinate <= 30_000));
    }

    #[test]
    fn active_page_scope_is_byte_and_timing_identical_to_original_preparation() {
        let mut document = Document::default();
        document.add("First", Geometry::Rectangle, [10.0, 10.0], [20.0, 20.0]);
        document.add("Second", Geometry::Ellipse, [50.0, 10.0], [20.0, 20.0]);
        let original = prepare_reported(&document, &AtomicBool::new(false), |_| {}).unwrap();
        let scoped = prepare_scope(&document, &PreparationScope::ActivePage);

        assert_eq!(scoped.id, original.id);
        assert_eq!(scoped.data, original.data);
        assert_eq!(scoped.count, original.count);
        assert_eq!(scoped.seconds.to_bits(), original.seconds.to_bits());
        assert_eq!(
            scoped.powered_length_mm.to_bits(),
            original.powered_length_mm.to_bits()
        );
        assert_eq!(
            scoped.travel_length_mm.to_bits(),
            original.travel_length_mm.to_bits()
        );
    }

    #[test]
    fn selected_fill_does_not_group_an_unselected_island() {
        let mut document = Document::default();
        document.layers[0]
            .update_primary_stage(|stage| stage.set_mode(LayerMode::Fill).unwrap())
            .unwrap();
        let selected_id = document.add(
            "Selected fill",
            Geometry::Rectangle,
            [10.0, 10.0],
            [20.0, 20.0],
        );
        document.add(
            "Unselected island",
            Geometry::Rectangle,
            [120.0, 10.0],
            [20.0, 20.0],
        );

        let plan = prepare_scope(&document, &selected([selected_id]));
        let x = powered_x(&plan);
        assert!(!x.is_empty());
        assert!(x.iter().all(|coordinate| *coordinate <= 30_000));
    }

    #[test]
    fn selected_raster_excludes_an_unselected_line_object() {
        let mut document = Document::default();
        document.add(
            "Unselected line",
            Geometry::Rectangle,
            [120.0, 10.0],
            [20.0, 20.0],
        );
        let image_layer = document
            .add_layer("Image", [180, 20, 20], LayerMode::Image, 1_200.0, 40.0)
            .unwrap();
        document.layers[1]
            .update_primary_stage(|stage| stage.sample_interval_mm = 1.0)
            .unwrap();
        let image_id = document.add(
            "Selected image",
            Geometry::Image {
                width: 2,
                height: 2,
                rgba: Arc::new(vec![
                    0, 0, 0, 255, 255, 255, 255, 255, 0, 0, 0, 255, 255, 255, 255, 255,
                ]),
            },
            [10.0, 10.0],
            [2.0, 2.0],
        );
        document.assign_layer(&[image_id], image_layer).unwrap();

        let plan = prepare_scope(&document, &selected([image_id]));
        let x = powered_x(&plan);
        assert!(!x.is_empty());
        assert!(x.iter().all(|coordinate| *coordinate < 20_000));
    }

    #[test]
    fn selected_scope_does_not_hide_invalid_unselected_link_state() {
        let mut document = Document::default();
        let selected_id = document.add("Selected", Geometry::Rectangle, [10.0, 10.0], [20.0, 20.0]);
        let output = document.add(
            "Broken linked output",
            Geometry::Rectangle,
            [50.0, 10.0],
            [20.0, 20.0],
        );
        document.linked_artwork.push(LinkedArtwork {
            id: 1,
            source_id: u64::MAX,
            additional_source_ids: Vec::new(),
            clone_frame: None,
            output_id: output,
            output_anchor: [50.0, 10.0],
            kind: LinkKind::Clone,
            resolved_input_sha256: "0".repeat(64),
            resolved_output_sha256: "1".repeat(64),
        });

        assert!(prepare_scoped_reported(
            &document,
            &selected([selected_id]),
            &AtomicBool::new(false),
            |_| {}
        )
        .is_err());
    }
}

#[cfg(test)]
mod selected_eligibility_tests {
    use super::*;
    use crate::document::Geometry;
    #[test]
    fn unassigned_unselected_artwork_does_not_block_selected_output() {
        let mut document = Document::default();
        let selected = document.add("Selected", Geometry::Rectangle, [10., 10.], [20., 20.]);
        let other = document.add("Not machining", Geometry::Rectangle, [50., 50.], [20., 20.]);
        document.unassign_processing(&[other]).unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        assert!(super::super::prepare_reported(&document, &cancel, |_| {}).is_err());
        let scope = PreparationScope::Selected {
            roots: BTreeSet::from([selected]),
        };
        assert!(super::super::prepare_scoped_reported(&document, &scope, &cancel, |_| {}).is_ok());
    }
}
