//! Versioned application-local preferences and typed named presets.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::assistant::HttpProviderConfig;

pub const PREFERENCES_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceBackground {
    #[default]
    Theme,
    Light,
    Graphite,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePreference {
    #[default]
    System,
    English,
    Italian,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelPlacement {
    Left,
    #[default]
    Right,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollNavigation {
    #[default]
    Automatic,
    Pan,
    Zoom,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolbarIconSize {
    Small,
    #[default]
    Medium,
    Large,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayPreferences {
    pub decimal_places: u8,
    pub scroll_navigation: ScrollNavigation,
    pub toolbar_icon_size: ToolbarIconSize,
    pub rulers_visible: bool,
    pub single_page: bool,
    pub save_page_views: bool,
    pub page_bar_bottom: bool,
    pub grid_visible: bool,
    pub interface_zoom_percent: u8,
    pub grid_contrast: u8,
    pub grid_major_every: u8,
    /// Display-only Page fill. Geometry, export, Preview and machine output are unchanged.
    pub white_page: bool,
    pub background: WorkspaceBackground,
    pub high_contrast: bool,
    pub image_colors: bool,
    /// Display-only fills read from imported files. Off shows outlines only and
    /// clicks select on the outline; geometry, export, Preview and output are unchanged.
    pub file_fills: bool,
    pub engraving_areas: bool,
    pub minimum_path_stroke_px: f32,
    pub theme: ThemePreference,
    pub language: LanguagePreference,
}

impl DisplayPreferences {
    pub const GRID_INTERVALS: [u8; 4] = [0, 2, 5, 10];
    pub const ZOOM_RANGE: std::ops::RangeInclusive<u8> = 75..=150;
}

impl Default for DisplayPreferences {
    fn default() -> Self {
        Self {
            decimal_places: 2,
            scroll_navigation: ScrollNavigation::Automatic,
            toolbar_icon_size: ToolbarIconSize::Medium,
            rulers_visible: true,
            single_page: false,
            save_page_views: false,
            page_bar_bottom: false,
            grid_visible: true,
            interface_zoom_percent: 100,
            grid_contrast: 30,
            grid_major_every: 5,
            white_page: true,
            background: WorkspaceBackground::Theme,
            high_contrast: false,
            image_colors: true,
            file_fills: true,
            engraving_areas: false,
            minimum_path_stroke_px: 0.5,
            theme: ThemePreference::System,
            language: LanguagePreference::System,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LbrnPage {
    #[default]
    Drawing,
    Machine,
    Custom,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CreationPreferences {
    pub lbrn_page: LbrnPage,
    pub lbrn_page_size_mm: [f64; 2],
    /// Copied into a newly created standalone project. Existing Pages are untouched.
    pub new_project_page_size_mm: [f64; 2],
    /// Copied into a newly created Job. Existing Jobs and Pages are untouched.
    pub new_job_page_size_mm: [f64; 2],
}

impl Default for CreationPreferences {
    fn default() -> Self {
        Self {
            lbrn_page: LbrnPage::Drawing,
            lbrn_page_size_mm: [300., 220.],
            new_project_page_size_mm: [300.0, 220.0],
            new_job_page_size_mm: [120.0, 80.0],
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MotionPreferences {
    /// Default for a new local jog session. This setting never moves the machine.
    pub jog_feed_mm_min: f64,
    pub frame_feed_by_device: BTreeMap<String, f64>,
}

impl Default for MotionPreferences {
    fn default() -> Self {
        Self {
            jog_feed_mm_min: 1_000.0,
            frame_feed_by_device: BTreeMap::new(),
        }
    }
}

pub use crate::snap_settings::SnapPreferences;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PanelPreferences {
    pub left_tools_width: f32,
    pub right_panel_width: f32,
    pub right_panel_placement: PanelPlacement,
    /// Logical Preparation body height; None uses the automatic allocation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preparation_height: Option<f32>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AssistantPreferences {
    /// Non-secret connection settings only. The credential lives in the OS
    /// keychain under `provider_id`.
    pub provider: Option<HttpProviderConfig>,
    pub chat: crate::assistant::chat::ChatPreferences,
}

impl Default for PanelPreferences {
    fn default() -> Self {
        Self {
            left_tools_width: 44.0,
            right_panel_width: 370.0,
            right_panel_placement: PanelPlacement::Right,
            preparation_height: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NamedPreset {
    pub name: String,
    value: serde_json::Value,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicatePosition {
    #[default]
    Same,
    Relative,
    Absolute,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateChoice {
    pub position: DuplicatePosition,
    pub point_mm: [f64; 2],
    pub layer: Option<crate::palette::DuplicateLayer>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DuplicatePreferences {
    pub in_place: bool,
    pub offset_mm: [f64; 2],
    pub recent: Vec<DuplicateChoice>,
}

impl Default for DuplicatePreferences {
    fn default() -> Self {
        Self {
            in_place: false,
            offset_mm: [5., 5.],
            recent: Vec::new(),
        }
    }
}

impl DuplicatePreferences {
    pub const HISTORY_LIMIT: usize = 3;
    pub const LIMIT_MM: f64 = 1e9;

    pub fn remember(&mut self, mut choice: DuplicateChoice) {
        if choice.position == DuplicatePosition::Same {
            choice.point_mm = [0.; 2];
        }
        self.recent.retain(|entry| *entry != choice);
        self.recent.insert(0, choice);
        self.recent.truncate(Self::HISTORY_LIMIT);
    }

    fn validate(&self) -> Result<(), PreferenceError> {
        if self.recent.len() > Self::HISTORY_LIMIT {
            return Err(PreferenceError::Invalid(
                "Too many recent duplicate choices".into(),
            ));
        }
        for point in
            std::iter::once(self.offset_mm).chain(self.recent.iter().map(|choice| choice.point_mm))
        {
            for coordinate in point {
                validate_finite_range(
                    coordinate,
                    -Self::LIMIT_MM,
                    Self::LIMIT_MM,
                    "duplicate position",
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    /// Opt-in local diagnostics only; never enables remote telemetry.
    pub debug_mode: bool,
    pub schema_version: u32,
    /// Last browser collection; application state, never document content.
    pub symbol_collection: String,
    pub display: DisplayPreferences,
    pub snapping: SnapPreferences,
    pub panels: PanelPreferences,
    pub creation: CreationPreferences,
    pub duplication: DuplicatePreferences,
    #[serde(skip_serializing_if = "material_shortcuts::MaterialShortcuts::is_empty")]
    pub(crate) material_shortcuts: material_shortcuts::MaterialShortcuts,
    pub motion: MotionPreferences,
    pub assistant: AssistantPreferences,
    pub layer_defaults: crate::layer_defaults::LayerProgramDefaults,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) device_templates: Vec<transfer::Template>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) profile_undo: Option<String>,
    presets: BTreeMap<String, Vec<NamedPreset>>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            debug_mode: false,
            schema_version: PREFERENCES_SCHEMA_VERSION,
            symbol_collection: "sparkline".into(),
            display: DisplayPreferences::default(),
            snapping: SnapPreferences::default(),
            panels: PanelPreferences::default(),
            creation: CreationPreferences::default(),
            duplication: DuplicatePreferences::default(),
            material_shortcuts: Default::default(),
            motion: MotionPreferences::default(),
            assistant: AssistantPreferences::default(),
            layer_defaults: crate::layer_defaults::LayerProgramDefaults::default(),
            device_templates: Vec::new(),
            profile_undo: None,
            presets: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadOutcome {
    pub preferences: Preferences,
    pub warning: Option<String>,
}

#[derive(Debug)]
pub enum PreferenceError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
    ExistingFileInvalid(String),
    PresetNotFound(String),
}

impl fmt::Display for PreferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "preferences I/O error: {error}"),
            Self::Json(error) => write!(f, "invalid preferences JSON: {error}"),
            Self::Invalid(error) => f.write_str(error),
            Self::ExistingFileInvalid(error) => write!(
                f,
                "existing preferences are invalid and were preserved: {error}"
            ),
            Self::PresetNotFound(name) => write!(f, "preset not found: {name}"),
        }
    }
}

impl std::error::Error for PreferenceError {}

impl From<std::io::Error> for PreferenceError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for PreferenceError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl Preferences {
    pub fn validate(&self) -> Result<(), PreferenceError> {
        transfer::validate_local(self)?;
        if self.schema_version != PREFERENCES_SCHEMA_VERSION {
            return Err(PreferenceError::Invalid(format!(
                "unsupported preferences schema {} (expected {})",
                self.schema_version, PREFERENCES_SCHEMA_VERSION
            )));
        }
        self.layer_defaults
            .validate()
            .map_err(PreferenceError::Invalid)?;
        if !DisplayPreferences::ZOOM_RANGE.contains(&self.display.interface_zoom_percent)
            || !DisplayPreferences::GRID_INTERVALS.contains(&self.display.grid_major_every)
            || self.display.grid_contrast > 100
        {
            return Err(PreferenceError::Invalid(
                "Invalid interface zoom or grid contrast".into(),
            ));
        }
        if self.display.decimal_places > 6 {
            return Err(PreferenceError::Invalid(
                "display decimal places must be between 0 and 6".into(),
            ));
        }
        validate_finite_range(
            f64::from(self.display.minimum_path_stroke_px),
            0.5,
            6.0,
            "minimum display path stroke",
        )?;
        for (name, size) in [
            (
                "new project Page size",
                self.creation.new_project_page_size_mm,
            ),
            ("LightBurn Page size", self.creation.lbrn_page_size_mm),
            ("new Job Page size", self.creation.new_job_page_size_mm),
        ] {
            validate_finite_range(size[0], 0.001, crate::document::MAX_PAGE_DIMENSION_MM, name)?;
            validate_finite_range(size[1], 0.001, crate::document::MAX_PAGE_DIMENSION_MM, name)?;
        }
        validate_finite_range(
            self.motion.jog_feed_mm_min,
            1.0,
            10_000.0,
            "default jog feed",
        )?;
        self.duplication.validate()?;
        self.material_shortcuts.validate()?;
        if self.motion.frame_feed_by_device.len() > 200 {
            return Err(PreferenceError::Invalid(
                "Too many device Frame speed overrides".into(),
            ));
        }
        for (device, feed) in &self.motion.frame_feed_by_device {
            if device.is_empty() || device.len() > 128 {
                return Err(PreferenceError::Invalid(
                    "Invalid device Frame speed identity".into(),
                ));
            }
            validate_finite_range(*feed, 1., 10_000., "device Frame feed")?;
        }
        self.snapping.validate().map_err(PreferenceError::Invalid)?;
        if let Some(height) = self.panels.preparation_height {
            validate_finite_range(f64::from(height), 80., 2000., "Preparation height")?;
        }
        validate_finite_range(
            f64::from(self.panels.left_tools_width),
            28.0,
            240.0,
            "left tools width",
        )?;
        if let Some(provider) = &self.assistant.provider {
            provider
                .validate()
                .map_err(|error| PreferenceError::Invalid(error.to_string()))?;
        }
        self.assistant
            .chat
            .validate()
            .map_err(PreferenceError::Invalid)?;
        validate_finite_range(
            f64::from(self.panels.right_panel_width),
            220.0,
            1_200.0,
            "right panel width",
        )?;
        for (namespace, presets) in &self.presets {
            validate_namespace(namespace)?;
            if presets.len() > 256 {
                return Err(PreferenceError::Invalid(format!(
                    "preset namespace '{namespace}' exceeds 256 entries"
                )));
            }
            let mut names = std::collections::BTreeSet::new();
            for preset in presets {
                validate_preset_name(&preset.name)?;
                if !names.insert(preset.name.to_lowercase()) {
                    return Err(PreferenceError::Invalid(format!(
                        "duplicate preset name '{}' in '{namespace}'",
                        preset.name
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn preset_names(&self, namespace: &str) -> Result<Vec<&str>, PreferenceError> {
        validate_namespace(namespace)?;
        Ok(self
            .presets
            .get(namespace)
            .into_iter()
            .flatten()
            .map(|preset| preset.name.as_str())
            .collect())
    }

    pub fn load_preset<T: DeserializeOwned>(
        &self,
        namespace: &str,
        name: &str,
    ) -> Result<T, PreferenceError> {
        let preset = self.find_preset(namespace, name)?;
        serde_json::from_value(preset.value.clone()).map_err(PreferenceError::Json)
    }

    pub fn save_preset<T: Serialize>(
        &mut self,
        namespace: &str,
        name: &str,
        value: &T,
    ) -> Result<(), PreferenceError> {
        validate_namespace(namespace)?;
        validate_preset_name(name)?;
        let presets = self.presets.entry(namespace.to_owned()).or_default();
        if presets.iter().any(|preset| same_name(&preset.name, name)) {
            return Err(PreferenceError::Invalid(format!(
                "preset already exists: {name}"
            )));
        }
        if presets.len() >= 256 {
            return Err(PreferenceError::Invalid(
                "a preset namespace may contain at most 256 entries".into(),
            ));
        }
        presets.push(NamedPreset {
            name: name.to_owned(),
            value: serde_json::to_value(value)?,
        });
        Ok(())
    }

    pub fn update_preset<T: Serialize>(
        &mut self,
        namespace: &str,
        name: &str,
        value: &T,
    ) -> Result<(), PreferenceError> {
        let preset = self.find_preset_mut(namespace, name)?;
        preset.value = serde_json::to_value(value)?;
        Ok(())
    }

    pub fn rename_preset(
        &mut self,
        namespace: &str,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), PreferenceError> {
        validate_preset_name(new_name)?;
        let presets = self
            .presets
            .get_mut(namespace)
            .ok_or_else(|| PreferenceError::PresetNotFound(old_name.into()))?;
        if presets
            .iter()
            .any(|preset| same_name(&preset.name, new_name))
        {
            return Err(PreferenceError::Invalid(format!(
                "preset already exists: {new_name}"
            )));
        }
        let preset = presets
            .iter_mut()
            .find(|preset| same_name(&preset.name, old_name))
            .ok_or_else(|| PreferenceError::PresetNotFound(old_name.into()))?;
        preset.name = new_name.to_owned();
        Ok(())
    }

    pub fn delete_preset(&mut self, namespace: &str, name: &str) -> Result<(), PreferenceError> {
        validate_namespace(namespace)?;
        let presets = self
            .presets
            .get_mut(namespace)
            .ok_or_else(|| PreferenceError::PresetNotFound(name.into()))?;
        let index = presets
            .iter()
            .position(|preset| same_name(&preset.name, name))
            .ok_or_else(|| PreferenceError::PresetNotFound(name.into()))?;
        presets.remove(index);
        if presets.is_empty() {
            self.presets.remove(namespace);
        }
        Ok(())
    }

    fn find_preset(&self, namespace: &str, name: &str) -> Result<&NamedPreset, PreferenceError> {
        validate_namespace(namespace)?;
        self.presets
            .get(namespace)
            .and_then(|presets| presets.iter().find(|preset| same_name(&preset.name, name)))
            .ok_or_else(|| PreferenceError::PresetNotFound(name.into()))
    }

    fn find_preset_mut(
        &mut self,
        namespace: &str,
        name: &str,
    ) -> Result<&mut NamedPreset, PreferenceError> {
        validate_namespace(namespace)?;
        self.presets
            .get_mut(namespace)
            .and_then(|presets| {
                presets
                    .iter_mut()
                    .find(|preset| same_name(&preset.name, name))
            })
            .ok_or_else(|| PreferenceError::PresetNotFound(name.into()))
    }
}

pub(crate) fn distribution_profile() -> (Option<PathBuf>, bool) {
    let Ok(exe) = std::env::current_exe() else {
        return (None, false);
    };
    #[cfg(target_os = "macos")]
    let dir = exe
        .ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|x| x == "app"))
        .and_then(Path::parent)
        .or_else(|| exe.parent());
    #[cfg(not(target_os = "macos"))]
    let dir = exe.parent();
    let Some(dir) = dir else {
        return (None, false);
    };
    #[cfg(target_os = "linux")]
    if dir.join("appimage.flag").is_file() {
        let image = std::env::var_os("APPIMAGE").map(PathBuf::from);
        let parent = image
            .as_deref()
            .filter(|p| p.is_absolute())
            .and_then(Path::parent)
            .unwrap_or(dir);
        return (Some(parent.join("Data/preferences.json")), true);
    }
    let path = dir
        .join("portable.flag")
        .is_file()
        .then(|| dir.join("Data/preferences.json"));
    let manual = path.is_some() || dir.join("managed.flag").is_file();
    (path, manual)
}

pub fn default_preferences_path() -> Result<PathBuf, PreferenceError> {
    if let (Some(path), _) = distribution_profile() {
        return Ok(path);
    }
    #[cfg(target_os = "windows")]
    let base = std::env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|home| home.join("Library/Application Support"));
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".config"))
        });
    base.map(|base| base.join("SparkLine Studio/preferences.json"))
        .ok_or_else(|| {
            PreferenceError::Invalid("the user configuration directory is unavailable".into())
        })
}

pub fn load_preferences(path: &Path) -> LoadOutcome {
    match fs::read(path) {
        Ok(bytes) => match decode_preferences(&bytes) {
            Ok(preferences) => LoadOutcome {
                preferences,
                warning: None,
            },
            Err(error) => LoadOutcome {
                preferences: Preferences::default(),
                warning: Some(format!(
                    "Preferences could not be loaded; the original file was preserved: {error}"
                )),
            },
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => LoadOutcome {
            preferences: Preferences::default(),
            warning: None,
        },
        Err(error) => LoadOutcome {
            preferences: Preferences::default(),
            warning: Some(format!("Preferences could not be read: {error}")),
        },
    }
}

pub mod exchange;
pub(crate) mod material_shortcuts;
pub mod staged;
pub(crate) mod transfer;

pub fn save_preferences_atomic(
    path: &Path,
    preferences: &Preferences,
) -> Result<(), PreferenceError> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    staged::StagedSave::prepare(path, None, preferences, &cancel)?.publish(&cancel)
}

/// Explicit recovery for a damaged local configuration. The invalid file is moved
/// to a unique sibling backup and verified byte-for-byte before defaults or a new
/// validated draft are installed. Ordinary saves never call this function.
pub fn recover_preferences_with_backup(
    path: &Path,
    preferences: &Preferences,
) -> Result<PathBuf, PreferenceError> {
    preferences.validate()?;
    let damaged = fs::read(path)?;
    if decode_preferences(&damaged).is_ok() {
        return Err(PreferenceError::Invalid(
            "recovery is only available for an invalid preferences file".into(),
        ));
    }
    let parent = path.parent().ok_or_else(|| {
        PreferenceError::Invalid("preferences path has no parent directory".into())
    })?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let backup = parent.join(format!("preferences-damaged-{stamp}.json"));
    fs::rename(path, &backup)?;
    if fs::read(&backup)? != damaged {
        let _ = fs::rename(&backup, path);
        return Err(PreferenceError::Invalid(
            "the damaged preferences backup could not be verified".into(),
        ));
    }
    match save_preferences_atomic(path, preferences) {
        Ok(()) => Ok(backup),
        Err(error) => {
            let _ = fs::remove_file(path);
            let _ = fs::rename(&backup, path);
            Err(error)
        }
    }
}

fn decode_preferences(bytes: &[u8]) -> Result<Preferences, PreferenceError> {
    let mut preferences: Preferences = serde_json::from_slice(bytes)?;
    // A shorter recent list must not invalidate unrelated settings on disk.
    preferences
        .duplication
        .recent
        .truncate(DuplicatePreferences::HISTORY_LIMIT);
    preferences.validate()?;
    Ok(preferences)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn replace_file(temp: &Path, target: &Path) -> Result<(), PreferenceError> {
    fs::rename(temp, target)?;
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn replace_file(temp: &Path, target: &Path) -> Result<(), PreferenceError> {
    if !target.exists() {
        fs::rename(temp, target)?;
        return Ok(());
    }
    let backup = target.with_extension("json.previous");
    let _ = fs::remove_file(&backup);
    fs::rename(target, &backup)?;
    if let Err(error) = fs::rename(temp, target) {
        let _ = fs::rename(&backup, target);
        return Err(PreferenceError::Io(error));
    }
    let _ = fs::remove_file(backup);
    Ok(())
}

#[cfg(unix)]
fn sync_parent(parent: &Path) -> Result<(), PreferenceError> {
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_parent(_parent: &Path) -> Result<(), PreferenceError> {
    Ok(())
}

fn validate_finite_range(
    value: f64,
    minimum: f64,
    maximum: f64,
    name: &str,
) -> Result<(), PreferenceError> {
    if !value.is_finite() || !(minimum..=maximum).contains(&value) {
        Err(PreferenceError::Invalid(format!(
            "{name} must be finite and between {minimum} and {maximum}"
        )))
    } else {
        Ok(())
    }
}

fn validate_namespace(namespace: &str) -> Result<(), PreferenceError> {
    if namespace.is_empty()
        || namespace.len() > 48
        || !namespace
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '_'))
    {
        return Err(PreferenceError::Invalid(
            "preset namespace must contain only ASCII letters, digits, '-' or '_'".into(),
        ));
    }
    Ok(())
}

fn validate_preset_name(name: &str) -> Result<(), PreferenceError> {
    let trimmed = name.trim();
    let safe_path = Path::new(trimmed).components().all(|component| {
        matches!(component, Component::Normal(_))
            && !trimmed.contains('/')
            && !trimmed.contains('\\')
    });
    if trimmed.is_empty()
        || trimmed != name
        || name.chars().count() > 80
        || name.chars().any(char::is_control)
        || name == "."
        || name == ".."
        || !safe_path
    {
        return Err(PreferenceError::Invalid(
            "preset name must be a plain 1–80 character name without path separators".into(),
        ));
    }
    Ok(())
}

fn same_name(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
    struct ExamplePreset {
        distance_mm: f64,
        count: u32,
    }

    pub(super) fn temporary_path(name: &str) -> PathBuf {
        let serial = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir()
            .join(format!("sparkline-prefs-{}-{serial}", std::process::id()))
            .join(name)
    }

    #[test]
    fn audit_frame_feed_roundtrip_preserves_other_preferences_and_legacy_defaults() {
        let mut prefs = Preferences::default();
        prefs.motion.jog_feed_mm_min = 700.;
        prefs
            .motion
            .frame_feed_by_device
            .insert("device-casa".into(), 321.123456789);
        prefs
            .motion
            .frame_feed_by_device
            .insert("other".into(), 800.);
        let path = temporary_path("preferences.json");
        save_preferences_atomic(&path, &prefs).unwrap();
        let copy = load_preferences(&path);
        assert_eq!(copy.preferences, prefs);
        let mut legacy = serde_json::to_value(&prefs).unwrap();
        legacy["motion"]
            .as_object_mut()
            .unwrap()
            .remove("frame_feed_by_device");
        let decoded: Preferences = serde_json::from_value(legacy).unwrap();
        assert!(decoded.motion.frame_feed_by_device.is_empty());
        assert_eq!(decoded.motion.jog_feed_mm_min, 700.);
        let before = std::fs::read(&path).unwrap();
        prefs
            .motion
            .frame_feed_by_device
            .insert("bad".into(), f64::NAN);
        assert!(save_preferences_atomic(&path, &prefs).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn navigation_preferences_roundtrip_and_legacy_default() {
        let mut value = serde_json::to_value(Preferences::default()).unwrap();
        value["display"]
            .as_object_mut()
            .unwrap()
            .remove("scroll_navigation");
        let legacy: Preferences = serde_json::from_value(value).unwrap();
        assert_eq!(
            legacy.display.scroll_navigation,
            ScrollNavigation::Automatic
        );
        for mode in [
            ScrollNavigation::Automatic,
            ScrollNavigation::Pan,
            ScrollNavigation::Zoom,
        ] {
            let mut prefs = legacy.clone();
            prefs.display.scroll_navigation = mode;
            let copy: Preferences =
                serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
            assert_eq!(prefs, copy);
        }
    }

    #[test]
    fn old_preferences_gain_defaults_and_invalid_templates_remain_preserved() {
        let original = Preferences::default();
        let mut value = serde_json::to_value(&original).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("layer_defaults");
        object.remove("creation");
        object.remove("motion");
        object
            .get_mut("display")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("minimum_path_stroke_px");
        object
            .get_mut("display")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("white_page");
        let decoded = decode_preferences(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(
            decoded.layer_defaults,
            crate::layer_defaults::LayerProgramDefaults::default()
        );
        assert_eq!(decoded.creation, CreationPreferences::default());
        assert_eq!(decoded.motion, MotionPreferences::default());
        assert_eq!(decoded.display, original.display);
        let mut invalid = serde_json::to_value(&original).unwrap();
        invalid["layer_defaults"]["version"] = serde_json::json!(900);
        assert!(decode_preferences(&serde_json::to_vec(&invalid).unwrap()).is_err());
        assert_eq!(invalid["layer_defaults"]["version"], 900);
    }

    #[test]
    fn corrupt_preferences_are_preserved_and_not_silently_overwritten() {
        let path = temporary_path("preferences.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"{ definitely not JSON").unwrap();
        let before = fs::read(&path).unwrap();
        let loaded = load_preferences(&path);
        assert_eq!(loaded.preferences, Preferences::default());
        assert!(loaded.warning.is_some());
        assert!(matches!(
            save_preferences_atomic(&path, &Preferences::default()),
            Err(PreferenceError::ExistingFileInvalid(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
        let backup = recover_preferences_with_backup(&path, &Preferences::default()).unwrap();
        assert_eq!(fs::read(&backup).unwrap(), before);
        assert_eq!(load_preferences(&path).preferences, Preferences::default());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn named_presets_round_trip_update_rename_and_delete() {
        let mut preferences = Preferences::default();
        let initial = ExamplePreset {
            distance_mm: 2.75,
            count: 3,
        };
        preferences
            .save_preset("offset", "Fine outline", &initial)
            .unwrap();
        assert_eq!(
            preferences
                .load_preset::<ExamplePreset>("offset", "fine outline")
                .unwrap(),
            initial
        );
        let updated = ExamplePreset {
            distance_mm: 4.125,
            count: 5,
        };
        preferences
            .update_preset("offset", "Fine outline", &updated)
            .unwrap();
        preferences
            .rename_preset("offset", "Fine outline", "Production")
            .unwrap();
        assert_eq!(
            preferences
                .load_preset::<ExamplePreset>("offset", "Production")
                .unwrap(),
            updated
        );
        preferences.delete_preset("offset", "Production").unwrap();
        assert!(preferences.preset_names("offset").unwrap().is_empty());
        assert!(preferences
            .save_preset("../outside", "Unsafe", &initial)
            .is_err());
        assert!(preferences
            .save_preset("offset", "../outside", &initial)
            .is_err());
    }

    #[test]
    fn display_precision_never_rounds_saved_preset_values() {
        let path = temporary_path("preferences.json");
        let mut preferences = Preferences::default();
        preferences.display.decimal_places = 0;
        let exact = ExamplePreset {
            distance_mm: 1.234_567_890_123,
            count: 7,
        };
        preferences.save_preset("measure", "Exact", &exact).unwrap();
        save_preferences_atomic(&path, &preferences).unwrap();
        let loaded = load_preferences(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(
            loaded
                .preferences
                .load_preset::<ExamplePreset>("measure", "Exact")
                .unwrap(),
            exact
        );
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn creation_and_motion_values_round_trip_without_display_rounding() {
        let mut preferences = Preferences::default();
        preferences.display.decimal_places = 0;
        preferences.display.minimum_path_stroke_px = 1.75;
        preferences.display.white_page = false;
        preferences.creation.new_project_page_size_mm = [321.123_456_789, 210.987_654_321];
        preferences.creation.new_job_page_size_mm = [119.999_999_999, 80.000_000_001];
        preferences.motion.jog_feed_mm_min = 1_234.567_890_123;

        let encoded = serde_json::to_vec(&preferences).unwrap();
        let decoded = decode_preferences(&encoded).unwrap();

        assert_eq!(decoded, preferences);
    }

    #[test]
    fn lightburn_page_choices_and_engraving_areas_are_independent_legacy_defaults() {
        let mut prefs = decode_preferences(br#"{"schema_version":1}"#).unwrap();
        assert_eq!(prefs.creation.lbrn_page, LbrnPage::Drawing);
        assert!(prefs.display.file_fills && !prefs.display.engraving_areas);
        prefs.display.file_fills = false;
        prefs.display.engraving_areas = true;
        prefs.creation.lbrn_page_size_mm = [105., 80.];
        for format in [LbrnPage::Drawing, LbrnPage::Machine, LbrnPage::Custom] {
            prefs.creation.lbrn_page = format;
            assert_eq!(
                decode_preferences(&serde_json::to_vec(&prefs).unwrap()).unwrap(),
                prefs
            );
        }
        prefs.creation.lbrn_page_size_mm[0] = 0.;
        assert!(prefs.validate().is_err());
    }

    #[test]
    fn schema_one_without_white_page_uses_the_legacy_enabled_default() {
        let value = serde_json::json!({ "schema_version": 1 });
        let decoded = decode_preferences(&serde_json::to_vec(&value).unwrap()).unwrap();

        assert!(decoded.display.white_page);
        assert_eq!(decoded.display.toolbar_icon_size, ToolbarIconSize::Medium);
        assert_eq!(decoded.schema_version, 1);
    }

    #[test]
    fn toolbar_icon_size_is_additive_and_round_trips_without_schema_change() {
        let legacy: Preferences = serde_json::from_str(r#"{"schema_version":1}"#).unwrap();
        assert_eq!(legacy.display.toolbar_icon_size, ToolbarIconSize::Medium);

        let mut preferences = legacy;
        preferences.display.toolbar_icon_size = ToolbarIconSize::Large;
        let encoded = serde_json::to_vec(&preferences).unwrap();
        assert!(String::from_utf8_lossy(&encoded).contains(r#""toolbar_icon_size":"large""#));
        let decoded = decode_preferences(&encoded).unwrap();
        assert_eq!(decoded.schema_version, PREFERENCES_SCHEMA_VERSION);
        assert_eq!(decoded.display.toolbar_icon_size, ToolbarIconSize::Large);
        assert_eq!(decoded, preferences);

        let path = temporary_path("toolbar-icon-size.json");
        save_preferences_atomic(&path, &preferences).unwrap();
        let loaded = load_preferences(&path);
        assert!(loaded.warning.is_none());
        assert_eq!(loaded.preferences, preferences);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn new_setting_ranges_are_rejected_before_persistence() {
        let mut preferences = Preferences::default();
        preferences.display.minimum_path_stroke_px = 0.49;
        assert!(preferences.validate().is_err());

        preferences = Preferences::default();
        preferences.creation.new_project_page_size_mm[0] = 0.0;
        assert!(preferences.validate().is_err());

        preferences = Preferences::default();
        preferences.creation.new_job_page_size_mm[1] = f64::INFINITY;
        assert!(preferences.validate().is_err());

        preferences = Preferences::default();
        preferences.creation.new_project_page_size_mm[0] =
            crate::document::MAX_PAGE_DIMENSION_MM + 0.001;
        assert!(preferences.validate().is_err());

        preferences = Preferences::default();
        preferences.motion.jog_feed_mm_min = 10_000.001;
        assert!(preferences.validate().is_err());
    }

    #[test]
    fn assistant_preferences_store_configuration_but_never_credentials() {
        let mut preferences = Preferences::default();
        preferences.assistant.provider = Some(HttpProviderConfig {
            provider_id: "studio-provider".into(),
            endpoint: "https://assistant.example/proposal".into(),
            model: "review-model".into(),
            timeout_seconds: 30,
        });
        let encoded = serde_json::to_string(&preferences).unwrap();
        assert!(encoded.contains("studio-provider"));
        assert!(!encoded.contains("credential"));
        assert!(!encoded.contains("api_key"));
        assert_eq!(
            serde_json::from_str::<Preferences>(&encoded).unwrap(),
            preferences
        );
    }

    #[test]
    fn valid_preferences_replace_transactionally_and_future_schema_is_preserved() {
        let path = temporary_path("preferences.json");
        let mut preferences = Preferences::default();
        save_preferences_atomic(&path, &preferences).unwrap();
        preferences.display.grid_visible = false;
        preferences.panels.right_panel_width = 375.5;
        save_preferences_atomic(&path, &preferences).unwrap();
        assert_eq!(load_preferences(&path).preferences, preferences);

        let future = br#"{"schema_version":999}"#;
        fs::write(&path, future).unwrap();
        let loaded = load_preferences(&path);
        assert!(loaded.warning.is_some());
        assert!(matches!(
            save_preferences_atomic(&path, &Preferences::default()),
            Err(PreferenceError::ExistingFileInvalid(_))
        ));
        assert_eq!(fs::read(&path).unwrap(), future);
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn schema_one_grid_step_roundtrips_as_shared_base_without_migration() {
        let mut preferences = Preferences::default();
        assert_eq!(preferences.snapping.base_grid_step_mm(), 1.0);
        preferences.snapping.grid_step_mm = 0.125;
        let encoded = serde_json::to_vec(&preferences).unwrap();
        let decoded: Preferences = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.snapping.grid_step_mm, 0.125);
        assert_eq!(decoded.snapping.base_grid_step_mm(), 0.125);

        let legacy: Preferences = serde_json::from_str(r#"{"schema_version":1}"#).unwrap();
        assert_eq!(legacy.snapping.base_grid_step_mm(), 1.0);
    }
}
