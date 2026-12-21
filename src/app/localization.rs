//! Embedded, auditable UI localization shared by every application surface.
//!
//! English is the source catalog. Italian uses the exact same semantic keys.
//! Protocol tokens, user data and machine identifiers never pass through this
//! module. Missing translations are visible in development instead of quietly
//! presenting a mixed-language interface.

use eframe::egui;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ops::Range,
    sync::{Mutex, OnceLock},
};

pub(crate) const LOCALE_ID: &str = "sparkline-ui-locale";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum UiLocale {
    English,
    Italian,
}

pub(crate) fn locale(ctx: &egui::Context) -> UiLocale {
    ctx.data_mut(|data| data.get_temp(egui::Id::new(LOCALE_ID)))
        .unwrap_or(UiLocale::English)
}

pub(crate) fn set_locale(ctx: &egui::Context, locale: UiLocale) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(LOCALE_ID), locale));
}

/// Resolve the first supported operating-system language once when applying
/// Preferences. Callers store the result in the egui context; this function is
/// not intended for per-frame polling.
pub(crate) fn system_locale() -> UiLocale {
    negotiate_locales(sys_locale::get_locales())
}

pub(crate) fn locale_for_preference(
    preference: crate::preferences::LanguagePreference,
) -> UiLocale {
    match preference {
        crate::preferences::LanguagePreference::English => UiLocale::English,
        crate::preferences::LanguagePreference::Italian => UiLocale::Italian,
        crate::preferences::LanguagePreference::System => system_locale(),
    }
}

fn negotiate_locales(locales: impl IntoIterator<Item = String>) -> UiLocale {
    for locale in locales {
        let language = locale
            .trim()
            .split(['.', '@'])
            .next()
            .unwrap_or_default()
            .replace('_', "-")
            .split('-')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match language.as_str() {
            "it" => return UiLocale::Italian,
            "en" => return UiLocale::English,
            _ => {}
        }
    }
    UiLocale::English
}

pub(crate) fn text(ctx: &egui::Context, key: &str) -> String {
    text_for(locale(ctx), key)
}

pub(crate) fn text_for(active: UiLocale, key: &str) -> String {
    if let Some(value) = catalog(active).get(key) {
        return value.clone();
    }
    report_missing(active, key);
    if active != UiLocale::English {
        if let Some(value) = catalog(UiLocale::English).get(key) {
            return value.clone();
        }
    }
    format!("[missing:{key}]")
}

/// English and Italian use the singular only for an integer count of one.
pub(super) fn counted(ctx: &egui::Context, key: &str, count: usize) -> String {
    counted_for(locale(ctx), key, count)
}

pub(super) fn counted_for(active: UiLocale, key: &str, count: usize) -> String {
    let form = if count == 1 { "one" } else { "many" };
    text_with_for(
        active,
        &format!("{key}.{form}"),
        &[("count", count.to_string())],
    )
}

/// Resolve a catalog template using explicit named values.
///
/// This intentionally supports only bounded substitution, not implicit plural
/// grammar. Each locale writes its complete phrase around stable placeholders
/// such as `{count}` or `{name}`.
pub(crate) fn text_with(ctx: &egui::Context, key: &str, values: &[(&str, String)]) -> String {
    text_with_for(locale(ctx), key, values)
}

/// Named substitution for model-owned UI notices without a borrowed GUI context.
pub(crate) fn text_with_for(active: UiLocale, key: &str, values: &[(&str, String)]) -> String {
    let template = text_for(active, key);
    let (resolved, unresolved) = fill_template(&template, values);
    if !unresolved.is_empty() {
        report_template_error(key, &format!("unresolved placeholders: {unresolved:?}"));
    }
    resolved
}

fn fill_template<'a>(template: &'a str, values: &[(&str, String)]) -> (String, BTreeSet<&'a str>) {
    let mut resolved = String::with_capacity(template.len());
    let mut written = 0;
    let mut unresolved = BTreeSet::new();
    for (span, name) in template_placeholders(template) {
        resolved.push_str(&template[written..span.start]);
        if let Some((_, value)) = values.iter().find(|(candidate, _)| *candidate == name) {
            resolved.push_str(value);
        } else {
            unresolved.insert(name);
            resolved.push_str(&template[span.start..span.end]);
        }
        written = span.end;
    }
    resolved.push_str(&template[written..]);
    (resolved, unresolved)
}

/// A stable domain boundary identifies saved-coupon admission failures. Technical
/// diagnostics remain available separately; ordinary processing errors are unchanged.
pub(crate) fn preparation_resource_key(detail: &str) -> Option<&'static str> {
    if detail.ends_with(crate::processing::resources::EXCEEDED) {
        Some("preview_ui.resource_limit")
    } else if matches!(
        detail,
        "Path optimization comparison limit exceeded"
            | "Path optimization exceeds the configured work limits"
            | "Path optimization has too many finalized vertices"
    ) {
        Some("preview_ui.optimization_limit")
    } else if detail == "Path optimization scratch exceeds its memory work limit" {
        Some("preview_ui.optimization_memory_limit")
    } else if detail.starts_with("Not enough memory for shared-cut")
        || detail.ends_with("Not enough memory for preparation materialization")
        || detail == "Not enough memory for path optimization"
    {
        Some("preview_ui.memory_unavailable")
    } else {
        None
    }
}

pub(crate) fn preparation_resource_summary(ctx: &egui::Context, detail: &str) -> Option<String> {
    preparation_resource_key(detail).map(|key| text(ctx, key))
}

pub(super) const RASTER_WORKSPACE_ERROR: &str = "Raster exceeds the available workspace";

pub(super) fn page_boundary_error(detail: &str) -> bool {
    matches!(
        detail,
        RASTER_WORKSPACE_ERROR | crate::processing::PAGE_MOTION_ERROR
    ) || detail.ends_with(crate::processing::OUTSIDE_PAGE_SUFFIX)
}

pub(crate) fn preparation_boundary_feedback(
    ctx: &egui::Context,
    detail: &str,
) -> Option<(String, String)> {
    if let Some(name) = detail.strip_suffix(crate::processing::OUTSIDE_PAGE_SUFFIX) {
        return Some((
            text_with(
                ctx,
                "preview_ui.outside_page",
                &[("object", name.to_owned())],
            ),
            text(ctx, "preview_ui.outside_page_help"),
        ));
    }
    let (summary, guidance) = match detail {
        crate::processing::PAGE_MOTION_ERROR => {
            ("preview_ui.page_motion", "preview_ui.page_motion_help")
        }
        RASTER_WORKSPACE_ERROR => (
            "preview_ui.raster_workspace",
            "preview_ui.raster_workspace_guidance",
        ),
        crate::path_optimization::CUTOUT_CONTOUR_CONTACT => (
            "preview_ui.cutout_contact",
            "preview_ui.cutout_contact_guidance",
        ),
        crate::path_optimization::CUTOUT_RELEASE_ORDER => (
            "preview_ui.cutout_order",
            "preview_ui.cutout_order_guidance",
        ),
        _ => return None,
    };
    Some((text(ctx, summary), text(ctx, guidance)))
}

/// Localized summary and optional guidance for a preview preparation failure.
///
/// A failure without a dedicated message still names the layer and stage, or
/// the object, that its technical detail starts with. `document` supplies the
/// names that really exist; the detail itself stays available beside the summary.
pub(crate) fn preparation_failure_feedback(
    ctx: &egui::Context,
    document: &crate::document::Document,
    detail: &str,
) -> (String, Option<String>) {
    use crate::processing::{FailureScope, FillContact};
    if let Some((summary, guidance)) = preparation_boundary_feedback(ctx, detail) {
        return (summary, Some(guidance));
    }
    for (prefix, key) in [
        (
            crate::processing::IMAGE_STAGE_REQUIRED,
            "preview_ui.image_stage_required",
        ),
        (
            crate::processing::VECTOR_STAGE_REQUIRED,
            "preview_ui.vector_stage_required",
        ),
    ] {
        if let Some((layer, object)) = detail.strip_prefix(prefix).and_then(|s| s.split_once(": "))
        {
            return (
                text_with(
                    ctx,
                    key,
                    &[("object", object.to_owned()), ("layer", layer.to_owned())],
                ),
                None,
            );
        }
    }
    match crate::processing::fill_contact(detail) {
        Some(FillContact::Between(first, second)) => {
            return (
                text_with(
                    ctx,
                    "preview_ui.fill_contact",
                    &[("first", first), ("second", second)],
                ),
                Some(text(ctx, "preview_ui.fill_contact_guidance")),
            );
        }
        Some(FillContact::Within(object)) => {
            return (
                text_with(
                    ctx,
                    "preview_ui.contour_fill_contact",
                    &[("object", object)],
                ),
                Some(text(ctx, "preview_ui.contour_fill_contact_guidance")),
            );
        }
        None => {}
    }
    if let Some(summary) = preparation_resource_summary(ctx, detail)
        .or_else(|| calibration_integrity_summary(ctx, detail))
    {
        return (summary, None);
    }
    let summary = match crate::processing::failure_scope(document, detail) {
        Some(FailureScope::Stage { layer, stage }) => text_with(
            ctx,
            "preview_ui.preparation_failed_stage",
            &[("layer", layer), ("stage", stage)],
        ),
        Some(FailureScope::Object(object)) => text_with(
            ctx,
            "preview_ui.preparation_failed_object",
            &[("object", object)],
        ),
        None => text(ctx, "preview_ui.preparation_failed"),
    };
    (summary, None)
}

pub(crate) fn calibration_integrity_summary(ctx: &egui::Context, detail: &str) -> Option<String> {
    detail
        .starts_with("Calibration integrity: ")
        .then(|| text(ctx, "lab.integrity.changed"))
}

fn catalog(locale: UiLocale) -> &'static HashMap<String, String> {
    static ENGLISH: OnceLock<HashMap<String, String>> = OnceLock::new();
    static ITALIAN: OnceLock<HashMap<String, String>> = OnceLock::new();
    let (cell, source) = match locale {
        UiLocale::English => (&ENGLISH, include_str!("../../assets/i18n/en.json")),
        UiLocale::Italian => (&ITALIAN, include_str!("../../assets/i18n/it.json")),
    };
    cell.get_or_init(|| serde_json::from_str(source).expect("valid embedded UI catalog"))
}

fn template_placeholders(template: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    let mut cursor = 0;
    std::iter::from_fn(move || loop {
        let start = cursor + template[cursor..].find('{')?;
        let end = start + 1 + template[start + 1..].find(['{', '}'])?;
        if template.as_bytes()[end] == b'{' {
            cursor = end;
            continue;
        }
        let name = &template[start + 1..end];
        cursor = end + 1;
        if !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte == b'_' || byte.is_ascii_alphanumeric())
        {
            return Some((start..cursor, name));
        }
    })
}

fn report_missing(locale: UiLocale, key: &str) {
    static REPORTED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let identity = format!("{locale:?}:{key}");
    let first = REPORTED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .is_ok_and(|mut reported| reported.insert(identity));
    if first && cfg!(debug_assertions) {
        eprintln!("SparkLine localization: missing {locale:?} key '{key}'");
    }
}

fn report_template_error(key: &str, detail: &str) {
    if cfg!(debug_assertions) {
        eprintln!("SparkLine localization: invalid template '{key}': {detail}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_counts_use_singular_only_for_one_in_both_catalogs() {
        let ctx = egui::Context::default();
        for (locale, saved, objects) in [
            (
                UiLocale::English,
                [
                    "Project saved · 0 embedded assets",
                    "Project saved · 1 embedded asset",
                    "Project saved · 2 embedded assets",
                ],
                ["0 objects", "1 object", "2 objects"],
            ),
            (
                UiLocale::Italian,
                [
                    "Progetto salvato · 0 risorse incorporate",
                    "Progetto salvato · 1 risorsa incorporata",
                    "Progetto salvato · 2 risorse incorporate",
                ],
                ["0 oggetti", "1 oggetto", "2 oggetti"],
            ),
        ] {
            set_locale(&ctx, locale);
            for n in 0..=2 {
                assert_eq!(counted(&ctx, "project.saved", n), saved[n]);
                assert_eq!(counted(&ctx, "status.objects", n), objects[n]);
            }
            for key in [
                "unplaced.detach_review",
                "workspace.move_review",
                "variable.flow.selection",
                "variable.static_artwork",
                "variable.ready",
                "variable.flow.create",
                "variable.update.done",
                "path.anchor_count",
                "box.notice.references_relocated",
                "chat.removed_items",
                "pdf_import.svg_omissions",
            ] {
                let one = &catalog(locale)[&format!("{key}.one")];
                let many = &catalog(locale)[&format!("{key}.many")];
                assert_ne!(one, many, "{key}");
                for (n, template) in [(0, many), (1, one), (2, many)] {
                    assert!(template.contains("{count}"), "{key}");
                    assert_eq!(
                        counted(&ctx, key, n),
                        template.replace("{count}", &n.to_string())
                    );
                }
            }
        }
    }

    #[test]
    fn resource_failure_summary_is_localized_and_does_not_hide_other_failures_247() {
        let ctx = egui::Context::default();
        for lang in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, lang);
            assert_eq!(
                preparation_resource_summary(&ctx, crate::processing::resources::EXCEEDED),
                Some(text(&ctx, "preview_ui.resource_limit"))
            );
            assert!(preparation_resource_summary(&ctx, "Invalid prepared motion").is_none());
        }
    }

    #[test]
    fn optimizer_work_limit_has_specific_localized_recovery_284() {
        let ctx = egui::Context::default();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            for error in [
                "Path optimization comparison limit exceeded",
                "Path optimization exceeds the configured work limits",
                "Path optimization has too many finalized vertices",
            ] {
                assert_eq!(
                    preparation_resource_summary(&ctx, error),
                    Some(text(&ctx, "preview_ui.optimization_limit"))
                );
            }
            assert_eq!(
                preparation_resource_summary(&ctx, "Not enough memory for path optimization"),
                Some(text(&ctx, "preview_ui.memory_unavailable"))
            );
            assert!(preparation_resource_summary(
                &ctx,
                "Path optimization coordinate is out of range"
            )
            .is_none());
            assert!(preparation_resource_summary(&ctx, "Path optimization cancelled").is_none());
        }
    }

    #[test]
    fn stage_scoped_contour_memory_refusal_keeps_localized_recovery_292() {
        let ctx = egui::Context::default();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            assert_eq!(
                preparation_resource_summary(
                    &ctx,
                    "Layer / Stage: Not enough memory for preparation materialization"
                ),
                Some(text(&ctx, "preview_ui.memory_unavailable"))
            );
            assert!(preparation_resource_summary(&ctx, "Layer / Stage: Invalid contour").is_none());
        }
    }

    #[test]
    fn preparation_failure_names_the_objects_or_the_layer_749() {
        use crate::processing::{CONTOUR_FILL_OBJECT_IN_CONTACT, FILL_OBJECTS_IN_CONTACT};
        let ctx = egui::Context::default();
        let mut document = crate::document::Document::default();
        let layer = document.layers[0].name.clone();
        let stage = document.layers[0].program.stages()[0].name.clone();
        document.add(
            "Fiore",
            crate::geometry::Geometry::Rectangle,
            [10.0, 10.0],
            [5.0, 5.0],
        );
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            let generic = text(&ctx, "preview_ui.preparation_failed");

            let (summary, guidance) = preparation_failure_feedback(
                &ctx,
                &document,
                &format!("{layer} / {stage}: {FILL_OBJECTS_IN_CONTACT}\"Fiore\" and \"Rosa {{dei}} venti\""),
            );
            assert!(summary.contains("Fiore") && summary.contains("Rosa {dei} venti"));
            assert_eq!(
                guidance,
                Some(text(&ctx, "preview_ui.fill_contact_guidance"))
            );

            let (summary, guidance) = preparation_failure_feedback(
                &ctx,
                &document,
                &format!("{layer} / {stage}: {CONTOUR_FILL_OBJECT_IN_CONTACT}\"Fiore\""),
            );
            assert!(summary.contains("Fiore") && summary != generic);
            assert_eq!(
                guidance,
                Some(text(&ctx, "preview_ui.contour_fill_contact_guidance"))
            );

            let (summary, guidance) = preparation_failure_feedback(
                &ctx,
                &document,
                &format!("{layer} / {stage}: Invalid contour"),
            );
            assert!(summary.contains(&layer) && summary.contains(&stage));
            assert!(summary != generic && guidance.is_none());

            let (summary, _) = preparation_failure_feedback(
                &ctx,
                &document,
                "Fiore: Fill requires closed vector artwork",
            );
            assert!(summary.contains("Fiore") && summary != generic);

            // Dedicated messages keep precedence over the named fallback.
            assert_eq!(
                preparation_failure_feedback(
                    &ctx,
                    &document,
                    &format!(
                        "{layer} / {stage}: Not enough memory for preparation materialization"
                    ),
                ),
                (text(&ctx, "preview_ui.memory_unavailable"), None)
            );
            assert_eq!(
                preparation_failure_feedback(&ctx, &document, RASTER_WORKSPACE_ERROR),
                (
                    text(&ctx, "preview_ui.raster_workspace"),
                    Some(text(&ctx, "preview_ui.raster_workspace_guidance"))
                )
            );
            assert_eq!(
                preparation_failure_feedback(&ctx, &document, "Invalid prepared motion"),
                (generic, None)
            );
        }
    }

    #[test]
    fn calibration_admission_summary_is_localized_without_hiding_other_errors() {
        let ctx = egui::Context::default();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            let summary =
                calibration_integrity_summary(&ctx, "Calibration integrity: sample changed")
                    .unwrap();
            assert_eq!(summary, text(&ctx, "lab.integrity.changed"));
            assert!(!summary.contains("sample changed"));
            assert!(calibration_integrity_summary(&ctx, "Ordinary geometry error").is_none());
        }
    }

    #[test]
    fn catalogs_have_identical_keys_and_placeholders() {
        let english = catalog(UiLocale::English);
        let italian = catalog(UiLocale::Italian);
        assert_eq!(
            english.keys().collect::<BTreeSet<_>>(),
            italian.keys().collect::<BTreeSet<_>>()
        );
        for (key, source) in english {
            let mut source_names: Vec<_> = template_placeholders(source)
                .map(|(_, name)| name)
                .collect();
            let mut target_names: Vec<_> = template_placeholders(&italian[key])
                .map(|(_, name)| name)
                .collect();
            source_names.sort_unstable();
            target_names.sort_unstable();
            assert_eq!(source_names, target_names, "placeholder mismatch for {key}");
        }
    }

    #[test]
    fn locale_uses_existing_context_identity() {
        let context = egui::Context::default();
        assert_eq!(locale(&context), UiLocale::English);
        set_locale(&context, UiLocale::Italian);
        assert_eq!(locale(&context), UiLocale::Italian);
    }

    #[test]
    fn named_values_render_in_both_locales() {
        let context = egui::Context::default();
        set_locale(&context, UiLocale::English);
        assert_eq!(
            text_with(&context, "materials_recipe_count", &[("count", "3".into())]),
            "3 recipes"
        );
        set_locale(&context, UiLocale::Italian);
        assert_eq!(
            text_with(&context, "materials_recipe_count", &[("count", "3".into())]),
            "3 ricette"
        );
    }

    #[test]
    fn phase_names_with_braces_are_preserved_in_both_locales() {
        for (locale, expected) in [
            (UiLocale::English, "Stage 1 · {count} · 11 total"),
            (UiLocale::Italian, "Fase 1 · {count} · 11 totali"),
        ] {
            let mut values = [("name", "{count}".into()), ("count", "11".into())];
            assert_eq!(
                text_with_for(locale, "layer_stage_summary", &values),
                expected
            );
            values.reverse();
            assert_eq!(
                text_with_for(locale, "layer_stage_summary", &values),
                expected
            );
        }
    }

    #[test]
    fn only_tokens_in_the_template_are_substituted_or_reported() {
        let (resolved, missing) = fill_template(
            "«{name}» · {name} · {missing} · {unfinished",
            &[("name", "è {data}".into())],
        );
        assert_eq!(resolved, "«è {data}» · è {data} · {missing} · {unfinished");
        assert_eq!(missing, BTreeSet::from(["missing"]));
    }

    #[test]
    fn literal_braces_do_not_hide_neighboring_tokens() {
        let (resolved, missing) = fill_template(
            "{count} · {{count}} · {a {count} · {} · { name } · {é} · {name}",
            &[("name", "{name}".into()), ("count", "2".into())],
        );
        assert_eq!(resolved, "2 · {2} · {a 2 · {} · { name } · {é} · {name}");
        assert!(missing.is_empty());
    }

    #[test]
    fn native_locale_negotiation_uses_first_supported_language() {
        assert_eq!(
            negotiate_locales(["de-DE".into(), "it-IT".into(), "en-US".into()]),
            UiLocale::Italian
        );
        assert_eq!(
            negotiate_locales(["en_GB.UTF-8".into(), "it_IT".into()]),
            UiLocale::English
        );
        assert_eq!(
            negotiate_locales(["C".into(), "fr-FR".into()]),
            UiLocale::English
        );
    }
}
