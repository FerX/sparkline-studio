//! Map source identities separately from validated processing settings.
use super::{LayerKind, SourceLayer};
use crate::{
    document::{Layer, LayerMode},
    palette::PaletteKey,
};

pub(super) fn key(index: u32) -> Option<PaletteKey> {
    PaletteKey::ALL.get(index as usize).copied()
}

pub(super) fn color(index: u32) -> [u8; 3] {
    key(index).map_or([255, 138, 0], PaletteKey::display_rgb)
}

pub(super) fn priority(layer: &SourceLayer) -> Option<u32> {
    layer.settings.get("priority")?.parse().ok()
}

// Update the complete validated stage or leave the native default untouched.
pub(super) fn import_recipe(layer: &SourceLayer, native: &mut Layer) -> Option<()> {
    native.enabled = false;
    let s = &layer.settings;
    if layer.tool || s.contains_key("subLayers") || s.contains_key("SubLayers") {
        return None;
    }
    let mode = match (layer.kind, s.get("@type")?.as_str()) {
        (LayerKind::Vector, "Cut") => LayerMode::Line,
        (LayerKind::Vector, "Scan") => LayerMode::Fill,
        (LayerKind::Image, "Image") => LayerMode::Image,
        _ => return None,
    };
    let speed = s.get("speed")?.parse::<f64>().ok()? * 60.;
    let power = s.get("maxPower")?.parse::<f64>().ok()?;
    let passes = s
        .get("numPasses")
        .map_or(Some(1), |v| v.parse::<u32>().ok())?;
    let mut stage = native.program.stages()[0].clone();
    let recipe = &mut stage.recipe;
    recipe.set_mode(mode).ok()?;
    recipe.speed_mm_min = speed;
    recipe.power_percent = power;
    recipe.passes = passes;
    if let Some(value) = s.get("interval") {
        match mode {
            LayerMode::Fill => recipe.fill.spacing_mm = value.parse().ok()?,
            LayerMode::Image => recipe.sample_interval_mm = value.parse().ok()?,
            _ => {}
        }
    }
    native.replace_stage(stage).ok()?;
    native.enabled = layer.output_enabled;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lbrn_import::{proposal, read, Limits};
    use std::sync::{atomic::AtomicBool, Arc};

    fn load(settings: &str) -> crate::document::Document {
        let xml=format!("<LightBurnProject FormatVersion='1'>{settings}<Shape Type='Rect' CutIndex='2' W='8' H='4'/></LightBurnProject>");
        let cancel = AtomicBool::new(false);
        let source = read(Arc::new(xml.into_bytes()), &Limits::default(), &cancel).unwrap();
        proposal::from_project(source, "example.lbrn2", &cancel)
            .unwrap()
            .document
    }

    #[test]
    fn layer_priority_palette_and_active_line_recipe_survive_conversion() {
        let d=load("<CutSetting type='Cut'><index Value='0'/><name Value='C00'/><priority Value='1'/></CutSetting>
        <CutSetting type='Cut'><index Value='2'/><priority Value='0'/><speed Value='3.33333'/><maxPower Value='90'/><numPasses Value='2'/></CutSetting>
        <CutSetting type='Tool'><index Value='31'/><priority Value='2'/></CutSetting>");
        let l = &d.layers[0];
        assert_eq!(l.palette_key, Some(PaletteKey::Red));
        assert_eq!(l.id, d.active_layer_id());
        assert_eq!(d.objects[0].color, PaletteKey::Red.display_rgb());
        assert_eq!(d.objects[0].layer_id, l.id);
        assert!(d.objects[0].processing_assigned);
        assert!((l.speed_mm_min - 199.9998).abs() < 1e-8);
        assert_eq!((l.power_percent, l.passes), (90., 2));
        assert_eq!(d.layers[1].color, [0, 0, 0]);
        assert_eq!(d.layers[2].palette_key, Some(PaletteKey::Tool2));
        assert!(l.is_processing_output());
        assert!(!d.layers[2].is_processing_output());
    }

    #[test]
    fn invalid_or_incomplete_recipe_never_partially_updates_defaults() {
        for extra in [
            "",
            "<maxPower Value='NaN'/>",
            "<maxPower Value='101'/>",
            "<maxPower Value='30'/><numPasses Value='0'/>",
            "<maxPower Value='30'/><subLayers/>",
        ] {
            let d = load(&format!(
                "<CutSetting type='Cut'><index Value='2'/><speed Value='5'/>{extra}</CutSetting>"
            ));
            let l = &d.layers[0];
            assert!(!l.enabled && !d.objects[0].processing_assigned);
            assert_eq!((l.speed_mm_min, l.power_percent, l.passes), (1000., 20., 1));
        }
    }

    #[test]
    fn scan_and_image_keep_separate_recipes_for_one_color() {
        let d=load("<CutSetting_Img type='Image'><index Value='2'/><speed Value='20'/><maxPower Value='11'/><interval Value='0.2'/></CutSetting_Img>
        <CutSetting type='Scan'><index Value='2'/><speed Value='10'/><maxPower Value='13'/><interval Value='0.3'/><doOutput Value='0'/></CutSetting>");
        let (image, fill) = (&d.layers[0], &d.layers[1]);
        assert_eq!(image.palette_key, None);
        assert_eq!(fill.palette_key, Some(PaletteKey::Red));
        assert_eq!(image.color, fill.color);
        assert_eq!(
            (image.mode, image.sample_interval_mm),
            (LayerMode::Image, 0.2)
        );
        assert_eq!((fill.mode, fill.fill.spacing_mm), (LayerMode::Fill, 0.3));
        assert!(!fill.enabled && image.enabled);
        assert!(d.objects[0].processing_assigned);
        assert_eq!(d.objects[0].layer_id, fill.id);
    }

    #[test]
    fn output_and_visibility_are_independent_and_cut_order_is_not_a_guide() {
        for (hide, output) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            let d=load(&format!("<CutSetting type='Cut'><index Value='2'/><speed Value='10'/><maxPower Value='40'/><hide Value='{hide}'/><doOutput Value='{output}'/></CutSetting><Shape Type='Group' CutOrder='14'><Children><Shape Type='Path' CutOrder='1' CutIndex='2'><VertList>V0 0V8 7V2 1</VertList><PrimList>LineClosed</PrimList></Shape></Children></Shape>"));
            assert_eq!(d.layers[0].enabled, output == 1);
            assert_eq!(d.layers[0].view_enabled, hide == 0);
            assert_eq!(d.objects.len(), 2);
            assert!(d
                .objects
                .iter()
                .all(|o| o.processing_assigned && o.visible == (hide == 0)));
        }
    }

    #[test]
    fn only_a_matching_outline_order_keeps_the_text_assignment() {
        for (order, expected) in [("14", true), ("13", false), ("unknown", false)] {
            let d=load(&format!("<CutSetting type='Cut'><index Value='2'/><speed Value='10'/><maxPower Value='40'/></CutSetting><Shape Type='Text' CutIndex='2' CutOrder='14' Bend='1' Italic='1' Str='A'><BackupPath Type='Path' CutIndex='2' CutOrder='{order}'><VertList>V0 0V8 7V2 1</VertList><PrimList>LineClosed</PrimList></BackupPath></Shape>"));
            assert_eq!(d.objects[0].processing_assigned, expected);
        }
    }
}
