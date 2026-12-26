//! Navigation only. Search never reads user-supplied preference values.
use super::{tr, LanguagePreference, SettingsTab};
use eframe::egui::{self, Align, Key, Modifiers, Ui};

#[derive(Default)]
pub(super) struct Search {
    pub query: String,
    selected: usize,
    enter: bool,
    moved: bool,
    pub target: Option<&'static str>,
}

#[derive(Clone, Copy)]
pub(super) struct Hit {
    pub tab: SettingsTab,
    section: &'static str,
    caption: &'static str,
    anchor: &'static str,
}

fn normalize(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'à' => 'a',
            'è' | 'é' => 'e',
            'ì' => 'i',
            'ò' => 'o',
            'ù' => 'u',
            _ => c,
        })
        .collect()
}

fn catalog() -> &'static [(Hit, String, String)] {
    use SettingsTab::*;
    static CATALOG: std::sync::OnceLock<Vec<(Hit, String, String)>> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut entries = Vec::new();
        let mut group = |tab: SettingsTab, anchor: &'static str, keys: &'static [&'static str]| {
            let section = tab.title();
            let both = |k| {
                normalize(&format!(
                    "{} {}",
                    tr(LanguagePreference::English, k),
                    tr(LanguagePreference::Italian, k)
                ))
            };
            for &caption in keys {
                let info = match caption {
                    "settings_lbrn_page" => "lbrn lbrn2",
                    "settings_major_grid" => "griglia grid",
                    "settings.background" => "graphite grafite sfondo piano",
                    "prefs.theme" => "theme tema dark light scuro chiaro",
                    "settings_navigation" => "scroll pan trackpad mouse",
                    "duplicate.settings" => "duplica duplicate offset",
                    "chat.connections" => {
                        "provider chat ollama lm studio openai codex claude api cli"
                    }
                    "ui_review.new_layers" => "layer defaults predefiniti livelli",
                    "prefs.rotation_step" => "5 10 15 30",
                    "settings_lbrn_size" => "lbrn lbrn2 custom personalizzata",
                    "settings_creation_defaults" | "settings_new_job_page" => "job lavoro",
                    "speed" | "power" | "passes" | "sample_interval" | "defaults_global_passes" => {
                        "line fill image linea riempimento immagine"
                    }
                    "chat.endpoint" => "endpoint url api",
                    "chat.api_key" => "chiave api",
                    "move.delta" => "duplica duplicate offset",
                    "settings_interface_zoom" => "visualizzazione display",
                    "focus.free" => "pagina pagine pages",
                    "focus.single" => "pagina pagine pages",
                    _ => "",
                };
                entries.push((
                    Hit {
                        tab,
                        section,
                        caption,
                        anchor,
                    },
                    both(caption),
                    format!("{} {}", both(section), info),
                ));
            }
        };

        group(General, "top", &["settings_language"]);
        group(
            General,
            "settings_creation_defaults",
            &[
                "settings_creation_defaults",
                "settings_new_project_page",
                "settings_new_job_page",
            ],
        );
        group(
            General,
            "settings_lbrn_page",
            &["settings_lbrn_page", "settings_lbrn_size"],
        );
        group(
            General,
            "duplicate.settings",
            &["duplicate.settings", "duplicate.in_place", "move.delta"],
        );
        group(
            General,
            "feedback.debug",
            &["feedback.debug", "usage.title"],
        );
        group(
            Display,
            "top",
            &[
                "prefs.theme",
                "settings.high_contrast",
                "settings_interface_zoom",
                "settings_display_reset",
            ],
        );
        group(
            Display,
            "settings_panels",
            &[
                "settings_toolbar_icon_size",
                "settings_operation_width",
                "settings_operation_side",
            ],
        );
        group(Display, "ui_review.numbers", &["settings_decimals"]);
        group(
            Drawing,
            "top",
            &["settings.background", "settings_white_page"],
        );
        group(
            Drawing,
            "prefs.grid",
            &[
                "settings_show_rulers",
                "settings_show_grid",
                "settings_grid_contrast",
                "settings_major_grid",
            ],
        );
        group(
            Drawing,
            "prefs.objects",
            &[
                "settings_image_colors",
                "settings_file_fills",
                "engraving_areas",
                "settings_minimum_path_stroke",
            ],
        );
        group(
            Navigation,
            "top",
            &[
                "focus.free",
                "focus.single",
                "focus.position",
                "focus.top",
                "focus.bottom",
            ],
        );
        group(
            Navigation,
            "settings_navigation",
            &["settings_navigation", "prefs.scroll"],
        );
        group(Navigation, "focus.save", &["focus.save", "focus.compat"]);
        group(Snap, "top", &["settings_enable_snapping"]);
        group(
            Snap,
            "snap.geometry",
            &[
                "settings_endpoints",
                "settings_midpoints",
                "settings_centers",
                "settings_intersections",
                "settings_perpendicular",
                "settings_tangent",
                "settings_nearest",
            ],
        );
        group(
            Snap,
            "snap.bounds",
            &[
                "snap.bbox_corners",
                "snap.bbox_edges",
                "snap.bbox_midpoints",
                "snap.bbox_center",
            ],
        );
        group(
            Snap,
            "snap.references",
            &[
                "settings_grid",
                "settings_grid_base_step",
                "snap.page_edges",
                "snap.page_center",
            ],
        );
        group(
            Snap,
            "snap.moving",
            &["snap.alignment", "snap.equal_spacing"],
        );
        group(
            Snap,
            "snap.rotation",
            &[
                "snap.rotation_angles",
                "prefs.rotation_step",
                "snap.rotation_alignment",
            ],
        );
        group(
            LayerDefaults,
            "top",
            &[
                "ui_review.new_layers",
                "defaults_new_color_mode",
                "mode_line",
                "mode_fill",
                "mode_image",
            ],
        );
        group(
            LayerDefaults,
            "prefs.parameters",
            &[
                "defaults_global_passes",
                "speed",
                "power",
                "passes",
                "sample_interval",
            ],
        );
        group(
            LayerDefaults,
            "defaults_color_overrides",
            &["defaults_color_overrides", "defaults_reset_all"],
        );
        group(
            LayerDefaults,
            "ui_review.manual_motion",
            &["settings_default_jog_feed"],
        );
        group(
            Ai,
            "top",
            &[
                "chat.connections",
                "chat.add_connection",
                "chat.api_key",
                "chat.model_short",
                "chat.connection_name",
                "chat.default_connection",
            ],
        );
        group(
            Ai,
            "chat.advanced",
            &[
                "chat.advanced",
                "chat.reasoning_effort",
                "chat.executable",
                "chat.arguments",
                "chat.endpoint",
                "chat.remove_key",
            ],
        );
        group(
            Ai,
            "chat.history_privacy_title",
            &[
                "chat.history_privacy_title",
                "chat.persist_history",
                "chat.recovery.enable",
            ],
        );
        group(
            Backup,
            "top",
            &[
                "backup.title",
                "profile.automatic",
                "profile.history",
                "profile.restore",
                "profile.macros",
                "profile.positions",
                "profile.symbols",
                "profile.fonts",
                "profile.materials",
                "backup.settings",
                "backup.devices",
                "backup.presets",
                "backup.export",
                "backup.import",
                "backup.undo",
            ],
        );
        entries
    })
}

pub(super) fn find(query: &str) -> Vec<Hit> {
    let query = normalize(query);
    let words: Vec<_> = query.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut ranked = Vec::new();
    for (hit, name, tags) in catalog() {
        if words.iter().all(|w| name.contains(w) || tags.contains(w)) {
            // Exact words outrank partial names such as Endpoint vs Endpoints.
            let outside_caption = words.iter().filter(|w| !name.contains(**w)).count();
            let partial = words
                .iter()
                .filter(|w| !name.split_whitespace().any(|token| token == **w))
                .count();
            ranked.push(((outside_caption, partial), *hit));
        }
    }
    ranked.sort_by_key(|r| r.0);
    ranked.into_iter().map(|r| r.1).collect()
}

impl Search {
    pub fn active(&self) -> bool {
        !self.query.trim().is_empty()
    }
    pub fn field(&mut self, ui: &mut Ui, lang: LanguagePreference) {
        let id = ui.make_persistent_id("settings-search");
        let consume = |mods, key| ui.input_mut(|i| i.consume_key(mods, key));
        let focus = ui.is_enabled() && consume(Modifiers::COMMAND, Key::F);
        self.enter = false;
        self.moved = false;
        if ui.is_enabled() && !self.query.is_empty() {
            if consume(Modifiers::NONE, Key::Escape) {
                *self = Self::default();
                ui.memory_mut(|m| m.surrender_focus(id));
            } else if ui.memory(|m| m.has_focus(id)) && self.active() {
                self.enter = consume(Modifiers::NONE, Key::Enter);
                if consume(Modifiers::NONE, Key::ArrowDown) {
                    self.selected += 1;
                    self.moved = true;
                }
                if consume(Modifiers::NONE, Key::ArrowUp) {
                    self.selected = self.selected.saturating_sub(1);
                    self.moved = true;
                }
                if self.enter {
                    ui.memory_mut(|m| m.surrender_focus(id));
                }
            }
        }
        if ui
            .add_enabled(!self.query.is_empty(), egui::Button::new("×"))
            .on_hover_text(tr(lang, "settings.search.clear"))
            .clicked()
        {
            *self = Self::default();
        }
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.query)
                .id(id)
                .char_limit(96)
                .desired_width(252.)
                .hint_text(tr(lang, "settings.search")),
        );
        if edit.changed() {
            self.selected = 0;
            self.moved = true;
        }
        if focus {
            edit.request_focus();
        }
    }

    pub fn results(&mut self, ui: &mut Ui, lang: LanguagePreference, tab: &mut SettingsTab) {
        let hits = find(&self.query);
        if hits.is_empty() {
            ui.label(tr(lang, "settings.search.empty"));
            return;
        }
        self.selected = self.selected.min(hits.len() - 1);
        for (i, h) in hits.iter().enumerate() {
            let active = self.selected == i;
            let hint = match h.caption {
                "settings_lbrn_size" => Some(tr(lang, "settings_lbrn_custom")),
                "chat.api_key" | "chat.endpoint" | "chat.remove_key" => Some("API".into()),
                "chat.arguments" => Some("Custom CLI".into()),
                "chat.reasoning_effort" => Some("Codex CLI".into()),
                "chat.executable" => Some("CLI".into()),
                "chat.recovery.enable" => Some(tr(lang, "chat.history_privacy_title")),
                _ => None,
            };
            let mut label = format!("{}   /   {}", tr(lang, h.section), tr(lang, h.caption));
            if let Some(hint) = hint {
                label.push_str(&format!("  ·  {hint}"));
            }
            let response = ui.add_sized(
                [ui.available_width(), 28.],
                egui::SelectableLabel::new(active, label),
            );
            if active && self.moved {
                response.scroll_to_me(None);
            }
            if response.clicked() || (self.enter && active) {
                *tab = h.tab;
                *self = Self {
                    target: Some(h.anchor),
                    ..Self::default()
                };
                ui.ctx().request_repaint();
                break;
            }
        }
    }
}

pub(super) fn anchor(ui: &Ui, target: Option<&str>, key: &str) {
    if target == Some(key) {
        ui.scroll_to_rect(
            egui::Rect::from_min_size(ui.next_widget_position(), egui::Vec2::splat(1.)),
            Some(Align::Min),
        );
    }
}
