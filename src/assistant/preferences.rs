//! Explicit non-secret user preferences; not document state or machine controls.
use crate::preferences::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PublicPanels {
    pub right_panel_width: f32,
    pub right_panel_placement: PanelPlacement,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PublicSettings {
    pub display: DisplayPreferences,
    pub panels: PublicPanels,
    pub creation: CreationPreferences,
}
impl PublicSettings {
    pub fn capture(p: &Preferences) -> Self {
        Self {
            display: p.display.clone(),
            panels: PublicPanels {
                right_panel_width: p.panels.right_panel_width,
                right_panel_placement: p.panels.right_panel_placement,
            },
            creation: p.creation.clone(),
        }
    }
    pub fn read(&self, cancel: &AtomicBool) -> Result<Value, String> {
        Ok(
            json!({"settings":self,"settings_sha256":super::recovery::digest(self,cancel)?,"scope":"Application-local display, panel layout and new-project/new-Job defaults only. Existing artwork, Page sizes, document Snap and Undo are unchanged. Changes persist; document Undo does not undo settings. Read current state before updating. No secrets, connections, machine settings or arbitrary file access."}),
        )
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Change {
    Theme(ThemePreference),
    Language(LanguagePreference),
    Grid(bool),
    Rulers(bool),
    WhitePage(bool),
    ImageColors(bool),
    DecimalPlaces(u8),
    MinimumPathStrokePx(f32),
    ScrollNavigation(ScrollNavigation),
    ToolbarIconSize(ToolbarIconSize),
    PanelPlacement(PanelPlacement),
    RightPanelWidth(f32),
    NewProjectPageSizeMm([f64; 2]),
    NewJobPageSizeMm([f64; 2]),
}
impl Change {
    fn apply(&self, p: &mut Preferences) {
        match *self {
            Self::Theme(v) => p.display.theme = v,
            Self::Language(v) => p.display.language = v,
            Self::Grid(v) => p.display.grid_visible = v,
            Self::Rulers(v) => p.display.rulers_visible = v,
            Self::WhitePage(v) => p.display.white_page = v,
            Self::ImageColors(v) => p.display.image_colors = v,
            Self::DecimalPlaces(v) => p.display.decimal_places = v,
            Self::MinimumPathStrokePx(v) => p.display.minimum_path_stroke_px = v,
            Self::ScrollNavigation(v) => p.display.scroll_navigation = v,
            Self::ToolbarIconSize(v) => p.display.toolbar_icon_size = v,
            Self::PanelPlacement(v) => p.panels.right_panel_placement = v,
            Self::RightPanelWidth(v) => p.panels.right_panel_width = v,
            Self::NewProjectPageSizeMm(v) => p.creation.new_project_page_size_mm = v,
            Self::NewJobPageSizeMm(v) => p.creation.new_job_page_size_mm = v,
        }
    }
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub settings_sha256: String,
    pub changes: Vec<Change>,
}
impl Request {
    pub fn validate(&self) -> Result<(), String> {
        if self.settings_sha256.len() != 64
            || !self.settings_sha256.bytes().all(|c| c.is_ascii_hexdigit())
            || self.changes.is_empty()
        {
            return Err(
                "Preferences update requires a current settings fingerprint and changes".into(),
            );
        }
        let mut kinds = std::collections::BTreeSet::new();
        for change in &self.changes {
            let kind = serde_json::to_value(change).map_err(|_| "Invalid preference change")?
                ["kind"]
                .as_str()
                .unwrap()
                .to_owned();
            if !kinds.insert(kind) {
                return Err("Do not update the same preference twice in a batch".into());
            }
        }
        Ok(())
    }
    pub fn prepare(
        &self,
        before: &Preferences,
        cancel: &AtomicBool,
    ) -> Result<Preferences, String> {
        self.validate()?;
        if super::recovery::digest(&PublicSettings::capture(before), cancel)?
            != self.settings_sha256
        {
            return Err("Preferences changed; read the current settings again".into());
        }
        let mut after = before.clone();
        for c in &self.changes {
            c.apply(&mut after)
        }
        after.validate().map_err(|e| e.to_string())?;
        Ok(after)
    }
}
pub fn schema() -> Value {
    use super::chat_schema::object;
    let mut variants = Vec::new();
    let mut add = |kind: &str, value: Value| {
        variants.push(object(vec![
            ("kind", json!({"type":"string","enum":[kind]})),
            ("value", value),
        ]))
    };
    add(
        "theme",
        json!({"type":"string","enum":["system","light","dark"]}),
    );
    add(
        "language",
        json!({"type":"string","enum":["system","english","italian"]}),
    );
    for key in ["grid", "rulers", "white_page", "image_colors"] {
        add(key, json!({"type":"boolean"}));
    }
    add(
        "decimal_places",
        json!({"type":"integer","minimum":0,"maximum":6}),
    );
    for (key, min, max) in [
        ("minimum_path_stroke_px", 0.5, 6.),
        ("right_panel_width", 220., 1200.),
    ] {
        add(key, json!({"type":"number","minimum":min,"maximum":max}));
    }
    add(
        "scroll_navigation",
        json!({"type":"string","enum":["automatic","pan","zoom"]}),
    );
    add(
        "toolbar_icon_size",
        json!({"type":"string","enum":["small","medium","large"]}),
    );
    add(
        "panel_placement",
        json!({"type":"string","enum":["left","right"]}),
    );
    for key in ["new_project_page_size_mm", "new_job_page_size_mm"] {
        add(
            key,
            json!({"type":"array","items":{"type":"number","minimum":0.001,"maximum":crate::document::MAX_PAGE_DIMENSION_MM},"minItems":2,"maxItems":2}),
        );
    }
    object(vec![
        ("settings_sha256", json!({"type":"string"})),
        (
            "changes",
            json!({"type":"array","minItems":1,"items":{"anyOf":variants}}),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(p: &Preferences, changes: Vec<Change>) -> Request {
        Request {
            settings_sha256: super::super::recovery::digest(
                &PublicSettings::capture(p),
                &AtomicBool::new(false),
            )
            .unwrap(),
            changes,
        }
    }

    #[test]
    fn public_read_excludes_connections_motion_snap_and_presets() {
        let mut p = Preferences::default();
        p.assistant.chat.connections[0].executable = "private-provider-path".into();
        p.motion
            .frame_feed_by_device
            .insert("private-machine".into(), 123.);
        let read = PublicSettings::capture(&p)
            .read(&AtomicBool::new(false))
            .unwrap();
        assert_eq!(read["settings"].as_object().unwrap().len(), 3);
        let encoded = read.to_string();
        assert!(!encoded.contains("private-provider-path"));
        assert!(!encoded.contains("private-machine"));
        assert!(read["settings"].get("snapping").is_none());
        assert!(read["settings"].get("presets").is_none());
        assert!(read["settings"]["panels"].get("left_tools_width").is_none());
        assert!(!schema().to_string().contains("left_tools_width"));
        assert!(
            serde_json::from_value::<Change>(json!({"kind":"left_tools_width","value":50}))
                .is_err()
        );
    }

    #[test]
    fn seven_preference_groups_preserve_every_unrequested_setting() {
        let mut before = Preferences::default();
        before.motion.jog_feed_mm_min = 123.;
        let mut expected = before.clone();
        expected.display.theme = ThemePreference::Dark;
        expected.display.language = LanguagePreference::Italian;
        expected.display.grid_visible = false;
        expected.display.rulers_visible = false;
        expected.display.white_page = false;
        expected.display.image_colors = false;
        expected.display.decimal_places = 4;
        expected.display.minimum_path_stroke_px = 1.5;
        expected.display.scroll_navigation = ScrollNavigation::Pan;
        expected.display.toolbar_icon_size = ToolbarIconSize::Small;
        expected.panels.right_panel_placement = PanelPlacement::Left;
        expected.panels.right_panel_width = 410.;
        expected.creation.new_project_page_size_mm = [500., 500.];
        expected.creation.new_job_page_size_mm = [240., 180.];
        let r = request(
            &before,
            vec![
                Change::Theme(ThemePreference::Dark),
                Change::Language(LanguagePreference::Italian),
                Change::Grid(false),
                Change::Rulers(false),
                Change::WhitePage(false),
                Change::ImageColors(false),
                Change::DecimalPlaces(4),
                Change::MinimumPathStrokePx(1.5),
                Change::ScrollNavigation(ScrollNavigation::Pan),
                Change::ToolbarIconSize(ToolbarIconSize::Small),
                Change::PanelPlacement(PanelPlacement::Left),
                Change::RightPanelWidth(410.),
                Change::NewProjectPageSizeMm([500., 500.]),
                Change::NewJobPageSizeMm([240., 180.]),
            ],
        );
        assert_eq!(
            r.prepare(&before, &AtomicBool::new(false)).unwrap(),
            expected
        );
        assert!(r.prepare(&before, &AtomicBool::new(true)).is_err());
        assert!(r.prepare(&expected, &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn invalid_or_duplicate_changes_refuse_the_entire_draft() {
        let before = Preferences::default();
        for change in [
            Change::DecimalPlaces(7),
            Change::MinimumPathStrokePx(f32::NAN),
            Change::RightPanelWidth(0.),
            Change::NewProjectPageSizeMm([0., 100.]),
            Change::NewJobPageSizeMm([f64::INFINITY, 100.]),
        ] {
            assert!(
                request(&before, vec![Change::Theme(ThemePreference::Dark), change])
                    .prepare(&before, &AtomicBool::new(false))
                    .is_err()
            );
        }
        assert!(
            request(&before, vec![Change::Grid(true), Change::Grid(false)])
                .validate()
                .is_err()
        );
        assert!(serde_json::from_value::<Change>(json!({"kind":"motion","value":123})).is_err());
        assert!(serde_json::from_value::<Change>(
            json!({"kind":"grid","value":false,"path":"settings.json"})
        )
        .is_err());
    }

    #[test]
    fn preferences_are_standalone_and_cannot_escape_python_document_transactions() {
        let before = Preferences::default();
        let req = request(&before, vec![Change::Grid(false)]);
        let op = super::super::application::ApplicationStep::Preferences { request: req };
        let mut reply = json!({"message":"Preferences","actions":[],"operations":[op],"read":null});
        assert!(super::super::chat::ChatReply::parse(reply.to_string().as_bytes()).is_ok());
        reply["read"] = json!({"family":"preferences","query":"","offset":0,"limit":20});
        assert!(super::super::chat::ChatReply::parse(reply.to_string().as_bytes()).is_err());
        assert!(super::super::application::prepare_script(
            &crate::document::Document::default(),
            &[op],
            &AtomicBool::new(false),
            None
        )
        .is_err());
    }
}
