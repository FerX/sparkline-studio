//! Processed raster samples for the calibration editor preview.
//!
//! Pixel processing belongs to the calibration worker. The UI only uploads the
//! already-processed sample that is visible on the selected preview page.

use crate::calibration::{CalibrationArtwork, CalibrationError, GeneratedCalibration};
use crate::image_tools::{self, CancellationToken, ImageError, ImageSource};
use eframe::egui;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ProcessedRasterPreview {
    pub(super) cell_id: String,
    pub(super) page: usize,
    pub(super) origin_mm: [f64; 2],
    pub(super) size_mm: [f64; 2],
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Arc<Vec<u8>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct RasterPreviewSet {
    rasters: Vec<ProcessedRasterPreview>,
}

impl RasterPreviewSet {
    pub(super) fn for_page(&self, page: usize) -> impl Iterator<Item = &ProcessedRasterPreview> {
        self.rasters
            .iter()
            .filter(move |raster| raster.page == page)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.rasters.len()
    }
}

/// Process every raster cell once, on the calibration worker.
///
/// `image_tools::process` owns the per-image pixel budget and checks `cancel`
/// throughout luminance and dithering passes. Vector cells require no preview
/// payload and are intentionally skipped.
pub(super) fn build(
    generated: &GeneratedCalibration,
    cancel: &CancellationToken,
) -> Result<RasterPreviewSet, CalibrationError> {
    let mut rasters = Vec::new();
    for cell in &generated.cells {
        if cancel.is_cancelled() {
            return Err(CalibrationError::Cancelled);
        }
        let CalibrationArtwork::Raster {
            width,
            height,
            rgba,
        } = &cell.artwork
        else {
            continue;
        };
        let source = ImageSource::new(*width, *height, Arc::new(rgba.clone()), cell.size_mm)
            .map_err(map_image_error)?;
        let settings = cell.recipe.image_tone().ok_or_else(|| {
            CalibrationError::Invalid(format!(
                "raster sample {} does not use image processing",
                cell.id
            ))
        })?;
        let processed =
            image_tools::process(&source, &settings, cancel).map_err(map_image_error)?;
        rasters.push(ProcessedRasterPreview {
            cell_id: cell.id.clone(),
            page: cell.page,
            origin_mm: cell.origin_mm,
            size_mm: cell.size_mm,
            width: processed.width,
            height: processed.height,
            rgba: processed.rgba,
        });
    }
    Ok(RasterPreviewSet { rasters })
}

fn map_image_error(error: ImageError) -> CalibrationError {
    match error {
        ImageError::Cancelled => CalibrationError::Cancelled,
        ImageError::PixelBudgetExceeded => {
            CalibrationError::BudgetExceeded("raster preview pixel budget exceeded".into())
        }
        other => CalibrationError::Invalid(format!("raster preview failed: {other:?}")),
    }
}

/// UI-owned GPU cache. Changing generation releases every stale texture; within a
/// generation each raster is uploaded at most once, when its page is painted.
#[derive(Default)]
pub(super) struct RasterTextureCache {
    generation: u64,
    textures: HashMap<String, egui::TextureHandle>,
}

impl RasterTextureCache {
    pub(super) fn texture<'a>(
        &'a mut self,
        ctx: &egui::Context,
        generation: u64,
        raster: &ProcessedRasterPreview,
    ) -> &'a egui::TextureHandle {
        if self.generation != generation {
            self.generation = generation;
            self.textures.clear();
        }
        self.textures
            .entry(raster.cell_id.clone())
            .or_insert_with(|| {
                ctx.load_texture(
                    format!("calibration-raster-{generation}-{}", raster.cell_id),
                    egui::ColorImage::from_rgba_unmultiplied(
                        [raster.width as usize, raster.height as usize],
                        raster.rgba.as_slice(),
                    ),
                    egui::TextureOptions::LINEAR,
                )
            })
    }

    pub(super) fn clear(&mut self) {
        self.textures.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calibration::{
        CalibrationCell, CalibrationConfig, CalibrationPage, ManualSetup, ProcessMode, Recipe,
        StoredCalibration,
    };

    fn generated(artwork: CalibrationArtwork, recipe: Recipe) -> GeneratedCalibration {
        GeneratedCalibration {
            pages: vec![CalibrationPage {
                index: 0,
                size_mm: [100.0, 80.0],
                header_paths: vec![],
                grid_paths: vec![],
            }],
            cells: vec![CalibrationCell {
                id: "R1C1".into(),
                row: 0,
                column: 0,
                page: 0,
                origin_mm: [4.0, 5.0],
                size_mm: [12.0, 12.0],
                color: [0, 0, 0],
                recipe,
                manual_setup: ManualSetup::default(),
                artwork,
                swept_values: vec![],
            }],
            footprint_mm: [20.0, 20.0],
            margin_mm: 4.0,
            stored: StoredCalibration {
                schema_version: 1,
                config: CalibrationConfig::default(),
                results: vec![],
                publication: None,
            },
        }
    }

    #[test]
    fn raster_preview_is_exactly_the_shared_image_pipeline_result() {
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 128];
        let artwork = CalibrationArtwork::Raster {
            width: 2,
            height: 1,
            rgba: rgba.clone(),
        };
        let recipe = Recipe {
            mode: ProcessMode::Image,
            ..Recipe::default()
        };
        let source = ImageSource::new(2, 1, Arc::new(rgba), [12.0, 12.0]).unwrap();
        let expected = image_tools::process(
            &source,
            &recipe.image_tone().unwrap(),
            &CancellationToken::default(),
        )
        .unwrap();

        let result = build(&generated(artwork, recipe), &CancellationToken::default()).unwrap();
        assert_eq!(result.len(), 1);
        let actual = result.for_page(0).next().unwrap();
        assert_eq!(actual.rgba, expected.rgba);
        assert_eq!((actual.width, actual.height), (2, 1));
        assert_eq!(actual.origin_mm, [4.0, 5.0]);
    }

    #[test]
    fn vector_cells_need_no_raster_payload_and_cancel_is_explicit() {
        let recipe = Recipe {
            mode: ProcessMode::Image,
            ..Recipe::default()
        };
        let vectors = generated(CalibrationArtwork::Vector(vec![]), recipe.clone());
        assert!(build(&vectors, &CancellationToken::default())
            .unwrap()
            .rasters
            .is_empty());

        let raster = generated(
            CalibrationArtwork::Raster {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            },
            recipe,
        );
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(build(&raster, &cancel), Err(CalibrationError::Cancelled));
    }

    #[test]
    fn non_image_raster_and_processing_budget_fail_without_placeholder_pixels() {
        let invalid = generated(
            CalibrationArtwork::Raster {
                width: 1,
                height: 1,
                rgba: vec![0, 0, 0, 255],
            },
            Recipe::default(),
        );
        assert!(matches!(
            build(&invalid, &CancellationToken::default()),
            Err(CalibrationError::Invalid(_))
        ));

        let too_large = generated(
            CalibrationArtwork::Raster {
                width: 4_000_001,
                height: 1,
                rgba: vec![],
            },
            Recipe {
                mode: ProcessMode::Image,
                ..Recipe::default()
            },
        );
        assert!(build(&too_large, &CancellationToken::default()).is_err());
    }
    #[test]
    fn textures_are_reused_within_generation_and_released_on_invalidation() {
        let config = crate::calibration::CalibrationConfig::default();
        let mut config = config;
        config.select_kind(crate::calibration::CalibrationKind::Dither);
        let proposal = crate::calibration::generate(
            &config,
            [400., 400.],
            8.,
            &std::sync::atomic::AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let rasters = build(&proposal, &CancellationToken::default()).unwrap();
        let distinct: std::collections::HashSet<_> =
            rasters.for_page(0).map(|r| r.rgba.as_slice()).collect();
        assert_eq!(
            distinct.len(),
            6,
            "each algorithm must show its actual raster"
        );
        let ctx = egui::Context::default();
        let mut cache = RasterTextureCache::default();
        let raster = rasters.for_page(0).next().unwrap();
        let first = cache.texture(&ctx, 7, raster).id();
        assert_eq!(cache.texture(&ctx, 7, raster).id(), first);
        assert_eq!(cache.textures.len(), 1);
        assert_ne!(cache.texture(&ctx, 8, raster).id(), first);
        assert_eq!(cache.textures.len(), 1);
        cache.clear();
        assert!(cache.textures.is_empty());
    }
}
