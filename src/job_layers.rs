//! Job-local processing-layer transfer policy and recipe comparison.

use crate::document::{JobId, Layer};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerTransferPolicy {
    /// Keep machining behavior by reusing an exactly equal destination recipe or
    /// cloning the source recipe with a fresh identity.
    PreserveRecipes,
}

pub(crate) fn recipe_equivalent(a: &Layer, b: &Layer) -> bool {
    a.name == b.name
        && a.palette_key == b.palette_key
        && a.color == b.color
        && a.enabled == b.enabled
        && a.material_links == b.material_links
        && a.program.global_passes() == b.program.global_passes()
        && a.program.stages().len() == b.program.stages().len()
        && a.program
            .stages()
            .iter()
            .zip(b.program.stages())
            .all(|(left, right)| {
                left.name == right.name
                    && left.enabled == right.enabled
                    && left.recipe == right.recipe
            })
}

pub(crate) fn unique_layer_name<'a>(
    base: &str,
    job_id: JobId,
    layers: impl Iterator<Item = &'a Layer>,
) -> String {
    let names = layers
        .filter(|layer| layer.job_id == job_id)
        .map(|layer| layer.name.as_str())
        .collect::<std::collections::HashSet<_>>();
    if !names.contains(base) {
        return base.into();
    }
    (2..=10_000)
        .map(|suffix| format!("{base} copy {suffix}"))
        .find(|candidate| !names.contains(candidate.as_str()))
        .expect("the layer budget prevents exhausting 10,000 suffixes")
}
