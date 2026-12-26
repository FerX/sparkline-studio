//! Explicit source color mapping applied to a detached import proposal.
use super::{check_cancel, PreparedImport};
use crate::{
    document::{Document, ImportedFormat, LayerId},
    layer_defaults::LayerProgramDefaults,
    palette::PaletteKey,
};
use std::{collections::BTreeMap, sync::atomic::AtomicBool};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Destination {
    Existing(LayerId),
    Palette(PaletteKey),
}

#[derive(Debug)]
pub(super) struct ColorMapping {
    pub(super) color: [u8; 3],
    pub(super) checked: bool,
    pub(super) pages: std::collections::BTreeSet<crate::document::PageId>,
    pub(super) objects: Vec<u64>,
    pub(super) destination: Option<Destination>,
}

pub(super) fn collect_colors(document: &Document, first_id: u64) -> Vec<ColorMapping> {
    let mut groups = BTreeMap::new();
    for object in &document.objects {
        if object.id >= first_id
            && !matches!(object.geometry, crate::document::Geometry::Image { .. })
            && object
                .imported_source
                .as_ref()
                .is_some_and(|source| source.format == ImportedFormat::Svg)
        {
            let row = groups.entry(object.color).or_insert_with(|| ColorMapping {
                color: object.color,
                checked: false,
                pages: Default::default(),
                objects: Vec::new(),
                destination: None,
            });
            row.objects.push(object.id);
            if let crate::document::ArtworkLocation::Page(page) = object.location {
                row.pages.insert(page);
            }
        }
    }
    groups.into_values().collect()
}

pub(super) fn apply_colors(
    mut prepared: PreparedImport,
    cancel: &AtomicBool,
    defaults: &LayerProgramDefaults,
) -> Result<PreparedImport, String> {
    let mut by_layer = BTreeMap::<_, Vec<_>>::new();
    for mapping in std::mem::take(&mut prepared.svg_colors) {
        if let Some(layer) = mapping.destination {
            by_layer.entry(layer).or_default().extend(mapping.objects);
        }
    }
    for (layer, objects) in by_layer {
        check_cancel(cancel)?;
        let layer = match layer {
            Destination::Existing(id) => id,
            Destination::Palette(key) => prepared
                .document
                .resolve_palette_layer_with_defaults(key, defaults)?,
        };
        prepared.document.assign_layer(&objects, layer)?;
    }
    prepared.raster_count = 0;
    prepared.changes = Default::default();
    check_cancel(cancel)?;
    prepared.document.validate()?;
    Ok(prepared)
}
