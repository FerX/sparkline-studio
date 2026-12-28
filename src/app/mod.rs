mod advanced_duplicate;
mod arrangement_controls;
mod artwork;
mod artwork_clipboard;
mod artwork_context;
mod artwork_drag;
mod assistant_panel;
mod box_assembly;
mod box_editor;
mod box_occlusion;
mod box_split_editor;
mod box_surface_gpu;
mod cad_tools;
mod calibration_editor;
mod camera;
mod canvas;
mod canvas_rulers;
mod chat_automations;
mod chat_file_journal;
mod chat_files;
mod chat_job;
mod chat_panel;
mod chat_preferences;
mod chat_preparation;
mod chat_recovery;
mod chat_storage;
mod chat_symbols;
mod chat_voice;
mod choice_tiles;
mod code_editor;
mod conic_tools;
mod content_placement;
mod context_status;
mod contextual_rail;
mod controller_errors;
mod coordinate_view;
mod copies_toolbar;
mod copy_editor;
mod daily_processing;
mod dataset_import;
mod diagnostic_bridge;
mod drawing_options;
mod drawing_tools;
mod editing_context;
mod editor_footer;
mod effect_editor;
mod feedback;
mod file_io;
mod fill_source;
#[cfg(test)]
mod flow_tests;
mod font_browser;
mod form_controls;
mod frame_preview;
mod gcode_editor;
mod icons;
mod image_editor;
mod image_tone_controls;
mod independence;
mod interruption;
mod job_transfer;
mod layer_clipboard;
mod layer_editor;
mod layer_removal;
mod layers;
mod lbrn_import;
mod lid_openings;
mod live_job;
mod live_shapes;
mod live_view;
mod localization;
pub(crate) fn profile_recovery_message() -> String {
    localization::text_for(localization::system_locale(), "backup.recovery_required")
}
mod launch_count;
mod machine_interruption;
mod machine_job_status;
mod machine_port_picker;
mod machine_setup;
mod machine_splitter;
mod machine_status;
mod machine_ui;
mod materials;
#[cfg(test)]
mod materials_flow_tests;
mod materials_panel;
mod materials_store;
mod measure_editor;
mod menu_commands;
mod menu_style;
mod modifiers;
#[cfg(test)]
mod modules188_tests;
mod move_editor;
mod moving_snapping;
mod navigation;
mod nesting_editor;
mod no_go_overlay;
mod node_editor;
mod notice_feedback;
mod numeric_stepper;
mod numeric_transforms;
mod object_tree;
mod optimization;
mod optimization_editor;
mod page_focus;
mod pages;
mod panel_tabs;
mod path_editing_editor;
mod pattern_view;
mod pdf_export;
mod playback;
mod polygon_dimensions;
mod positioning_toolbar;
mod preset_controls;
mod preview_canvas;
#[cfg(test)]
mod preview_lifecycle_tests;
mod preview_observation;
mod preview_refinement;
mod preview_workers;
mod primitive_drawing;
mod project_integration;
mod project_io;
mod quick_layer_recipe;
mod recent_projects;
mod recovery_integration;
mod reference_sheets;
mod rotation_controls;
mod rotation_handles;
mod rotation_snapping;
mod scale_handles;
mod scissors_editor;
mod selection_transform;
mod settings_editor;
mod snap_controls;
mod snap_modifier;
mod source_export;
mod support;
mod symbol_browser;
mod system_paste;
mod text_editor;
mod text_path_editor;
mod typography;
mod ui;
mod ui_metrics;
mod updates;
mod usage;
mod variable_text_editor;
mod verification;
mod view_preferences;
#[cfg(test)]
mod windows476_tests;
#[cfg(test)]
mod workspace116_tests;
mod workspace_controls;
use crate::document::{Document, Geometry, History};
use crate::{preview, svg_io};
use eframe::egui::{
    self, Align2, Color32, FontId, Key, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};
use kurbo::{ParamCurveNearest, Point};
use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
};
type ArtworkTextures = HashMap<u64, (String, egui::TextureHandle, Option<Arc<Vec<u8>>>)>;
const BLUE: Color32 = Color32::from_rgb(22, 121, 160);
const ORANGE: Color32 = Color32::from_rgb(227, 120, 65);
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Cad,
    Select,
    Rectangle,
    Circle,
    Ellipse,
    Pan,
    Drawing(crate::drawing::DrawingKind),
}
#[derive(Clone, Copy, PartialEq)]
enum EditorKind {
    Snap,
    Arrangement,
    Modifier,
    Text,
    TextPath,
    Symbol,
    VariableText,
    PathEditing,
    Scissors,
    Copy,
    Effects,
    Measure,
    Move,
    Image,
    Code,
    Nodes,
    Calibration,
    Box,
    Nesting,
    ReferenceSheet,
    Optimization,
}
struct Job {
    observation: Arc<preview_observation::Observation>,
    rx: mpsc::Receiver<Result<preview::ResultData, String>>,
    progress: Arc<Mutex<Option<preview::ProgressSnapshot>>>,
    cancel: Arc<AtomicBool>,
    revision: u64,
}

#[derive(Clone, Debug)]
struct SmoothCurveReview {
    revision: u64,
    ids: Vec<u64>,
}

struct SmoothCurveJob {
    rx: mpsc::Receiver<Result<crate::commands::Proposal, String>>,
    cancel: Arc<AtomicBool>,
    revision: u64,
}

fn store_preview_progress(
    slot: &Mutex<Option<preview::ProgressSnapshot>>,
    snapshot: preview::ProgressSnapshot,
) {
    if let Ok(mut latest) = slot.lock() {
        *latest = Some(snapshot);
    }
}

fn latest_preview_progress(
    slot: &Mutex<Option<preview::ProgressSnapshot>>,
) -> Option<preview::ProgressSnapshot> {
    slot.lock().ok().and_then(|latest| *latest)
}

fn preview_progress_key(phase: preview::ProgressPhase) -> &'static str {
    match phase {
        preview::ProgressPhase::Preflight => "preview_progress.preflight",
        preview::ProgressPhase::PreparingArtwork => "preview_progress.preparing_artwork",
        preview::ProgressPhase::RasterizingImage => "preview_progress.rasterizing_image",
        preview::ProgressPhase::PlanningImage => "preview_progress.planning_image",
        preview::ProgressPhase::CheckingImageResources => "preview_progress.checking_image",
        preview::ProgressPhase::OptimizingPaths => "preview_progress.optimizing_paths",
        preview::ProgressPhase::FinalizingPlan => "preview_progress.finalizing_plan",
        preview::ProgressPhase::BuildingDisplayPixels => "preview_progress.building_display_pixels",
        preview::ProgressPhase::BuildingDisplayTravel => "preview_progress.building_display_travel",
        preview::ProgressPhase::WritingExport => "chat.export.writing",
        preview::ProgressPhase::VerifyingExport => "chat.export.verifying",
    }
}

pub(crate) struct Studio {
    doc: Document,
    saved: Document,
    layer_settings_clipboard: Option<crate::document::ProcessingProgram>,
    artwork_clipboard: artwork_clipboard::Clipboard,
    path: Option<PathBuf>,
    project_source: Option<crate::project_storage::ProjectSource>,
    project_io: project_io::ProjectIoController,
    project_epoch: u64,
    recent: recent_projects::RecentProjects,
    /// The entry chosen in "Open recent", until the open request consumes it.
    pending_recent: Option<PathBuf>,
    recovery: recovery_integration::RecoveryController,
    unsaved_origin: bool,
    close_origin: Option<crate::native_quit::QuitOrigin>,
    recovery_close_error: Option<String>,
    history: History,
    rotation_handles: rotation_handles::RotationHandles,
    numeric_edit: Option<numeric_transforms::NumericDraft>,
    quick_recipe_edit: Option<quick_layer_recipe::Draft>,
    selection_reference: usize,
    scale_handles: scale_handles::ScaleHandles,
    transform_escape_held: bool,
    editing_pool: Option<crate::document::JobId>,
    rotation_pivot: crate::rotation::SelectionPivot,
    geometry_reads: std::cell::RefCell<crate::geometry_read_cache::GeometryReadCache>,
    selection_read: std::cell::RefCell<Option<selection_transform::ReadPass>>,
    selected: Option<u64>,
    selection: BTreeSet<u64>,
    tool: Tool,
    contextual_family: Option<contextual_rail::Family>,
    drawing_session: Option<crate::drawing::DrawingSession>,
    drawing_edit_pose: Option<crate::placement::AffinePlacement>,
    circle_diameter: bool,
    ellipse_axis_ratio: Option<f64>,
    cad: cad_tools::State,
    conic: Option<conic_tools::Session>,
    live_shapes: live_shapes::State,
    zoom: f32,
    page_focus: page_focus::Focus,
    page_views: HashMap<crate::document::PageId, navigation::PageView>,
    canvas_interface_zoom: f32,
    view_zoom_rect: Option<egui::Rect>,
    // Full layout size and the fit reference, excluding secondary-rail transitions.
    view_zoom_reference: Option<(egui::Vec2, egui::Vec2)>,
    offset: Vec2,
    fit: bool,
    /// The next fit frames the active Page together with all of its artwork.
    fit_artwork: bool,
    /// The next fit frames this area of the active Page, in Page millimetres.
    fit_area: Option<kurbo::Rect>,
    grid: bool,
    snap: bool,
    snap_modifiers_were_held: (bool, bool),
    snap_feedback: Option<crate::measurement::SnapResult>,
    layout_snap_guides: std::cell::Cell<[Option<f64>; 2]>,
    snap_alignment_references: std::cell::Cell<[Option<kurbo::Point>; 2]>,
    move_snap_contact: std::cell::Cell<Option<(kurbo::Point, kurbo::Point)>>,
    move_snap_limited: std::cell::Cell<bool>,
    drag: Option<artwork_drag::Drag>,
    primitive_drag: Option<primitive_drawing::Draft>,
    rectangle_input: Option<primitive_drawing::RectangleInput>,
    pan_last: Option<Pos2>,
    discard_primary_release: bool,
    textures: ArtworkTextures,
    engraving_areas: canvas::EngravingAreas,
    sheet_patterns: pattern_view::SheetCache,
    group_scope: Option<crate::document::GroupId>,
    revision: u64,
    editor_epoch: u64,
    notice: String,
    notice_failure: Option<notice_feedback::FailureNotice>,
    job: Option<Job>,
    preview_last_observation: Option<serde_json::Value>,
    preview_observation: Option<Arc<preview_observation::Observation>>,
    preview_progress: Option<preview::ProgressSnapshot>,
    preview: Option<preview::ResultData>,
    preview_revision: Option<u64>,
    daily: daily_processing::DailyState,
    verification: verification::Review,
    preview_focus_requested: bool,
    preview_lifecycle: playback::PreviewLifecycle,
    preview_refinement: preview_refinement::Refiner,
    preview_workers: preview_workers::PreviewWorkers,
    preview_show_power: bool,
    preview_open: bool,
    pending: Option<String>,
    smooth_curve_review: Option<SmoothCurveReview>,
    smooth_curve_job: Option<SmoothCurveJob>,
    automation: Option<PathBuf>,
    capture_state: diagnostic_bridge::CaptureState,
    automation_wake: diagnostic_bridge::WakeState,
    transform_motion_frames: diagnostic_bridge::MotionFrames,
    camera_motion_frames: diagnostic_bridge::CameraMotionFrames,
    canvas_artwork_observation: Option<canvas::ArtworkLoopObservation>,
    frames: u64,
    preview_time: f64,
    preview_clock: Option<f64>,
    preview_playing: bool,
    preview_speed: f64,
    source_export_job: Option<source_export::SourceExportJob>,
    source_export_error: Option<String>,
    pdf_export: pdf_export::State,
    export_job: Option<playback::ExportJob>,
    export_review: Option<playback::ExportReviewDialog>,
    modifier: Option<modifiers::ModifierEditor>,
    text_editor: Option<text_editor::TextEditor>,
    effect_editor: Option<effect_editor::EffectEditor>,
    measure_editor: Option<measure_editor::MeasureEditor>,
    snap_panel_open: bool,
    arrangement_panel_open: bool,
    arrangement_options: arrangement_controls::ArrangementOptions,
    arrangement_job: Option<arrangement_controls::ArrangementJob>,
    move_editor: Option<move_editor::MoveEditor>,
    move_release_pending: bool,
    image_editor: Option<image_editor::ImageEditor>,
    image_job: Option<image_editor::ImageJob>,
    gcode_editor: Option<gcode_editor::GcodeEditor>,
    help_open: bool,
    chat: chat_panel::ChatPanel,
    copy_editor: Option<copy_editor::CopyEditor>,
    independence_job: Option<independence::IndependenceJob>,
    optimization_editor: Option<optimization_editor::OptimizationEditor>,
    link_resolution_job: Option<copy_editor::LinkResolutionJob>,
    layer_editor: Option<layer_editor::LayerEditor>,
    layer_removal: Option<layer_removal::Editor>,
    materials_store: materials_store::MaterialsStore,
    materials_panel: materials_panel::MaterialsPanel,
    preparation_tab: u8,
    tree: object_tree::Tree,
    materials_program_editor: Option<materials::MaterialProgramEditor>,
    material_file_job: Option<materials::MaterialFileJob>,
    material_import_review: Option<materials::MaterialImportReviewState>,
    path_editing_editor: Option<path_editing_editor::PathEditingEditor>,
    scissors_editor: Option<scissors_editor::ScissorsEditor>,
    variable_text_editor: Option<variable_text_editor::VariableTextEditor>,
    variable_text_help: Option<variable_text_editor::EntryHelp>,
    symbol_browser: Option<symbol_browser::SymbolBrowser>,
    symbol_placement: Option<symbol_browser::SymbolPlacementState>,
    content_placement: Option<content_placement::ContentPlacementKind>,
    text_path_editor: Option<text_path_editor::TextPathEditor>,
    workspace_dialog: Option<pages::WorkspaceDialog>,
    calibration_editor: Option<calibration_editor::CalibrationEditor>,
    box_editor: Option<box_editor::BoxEditor>,
    carton_editor: Option<box_editor::CartonEditor>,
    poly_editor: Option<box_editor::PolyEditor>,
    assembly_renderer: Option<box_surface_gpu::Shared>,
    reference_sheet_viewer: Option<reference_sheets::ReferenceSheetViewer>,
    nesting_editor: Option<nesting_editor::NestingEditor>,
    calibration_integrity_job: Option<calibration_editor::integrity_job::IntegrityJob>,
    code_editor: Option<code_editor::CodeEditor>,
    code_job: Option<code_editor::CodeJob>,
    node_editor: Option<node_editor::NodeEditor>,
    machine_ui: machine_ui::MachineUi,
    interruption: interruption::Review,
    feedback: feedback::FeedbackState,
    diagnostics: crate::diagnostics::Recorder,
    settings_editor: Option<settings_editor::SettingsEditor>,
    bed_camera: camera::Station,
    backup_timer: settings_editor::backup::Timer,
    advanced_duplicate: Option<advanced_duplicate::DuplicateEditor>,
    preferences: crate::preferences::Preferences,
    preferences_path: PathBuf,
    quick_view_error: Option<crate::preferences::PreferenceError>,
    import_job: Option<file_io::FileImportJob>,
    job_transfer: Option<job_transfer::JobTransfer>,
    system_paste: Option<system_paste::SystemPaste>,
    system_paste_at: Option<std::time::Instant>,
    /// Where a paste lands: under the pointer, else the middle of the view.
    paste_center: Option<[f64; 2]>,
    import_review: Option<file_io::ImportReview>,
    /// Why the last artwork import was refused, until dismissed.
    import_failure: Option<String>,
    last_window_title: String,
    native_menu_active: bool,
    native_menu_error: Option<String>,
    last_menu_key: Option<menu_commands::NativeMenuKey>,
    about_open: bool,
    usage_allowed: bool,
    launch_attempted: bool,
    support: support::Reminder,
    updates: updates::Updates,
    effect_job: Option<effect_editor::EffectJob>,
    effect_observation: Option<Arc<preview_observation::Observation>>,
    modifier_job: Option<modifiers::ModifierJob>,
}
impl Studio {
    pub(crate) fn preferences_for(args: &[String]) -> PathBuf {
        if let Some(path) = args
            .iter()
            .position(|a| a == "--preferences-file")
            .and_then(|i| args.get(i + 1))
        {
            PathBuf::from(path)
        } else if cfg!(test) {
            std::env::temp_dir().join(format!(
                "sparkline-test-preferences-{}.json",
                std::process::id()
            ))
        } else {
            crate::preferences::default_preferences_path()
                .unwrap_or_else(|_| std::env::temp_dir().join("sparkline-studio-preferences.json"))
        }
    }
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
        demo: bool,
        automation: Option<PathBuf>,
    ) -> Self {
        crate::native_quit::install(&cc.egui_ctx).unwrap_or_else(|error| {
            panic!("macOS native quit integration is unavailable: {error}")
        });
        // Reading every installed font takes seconds: do it once, now, aside.
        crate::font_catalog::FontCatalog::prepare_installed();
        let mut studio = Self::initialize(&cc.egui_ctx, demo, automation);
        studio.initialize_support(&cc.egui_ctx, demo);
        studio.usage_allowed = !demo && studio.automation.is_none();
        studio.usage_choice(None);
        studio.launch_choice(None);
        if cc.gl.is_some() {
            studio.assembly_renderer = Some(box_surface_gpu::install(&cc.egui_ctx));
        }
        // A private debug review can render the Windows projection on macOS.
        let review_window_menus = cfg!(debug_assertions)
            && studio.automation.is_some()
            && std::env::args().any(|arg| arg == "--window-menus");
        if !review_window_menus {
            match crate::native_menu::install(&cc.egui_ctx, &studio.menu_snapshot(&cc.egui_ctx)) {
                Ok(active) => studio.native_menu_active = active,
                Err(error) => studio.native_menu_error = Some(error),
            }
        }
        studio
    }
    fn initialize(ctx: &egui::Context, demo: bool, automation: Option<PathBuf>) -> Self {
        typography::configure(ctx);
        ctx.set_visuals(egui::Visuals::light());
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = Vec2::new(10., 8.);
            style.spacing.interact_size.y = form_controls::FIELD_HEIGHT;
            style.spacing.button_padding = Vec2::new(12., 7.);
            style.visuals.selection.bg_fill = BLUE;
            style.visuals.selection.stroke = Stroke::new(1., Color32::WHITE);
            style.visuals.widgets.active.bg_fill = Color32::from_rgb(220, 239, 246);
        });
        let args: Vec<_> = std::env::args().collect();
        let project = args
            .iter()
            .position(|a| a == "--project")
            .and_then(|i| args.get(i + 1))
            .map(PathBuf::from);
        let preferences_path = Self::preferences_for(&args);
        let loaded = crate::preferences::load_preferences(&preferences_path);
        let preferences = loaded.preferences;
        // Handle the same shortcuts through the local preference and Settings draft.
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let active_locale = localization::locale_for_preference(preferences.display.language);
        let notice = localization::text_for(active_locale, "journey.context.ready");
        let mut doc = if demo && project.is_none() {
            Document::demo()
        } else {
            project_integration::new_project_document(&preferences)
        };
        doc.snapping = preferences.snapping.clone();
        let saved = doc.clone();
        let notice = loaded.warning.map_or(notice.clone(), |warning| {
            localization::text_with_for(
                active_locale,
                "journey.context.settings_warning",
                &[("ready", notice.clone()), ("detail", warning)],
            )
        });
        ui::apply_ui_preferences(ctx, &preferences);
        let mut machine_ui =
            machine_ui::MachineUi::load(preferences_path.with_file_name("machines.json"));
        machine_ui.apply_jog_default(preferences.motion.jog_feed_mm_min);
        let recovery = recovery_integration::RecoveryController::start_for_preferences(
            &preferences_path,
            recovery_integration::unix_ms_now(),
        );

        // Tests share one default preference file; they opt in with their own.
        let recent = if cfg!(test) {
            recent_projects::RecentProjects::default()
        } else {
            recent_projects::RecentProjects::start(crate::recent_projects::path_beside(
                &preferences_path,
            ))
        };

        let mut studio = Self {
            doc,
            saved,
            layer_settings_clipboard: None,
            artwork_clipboard: Default::default(),
            path: None,
            project_source: None,
            project_io: project_io::ProjectIoController::default(),
            project_epoch: 1,
            recent,
            pending_recent: None,
            recovery,
            unsaved_origin: false,
            close_origin: None,
            recovery_close_error: None,
            history: History::default(),
            geometry_reads: std::cell::RefCell::default(),
            selection_read: std::cell::RefCell::default(),
            selected: None,
            selection: BTreeSet::new(),
            tool: Tool::Select,
            contextual_family: None,
            drawing_session: None,
            circle_diameter: false,
            ellipse_axis_ratio: None,
            cad: Default::default(),
            conic: None,
            live_shapes: Default::default(),
            drawing_edit_pose: None,
            zoom: 1.,
            page_focus: Default::default(),
            page_views: Default::default(),
            canvas_interface_zoom: ctx.zoom_factor(),
            view_zoom_rect: None,
            view_zoom_reference: None,
            offset: Vec2::ZERO,
            fit: true,
            fit_artwork: false,
            fit_area: None,
            grid: preferences.display.grid_visible,
            snap: preferences.snapping.enabled,
            snap_modifiers_were_held: (false, false),
            snap_feedback: None,
            layout_snap_guides: std::cell::Cell::new([None, None]),
            snap_alignment_references: std::cell::Cell::new([None, None]),
            move_snap_contact: std::cell::Cell::new(None),
            move_snap_limited: std::cell::Cell::new(false),
            drag: None,
            primitive_drag: None,
            rectangle_input: None,
            pan_last: None,
            discard_primary_release: false,
            textures: HashMap::new(),
            engraving_areas: Default::default(),
            sheet_patterns: Default::default(),
            group_scope: None,
            rotation_handles: Default::default(),
            numeric_edit: None,
            quick_recipe_edit: None,
            selection_reference: 4,
            scale_handles: Default::default(),
            transform_escape_held: false,
            editing_pool: None,
            rotation_pivot: Default::default(),
            revision: 0,
            editor_epoch: 0,
            notice,
            notice_failure: None,
            job: None,
            preview_last_observation: None,
            preview_observation: None,
            preview_progress: None,
            preview: None,
            preview_revision: None,
            daily: Default::default(),
            verification: Default::default(),
            preview_focus_requested: false,
            preview_lifecycle: playback::PreviewLifecycle::default(),
            preview_refinement: Default::default(),
            preview_workers: Default::default(),
            preview_show_power: true,
            preview_open: false,
            pending: None,
            smooth_curve_review: None,
            smooth_curve_job: None,
            automation,
            capture_state: Default::default(),
            automation_wake: Default::default(),
            transform_motion_frames: Default::default(),
            camera_motion_frames: Default::default(),
            canvas_artwork_observation: None,
            frames: 0,
            preview_time: 0.,
            preview_clock: None,
            preview_playing: false,
            preview_speed: 1.,
            source_export_job: None,
            source_export_error: None,
            pdf_export: pdf_export::State::default(),
            export_job: None,
            export_review: None,
            modifier: None,
            text_editor: None,
            effect_editor: None,
            measure_editor: None,
            snap_panel_open: false,
            arrangement_panel_open: false,
            arrangement_options: Default::default(),
            arrangement_job: None,
            move_editor: None,
            move_release_pending: false,
            image_editor: None,
            image_job: None,
            import_job: None,
            job_transfer: None,
            system_paste: None,
            system_paste_at: None,
            paste_center: None,
            import_review: None,
            import_failure: None,
            last_window_title: String::new(),
            native_menu_active: false,
            native_menu_error: None,
            last_menu_key: None,
            about_open: false,
            usage_allowed: false,
            launch_attempted: false,
            support: Default::default(),
            updates: updates::Updates::default(),
            gcode_editor: None,
            help_open: false,
            chat: chat_panel::ChatPanel::default(),
            copy_editor: None,
            independence_job: None,
            optimization_editor: None,
            link_resolution_job: None,
            layer_editor: None,
            layer_removal: None,
            materials_store: materials_store::MaterialsStore::load(
                preferences_path.with_file_name("materials.json"),
            ),
            materials_panel: materials_panel::MaterialsPanel::new(),
            preparation_tab: 0,
            tree: Default::default(),
            materials_program_editor: None,
            material_file_job: None,
            material_import_review: None,
            path_editing_editor: None,
            scissors_editor: None,
            variable_text_editor: None,
            variable_text_help: None,
            symbol_browser: None,
            symbol_placement: None,
            content_placement: None,
            text_path_editor: None,
            workspace_dialog: None,
            calibration_editor: None,
            box_editor: None,
            carton_editor: None,
            poly_editor: None,
            assembly_renderer: None,
            reference_sheet_viewer: None,
            nesting_editor: None,
            calibration_integrity_job: None,
            code_editor: None,
            code_job: None,
            node_editor: None,
            machine_ui,
            interruption: Default::default(),
            feedback: Default::default(),
            diagnostics: crate::diagnostics::Recorder::new(
                preferences_path.with_extension("debug"),
                preferences.debug_mode,
            ),
            settings_editor: None,
            bed_camera: Default::default(),
            backup_timer: Default::default(),
            advanced_duplicate: None,
            preferences,
            preferences_path,
            quick_view_error: None,
            effect_job: None,
            effect_observation: None,
            modifier_job: None,
        };
        if let Some(path) = project {
            studio.request_project_file(path, project_io::OpenPurpose::Startup);
        } else {
            studio.queue_link_resolution();
        }
        studio
    }

    fn handle_close_request(
        &mut self,
        ctx: &egui::Context,
        origin: crate::native_quit::QuitOrigin,
    ) {
        use crate::native_quit::{CloseBlocker, CloseConditions, CloseDecision};

        // Close review owns modal input, including Quit requested from About.
        self.about_open = false;
        self.updates.open = false;
        if self.air_exit_pending() || self.live_shape_blocks_output() {
            if origin == crate::native_quit::QuitOrigin::Viewport {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else {
                crate::native_quit::cancel();
            }
            return;
        }
        self.finish_numeric_edit();
        self.finish_quick_recipe();
        let decision = crate::native_quit::decide_close(CloseConditions {
            material_io: self.materials_store.busy() || self.material_file_job.is_some(),
            project_io: self.project_io.is_busy()
                || self.chat.file_pending.is_some()
                || self.job_transfer.is_some()
                || self.system_paste.is_some()
                || self.import_job.is_some()
                || self.import_review.is_some()
                || self.export_job.is_some(),
            machine: self.machine_blocks_quit(),
            dirty: self.dirty(),
            recovery_ready: self.recovery.ready_to_close(),
        });
        match decision {
            CloseDecision::Refuse(blocker) => {
                if origin == crate::native_quit::QuitOrigin::Viewport {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                } else {
                    crate::native_quit::cancel();
                }
                self.notice = self.notice_text(match blocker {
                    CloseBlocker::MaterialIo => "close.wait_material",
                    CloseBlocker::ProjectIo => "close.wait_project",
                    CloseBlocker::Machine => "close.stop_machine",
                });
            }
            CloseDecision::ReviewDirty => {
                if origin == crate::native_quit::QuitOrigin::Viewport {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                self.close_origin = Some(origin);
                self.pending = Some("quit".into());
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            CloseDecision::BeginRecoveryShutdown | CloseDecision::Finish => {
                self.close_origin = Some(origin);
                let waiting = self.begin_air_quit(ctx, false);
                if origin == crate::native_quit::QuitOrigin::Viewport
                    && (waiting || !self.recovery.ready_to_close())
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                }
                if !waiting {
                    self.continue_quit_after_air(ctx, false);
                }
            }
        }
    }

    fn continue_quit_after_air(&mut self, ctx: &egui::Context, discard: bool) {
        if discard {
            self.saved = self.doc.clone();
            self.unsaved_origin = false;
            self.recovery
                .discard_current_after_review(recovery_integration::unix_ms_now());
        }
        if self.recovery.ready_to_close() {
            self.finish_close_request(ctx);
        } else {
            self.recovery
                .request_clean_shutdown(recovery_integration::unix_ms_now());
            ctx.request_repaint();
            self.notice = localization::text(ctx, "recovery.closing");
        }
    }

    fn cancel_close_request(&mut self) {
        self.updates.restart_requested = false;
        if self.close_origin.take() == Some(crate::native_quit::QuitOrigin::NativeApplication) {
            crate::native_quit::cancel();
        }
    }

    fn finish_close_request(&mut self, ctx: &egui::Context) {
        if !self.defer_close_for_recent_projects(ctx) {
            self.complete_close_request(ctx);
        }
    }

    fn complete_close_request(&mut self, ctx: &egui::Context) {
        self.approve_update_restart();
        let origin = self
            .close_origin
            .take()
            .unwrap_or(crate::native_quit::QuitOrigin::Viewport);
        match crate::native_quit::completion_for(origin) {
            crate::native_quit::CloseCompletion::CloseViewport => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close)
            }
            crate::native_quit::CloseCompletion::ApproveNativeApplication => {
                crate::native_quit::approve()
            }
        }
    }
    fn commit_change(&mut self, before: Document) -> bool {
        if let Err(error) = self.doc.validate() {
            self.doc = before;
            self.geometry_reads.borrow_mut().clear();
            self.fail_notice("command.notice.failed", error);
            return false;
        }
        if before == self.doc {
            return false;
        }
        if self.doc.active_page != before.active_page {
            if let Some(frame) =
                crate::workspace_canvas::WorkspaceLayout::from_document(&before).active()
            {
                self.remember_page_view(frame);
            }
        }
        self.history.record(before, &self.doc);
        self.changed();
        self.queue_link_resolution();
        true
    }
    fn begin_editor(&mut self, kind: EditorKind) {
        self.cad.cancel();
        self.end_live_shape();
        self.conic = None;
        self.contextual_family = match kind {
            EditorKind::Text | EditorKind::VariableText | EditorKind::TextPath => {
                Some(contextual_rail::Family::Text)
            }
            EditorKind::Image => Some(contextual_rail::Family::Image),
            EditorKind::Snap => self.contextual_family,
            _ => None,
        };
        self.chat.visible = false;
        if kind != EditorKind::Snap {
            self.snap_panel_open = false;
        }
        self.cancel_arrangement();
        if kind != EditorKind::Arrangement {
            self.clear_arrangement_reference();
            self.arrangement_panel_open = false;
        }
        self.cancel_artwork_clipboard();
        if kind != EditorKind::ReferenceSheet {
            self.reference_sheet_viewer = None;
        }
        if kind != EditorKind::Box {
            self.cancel_box_editor();
        }
        if kind != EditorKind::Nesting {
            self.cancel_nesting_editor();
        }
        self.cancel_calibration_integrity();
        self.cancel_drag();
        self.cancel_independence();
        self.rotation_handles = Default::default();
        self.scale_handles = Default::default();
        self.cancel_pending_project_open();
        if kind != EditorKind::Modifier {
            self.modifier = None;
        }
        if kind != EditorKind::Text {
            self.text_editor = None;
        }
        if kind != EditorKind::Effects {
            self.cancel_effect_editor();
        }
        if kind != EditorKind::Move {
            self.cancel_precise_move();
        }
        if kind != EditorKind::Measure {
            self.measure_editor = None;
        }
        if kind != EditorKind::Image {
            self.image_editor = None;
        }
        if kind != EditorKind::Code {
            self.code_editor = None;
        }
        if kind != EditorKind::Nodes {
            self.node_editor = None;
        }
        if kind != EditorKind::Optimization {
            self.optimization_editor = None;
        }
        if kind != EditorKind::Copy {
            self.copy_editor = None;
        }
        if kind != EditorKind::Scissors {
            self.scissors_editor = None;
        }
        if kind != EditorKind::PathEditing {
            self.path_editing_editor = None;
        }
        self.variable_text_help = None;
        if kind != EditorKind::VariableText {
            self.variable_text_editor = None;
        }
        if kind != EditorKind::Symbol {
            self.symbol_browser = None;
        }
        self.symbol_placement = None;
        self.content_placement = None;
        if kind != EditorKind::TextPath {
            self.text_path_editor = None;
        }
        if kind != EditorKind::Calibration {
            self.calibration_editor = None;
        }
        self.drawing_session = None;
        self.drawing_edit_pose = None;
        self.tool = Tool::Select;
    }
    fn new_editor_epoch(&mut self) -> u64 {
        self.editor_epoch = self
            .editor_epoch
            .checked_add(1)
            .expect("Editor epoch exhausted");
        self.editor_epoch
    }
    fn dirty(&self) -> bool {
        self.unsaved_origin || self.doc != self.saved
    }
    fn object_metrics(
        &self,
        object: &crate::document::Object,
    ) -> crate::geometry_read_cache::ObjectBounds {
        self.geometry_reads
            .borrow_mut()
            .bounds(self.revision, object)
    }
    fn changed(&mut self) {
        if !self.page_views.is_empty() || !self.page_focus.other.is_empty() {
            let pages: BTreeSet<_> = self.doc.pages.iter().map(|p| p.id).collect();
            self.page_focus.other.retain(|id, _| pages.contains(id));
            self.page_views.retain(|id, _| pages.contains(id));
        }
        self.cad.cancel();
        self.cancel_primitive_drag();
        self.cancel_artwork_drag();
        self.clear_resolved_assignment_error();
        self.clear_page_boundary_feedback();
        self.live_shapes.invalidate();
        if let Some(conic) = &mut self.conic {
            conic.reset();
        }
        self.snap = self.doc.snapping.enabled;
        self.cancel_independence();
        if self.editing_pool.is_some_and(|job| {
            job != self.doc.active_job || !self.doc.jobs.iter().any(|j| j.id == job)
        }) {
            self.editing_pool = None;
        }
        self.revision = self
            .revision
            .checked_add(1)
            .expect("Document revision exhausted");
        self.diagnostics
            .record(crate::diagnostics::EventKind::Document {
                revision: self.revision,
                objects: self.doc.objects.len(),
                pages: self.doc.pages.len(),
                jobs: self.doc.jobs.len(),
            });
        self.refresh_chat_references();
        self.cancel_preview_preparation();
        self.preview_progress = None;
        self.preview_refinement.cancel();
        self.preview_workers.clear();
        self.preview = None;
        self.preview_revision = None;
        self.daily.pending = None;
        if self.daily.accepted.is_some() {
            self.notice = self.notice_text("machine.plan_invalidated");
        }
        self.daily.accepted = None;
        self.preview_focus_requested = false;
        self.preview_open = false;
        self.preview_playing = false;
    }
    fn finish_edit(&mut self) {
        self.finish_numeric_edit();
        self.finish_quick_recipe();
    }
    fn continuous_edit_active(&self) -> bool {
        self.live_shapes.interaction_active()
            || self.numeric_edit.is_some()
            || self.quick_recipe_edit.is_some()
    }
    fn canvas_drag_active(&self) -> bool {
        self.drag.is_some() || self.primitive_drag.is_some()
    }
    fn transform_handle_drag_active(&self) -> bool {
        self.scale_handles.drag.is_some() || self.rotation_handles.drag.is_some()
    }
    fn cancel_drag(&mut self) {
        self.pan_last = None;
        self.cancel_primitive_drag();
        self.cancel_artwork_drag();
    }
    fn activate_tool(&mut self, t: Tool) {
        if self.reject_pending_node_job() {
            return;
        }
        self.chat.visible = false;
        self.cancel_box_editor();
        self.cancel_nesting_editor();
        if !matches!(t, Tool::Select | Tool::Pan) {
            self.return_to_page_editing();
        }
        self.rotation_handles = Default::default();
        self.scale_handles = Default::default();
        self.optimization_editor = None;
        self.copy_editor = None;
        self.path_editing_editor = None;
        self.scissors_editor = None;
        self.variable_text_editor = None;
        self.variable_text_help = None;
        self.symbol_browser = None;
        self.symbol_placement = None;
        self.content_placement = None;
        self.text_path_editor = None;
        self.calibration_editor = None;
        self.modifier = None;
        self.text_editor = None;
        self.cancel_effect_editor();
        self.measure_editor = None;
        self.cancel_precise_move();
        self.image_editor = None;
        self.code_editor = None;
        self.node_editor = None;
        self.set_tool(t);
    }
    fn set_tool(&mut self, t: Tool) {
        self.rectangle_input = None;
        self.cad.cancel();
        self.end_live_shape();
        self.conic = None;
        self.circle_diameter = false;
        self.ellipse_axis_ratio = None;
        self.drawing_edit_pose = None;
        self.contextual_family = contextual_rail::Family::for_tool(t);
        self.snap_panel_open = false;
        self.cancel_arrangement();
        self.clear_arrangement_reference();
        self.arrangement_panel_open = false;
        self.cancel_artwork_clipboard();
        self.cancel_calibration_integrity();
        self.cancel_independence();
        self.cancel_pending_project_open();
        self.cancel_drag();
        self.finish_edit();
        if !matches!(t, Tool::Drawing(_)) {
            self.drawing_session = None;
        }
        self.tool = t;
        self.notice = match t {
            Tool::Cad => self.notice_text("cad.title"),
            Tool::Select => localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.context.select",
            ),
            Tool::Pan => localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.context.pan",
            ),
            Tool::Circle => localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "rail.circle_hint",
            ),
            Tool::Drawing(kind) => drawing_tools::drawing_hint_for(
                localization::locale_for_preference(self.preferences.display.language),
                kind,
            ),
            Tool::Rectangle | Tool::Ellipse => {
                let active = localization::locale_for_preference(self.preferences.display.language);
                localization::text_with_for(
                    active,
                    "journey.context.shape",
                    &[(
                        "shape",
                        localization::text_for(
                            active,
                            if t == Tool::Rectangle {
                                "rail.rectangle"
                            } else {
                                "rail.ellipse"
                            },
                        ),
                    )],
                )
            }
        };
    }
    fn export(&mut self) {
        self.open_source_svg_export();
    }
    pub(super) fn cancel_preview_preparation(&mut self) -> bool {
        self.daily.action = None;
        self.daily.action_epoch = None;
        let Some(job) = &self.job else {
            return false;
        };
        // Record before signalling; preserve the first request across repeated input.
        job.observation.cancel_requested();
        job.cancel.store(true, Ordering::Release);
        self.preview_progress = None;
        true
    }
    fn start_preview(&mut self, ctx: &egui::Context) {
        self.prepare_daily_action(ctx, daily_processing::PreparationAction::Preview);
    }
    fn prepare_daily_action(
        &mut self,
        ctx: &egui::Context,
        action: daily_processing::PreparationAction,
    ) {
        if self.node_workbench_blocks_preparation(ctx) || self.live_shape_blocks_output() {
            return;
        }
        self.cancel_drag();
        if self.job.is_some() {
            return;
        }
        self.finish_edit();
        self.verification = Default::default();
        self.preview_progress = None;
        if !self.unassigned_preparation_ids().is_empty() {
            self.notice = localization::text(ctx, "preview_ui.assignment_required");
            self.daily.error = Some(crate::processing::UNASSIGNED_ARTWORK_ERROR.into());
            self.review_failure(ctx);
            return;
        }
        let daily_context = match self.build_daily_context() {
            Ok(context) => context,
            Err(error) => {
                self.diagnostics
                    .record(crate::diagnostics::EventKind::Failure {
                        key: "preview_ui.preparation_failed".into(),
                    });
                self.notice = localization::text(ctx, "preview_ui.preparation_failed");
                self.daily.error = Some(error);
                self.review_failure(ctx);
                return;
            }
        };
        if self.daily_preview_current() {
            self.continue_daily_action(ctx, action);
            ctx.request_repaint();
            return;
        }
        self.daily.action = Some(action);
        self.daily.action_epoch = self.machine_action_epoch();
        self.notice = localization::text(ctx, "preview_ui.preparing");
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let progress = Arc::new(Mutex::new(None));
        let c = cancel.clone();
        let worker_progress = Arc::clone(&progress);
        self.preview_observation = None;
        let observation = Arc::new(preview_observation::Observation::default());
        let worker_observation = Arc::clone(&observation);
        let doc = self.doc.clone();
        self.daily.pending = Some(daily_context.clone());
        self.daily.error = None;
        let context = ctx.clone();
        let owner = ctx.viewport_id();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(move || {
                preview::calculate_daily_with_progress(
                    doc,
                    c,
                    &daily_context.request,
                    daily_context.profile,
                    &mut |snapshot| {
                        store_preview_progress(&worker_progress, snapshot);
                    },
                )
            })
            .unwrap_or_else(|_| Err("Raster worker failed; no partial result adopted".into()));
            worker_observation.worker_terminal(preview_observation::terminal_outcome(&result));
            let _ = tx.send(result);
            context.request_repaint_of(owner);
        });
        self.preview_progress = None;
        self.job = Some(Job {
            observation,
            rx,
            progress,
            cancel,
            revision: self.revision,
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(j) = &self.job {
            if j.cancel.load(Ordering::Acquire) || j.revision != self.revision {
                self.preview_progress = None;
            } else {
                self.preview_progress = latest_preview_progress(&j.progress);
            }
            match j.rx.try_recv() {
                Ok(result) => {
                    let revision = j.revision;
                    let cancelled = j.cancel.load(Ordering::Acquire);
                    let daily = self.daily.pending.take();
                    let action = self
                        .daily
                        .action
                        .take()
                        .unwrap_or(daily_processing::PreparationAction::Preview);
                    let action_epoch = self.daily.action_epoch.take();
                    let action_current = action == daily_processing::PreparationAction::Preview
                        || action_epoch == self.machine_action_epoch();
                    let daily_current = action_current
                        && daily
                            .as_ref()
                            .is_none_or(|context| self.daily_context_current(context));
                    let outcome = if cancelled {
                        "cancelled"
                    } else if revision != self.revision || !daily_current {
                        "stale"
                    } else if result.is_ok() {
                        "adopted"
                    } else {
                        "error"
                    };
                    j.observation.milestone("adoption_decision");
                    self.preview_observation =
                        (outcome == "adopted").then(|| Arc::clone(&j.observation));
                    self.preview_last_observation = Some(j.observation.snapshot(outcome));
                    self.job = None;
                    self.preview_progress = None;
                    if cancelled {
                        self.notice = localization::text(ctx, "preview.cancelled");
                    } else if revision == self.revision && daily_current {
                        match result {
                            Ok(r) => {
                                if let Err(error) =
                                    self.install_daily_preview(ctx, r, revision, daily)
                                {
                                    if let Some(observation) = self.preview_observation.take() {
                                        self.preview_last_observation =
                                            Some(observation.snapshot("stale"));
                                    }
                                    self.daily.error = Some(error);
                                    return;
                                }
                                if action_current {
                                    self.continue_daily_action(ctx, action);
                                } else {
                                    self.daily.error = Some("Connection changed during preparation; request the operation again".into());
                                }
                            }
                            Err(error) => {
                                self.publish_preview_preparation_error(ctx, error);
                                self.review_failure(ctx);
                            }
                        }
                    } else {
                        self.notice = localization::text(ctx, "journey.preview.stale")
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.preview_last_observation = Some(j.observation.snapshot("disconnected"));
                    self.job = None;
                    self.daily.action = None;
                    self.daily.pending = None;
                    self.preview_progress = None;
                    let error = localization::text(ctx, "journey.preview.worker_stopped");
                    self.notice = error.clone();
                    self.daily.error = Some(error);
                }
                Err(_) => ctx.request_repaint_after(std::time::Duration::from_millis(30)),
            }
        }
    }
    fn history_workspace_requires_fit(before: &Document, after: &Document) -> bool {
        before.active_page != after.active_page
            || before.active_job != after.active_job
            || !before
                .jobs
                .iter()
                .map(|job| job.id)
                .eq(after.jobs.iter().map(|job| job.id))
            || !before
                .pages
                .iter()
                .map(|page| (page.id, page.job_id, page.origin, page.size, page.visible))
                .eq(after
                    .pages
                    .iter()
                    .map(|page| (page.id, page.job_id, page.origin, page.size, page.visible)))
    }

    fn undo_action(&mut self) {
        self.end_live_shape();
        self.rotation_handles.drag = None;
        self.scale_handles.drag = None;
        self.finish_edit();
        self.cancel_drag();
        let Some(restored) = self.history.undo.last() else {
            return;
        };
        let page_switched = self.doc.active_page != restored.active_page;
        let refit = Self::history_workspace_requires_fit(&self.doc, restored);
        self.history.undo(&mut self.doc);
        self.fit |= refit;
        self.prune_hidden_selection();
        let _ = self.saved.set_active_page(self.doc.active_page);
        self.textures.clear();
        let owner = self.editing_location();
        self.selected = self.selected.filter(|id| {
            self.doc
                .objects
                .iter()
                .any(|o| o.id == *id && o.location == owner)
        });
        self.selection.retain(|id| {
            self.doc
                .objects
                .iter()
                .any(|o| o.id == *id && o.location == owner)
        });
        if page_switched {
            self.report_history_page("workspace.notice.undo_page");
        }
        self.changed();
        self.queue_link_resolution();
    }
    fn redo_action(&mut self) {
        self.end_live_shape();
        self.rotation_handles.drag = None;
        self.scale_handles.drag = None;
        self.finish_edit();
        self.cancel_drag();
        let Some(restored) = self.history.redo.last() else {
            return;
        };
        let page_switched = self.doc.active_page != restored.active_page;
        let refit = Self::history_workspace_requires_fit(&self.doc, restored);
        self.history.redo(&mut self.doc);
        self.fit |= refit;
        self.prune_hidden_selection();
        let _ = self.saved.set_active_page(self.doc.active_page);
        self.textures.clear();
        let owner = self.editing_location();
        self.selected = self.selected.filter(|id| {
            self.doc
                .objects
                .iter()
                .any(|o| o.id == *id && o.location == owner)
        });
        self.selection.retain(|id| {
            self.doc
                .objects
                .iter()
                .any(|o| o.id == *id && o.location == owner)
        });
        if page_switched {
            self.report_history_page("workspace.notice.redo_page");
        }
        self.changed();
        self.queue_link_resolution();
    }
    fn selected_ids(&self) -> Vec<u64> {
        let ids = self.selected.into_iter().chain(
            self.selection
                .iter()
                .copied()
                .filter(|id| Some(*id) != self.selected),
        );
        // Menus and toolbars ask many times a frame. Looking every id up among
        // all objects is quadratic: after a large import it took most of a frame.
        if self.selection.len() <= 4 {
            return ids
                .filter(|id| self.editable_objects().any(|o| o.id == *id))
                .collect();
        }
        let editable: std::collections::HashSet<u64> =
            self.editable_objects().map(|object| object.id).collect();
        ids.filter(|id| editable.contains(id)).collect()
    }
    fn is_selected(&self, id: u64) -> bool {
        self.selected == Some(id) || self.selection.contains(&id)
    }
    fn select_single(&mut self, id: Option<u64>) {
        if self.selected != id || self.selection.len() > 1 {
            self.end_live_shape();
        }
        if self.selected != id || self.selection.len() > 1 {
            self.cancel_selector_click();
            self.rotation_handles.enabled = false;
        }
        self.selection.clear();
        self.selected = id;
        if let Some(id) = id {
            self.selection.insert(id);
        }
    }
    fn select_hit(&mut self, id: Option<u64>, additive: bool) {
        self.end_live_shape();
        let id = id.filter(|id| self.object_in_group_scope(*id));
        let members = id
            .and_then(|id| self.doc.group_unit_in(id, self.current_group_scope()))
            .map(|g| g.member_ids.clone())
            .unwrap_or_else(|| id.into_iter().collect());
        if additive {
            if members.iter().all(|id| self.is_selected(*id)) {
                for id in members {
                    self.selection.remove(&id);
                }
                self.selected = self.selection.iter().next_back().copied();
            } else {
                self.selection.extend(members);
                if self.selected.is_none() {
                    self.selected = id;
                }
            }
        } else if !id.is_some_and(|id| self.is_selected(id)) {
            self.selection = members.into_iter().collect();
            self.selected = id;
        }
    }
    fn apply_artwork(&mut self, command: crate::commands::ArtworkCommand) {
        let command = match (command, self.current_group_scope()) {
            (crate::commands::ArtworkCommand::Group, Some(parent)) => {
                crate::commands::ArtworkCommand::GroupIn { parent }
            }
            (crate::commands::ArtworkCommand::Ungroup, Some(parent)) => {
                crate::commands::ArtworkCommand::UngroupIn { parent }
            }
            (command, _) => command,
        };
        if self.node_arrangement_command(&command) {
            return;
        }
        if matches!(
            command,
            crate::commands::ArtworkCommand::SetNoGo { .. }
                | crate::commands::ArtworkCommand::CreateUsableCutout
        ) {
            if self.arrangement_job.is_some() || !self.document_editors_idle() {
                self.fail_notice(
                    "command.notice.failed",
                    "Finish or cancel the current operation first",
                );
                return;
            }
            self.set_tool(Tool::Select);
        }
        if matches!(
            command,
            crate::commands::ArtworkCommand::AlignTo { .. }
                | crate::commands::ArtworkCommand::DistributeGaps { .. }
                | crate::commands::ArtworkCommand::SetNoGo { .. }
                | crate::commands::ArtworkCommand::CreateUsableCutout
        ) {
            self.start_arrangement(command);
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        let linked_result_conversion = matches!(
            command,
            crate::commands::ArtworkCommand::ConvertToPath
                | crate::commands::ArtworkCommand::ConvertPolylineToSmoothCurve
        ) && self
            .doc
            .linked_artwork
            .iter()
            .any(|link| self.is_selected(link.output_id));
        let frees_holes = matches!(command, crate::commands::ArtworkCommand::SeparateContours)
            && crate::commands::separation_frees_holes(&self.doc, &self.selected_ids());
        match crate::commands::propose(&self.doc, &self.selected_ids(), command) {
            Ok(proposal) => {
                let revision = self.revision;
                self.adopt_artwork_proposal(proposal);
                if frees_holes && self.revision != revision {
                    self.notice = localization::text_for(
                        localization::locale_for_preference(self.preferences.display.language),
                        "artwork.separate_contours_holes",
                    );
                }
            }
            Err(error) => self.fail_notice(
                if linked_result_conversion {
                    "command.notice.linked_conversion"
                } else {
                    "command.notice.failed"
                },
                error,
            ),
        }
    }

    fn adopt_artwork_proposal(&mut self, proposal: crate::commands::Proposal) {
        let before = std::mem::replace(&mut self.doc, proposal.document);
        if self.commit_change(before) {
            self.selection = proposal.selection.iter().copied().collect();
            self.selected = proposal.selection.first().copied();
            self.textures.clear();
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "project.artwork_updated",
            );
        }
    }

    fn open_smooth_curve_review(&mut self) {
        self.finish_edit();
        self.cancel_drag();
        if self.smooth_curve_job.is_some() {
            self.fail_notice(
                "command.notice.failed",
                "The previous smooth-curve conversion is still stopping",
            );
            return;
        }
        let ids = self.selected_ids();
        let error = if ids.is_empty() {
            Some("Select a line-only polyline first".into())
        } else {
            ids.iter().find_map(|id| {
                let Some(object) = self.doc.objects.iter().find(|object| object.id == *id) else {
                    return Some("Selected artwork no longer exists".into());
                };
                if self
                    .doc
                    .linked_artwork
                    .iter()
                    .any(|link| link.output_id == object.id)
                {
                    return Some(
                        "Linked results must be made independent before conversion".into(),
                    );
                }
                crate::commands::smooth_curve_conversion_reason(object)
                    .map(|reason| format!("{}: {reason}", object.name))
            })
        };
        if let Some(error) = error {
            self.fail_notice("command.notice.failed", error);
        } else {
            self.smooth_curve_review = Some(SmoothCurveReview {
                revision: self.revision,
                ids,
            });
        }
    }

    fn resolve_smooth_curve_review(&mut self, accept: bool) {
        let Some(review) = self.smooth_curve_review.as_ref() else {
            return;
        };
        if !accept {
            if let Some(job) = self.smooth_curve_job.as_ref() {
                job.cancel.store(true, Ordering::Release);
            }
            self.smooth_curve_review = None;
            return;
        }
        if review.revision != self.revision {
            self.smooth_curve_review = None;
            self.fail_notice(
                "command.notice.failed",
                localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "convert_smooth.stale",
                ),
            );
            return;
        }
        if self.smooth_curve_job.is_some() {
            return;
        }
        let document = self.doc.clone();
        let ids = review.ids.clone();
        let revision = review.revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            if worker_cancel.load(Ordering::Acquire) {
                return;
            }
            let result = std::panic::catch_unwind(|| {
                crate::commands::propose_cancellable(
                    &document,
                    &ids,
                    crate::commands::ArtworkCommand::ConvertPolylineToSmoothCurve,
                    &worker_cancel,
                )
            })
            .unwrap_or_else(|_| Err("Smooth-curve conversion worker stopped unexpectedly".into()));
            if !worker_cancel.load(Ordering::Acquire) {
                let _ = tx.send(result);
            }
        });
        self.smooth_curve_job = Some(SmoothCurveJob {
            rx,
            cancel,
            revision,
        });
    }

    fn poll_smooth_curve_review(&mut self, ctx: &egui::Context) {
        let Some(job) = self.smooth_curve_job.as_ref() else {
            return;
        };
        let stale = job.revision != self.revision;
        if stale {
            job.cancel.store(true, Ordering::Release);
            self.smooth_curve_review = None;
        }
        match job.rx.try_recv() {
            Ok(result) => {
                let cancelled = job.cancel.load(Ordering::Acquire);
                self.smooth_curve_job = None;
                self.smooth_curve_review = None;
                if stale {
                    self.fail_notice(
                        "command.notice.failed",
                        localization::text_for(
                            localization::locale_for_preference(self.preferences.display.language),
                            "convert_smooth.stale",
                        ),
                    );
                    return;
                }
                if cancelled {
                    return;
                }
                match result {
                    Ok(proposal) => self.adopt_artwork_proposal(proposal),
                    Err(error) => self.fail_notice("command.notice.failed", error),
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                let cancelled = job.cancel.load(Ordering::Acquire);
                self.smooth_curve_job = None;
                self.smooth_curve_review = None;
                if stale {
                    self.fail_notice(
                        "command.notice.failed",
                        localization::text_for(
                            localization::locale_for_preference(self.preferences.display.language),
                            "convert_smooth.stale",
                        ),
                    );
                } else if !cancelled {
                    self.fail_notice(
                        "command.notice.failed",
                        "Smooth-curve conversion worker stopped unexpectedly",
                    );
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
    }

    fn smooth_curve_review_modal(&mut self, ctx: &egui::Context) {
        if self.smooth_curve_review.is_none() {
            return;
        }
        let mut accept = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::new("convert-smooth-curve-review"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(420.);
                ui.heading(localization::text(ctx, "convert_smooth.title"));
                ui.label(localization::text(ctx, "convert_smooth.description"));
                ui.separator();
                let working = self.smooth_curve_job.is_some();
                if working {
                    ui.spinner();
                }
                ui.horizontal(|ui| {
                    cancel = ui.button(localization::text(ctx, "cancel")).clicked();
                    accept = ui
                        .add_enabled(
                            !working,
                            egui::Button::new(localization::text(ctx, "convert_smooth.confirm")),
                        )
                        .clicked();
                });
            });
        if cancel || response.should_close() {
            self.resolve_smooth_curve_review(false);
        } else if accept {
            self.resolve_smooth_curve_review(true);
        }
    }
    fn drawing_field_or_popup_active(&self, ctx: &egui::Context) -> bool {
        self.drawing_session.is_some()
            && (ctx.memory(|m| m.any_popup_open())
                || ctx
                    .memory(|m| m.focused())
                    .is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some()))
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if Self::toolbar_overflow_owns_keyboard(ctx) {
            return;
        }
        if self.image_editor.is_some() && image_tone_controls::close_open_dither_on_escape(ctx) {
            return;
        }
        if self.transform_escape_held {
            ctx.input_mut(|input| {
                input.events.retain(|event| {
                    if canvas::ends_escape_press(event) {
                        self.transform_escape_held = false;
                    }
                    !self.transform_escape_held
                        || !matches!(
                            event,
                            egui::Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                repeat: true,
                                ..
                            }
                        )
                });
                self.transform_escape_held &= input.focused && input.key_down(Key::Escape);
            });
        }
        if !ctx.input(|input| input.focused)
            || self
                .numeric_edit
                .as_ref()
                .is_some_and(|draft| !self.numeric_draft_current(draft))
        {
            self.cancel_numeric_edit(ctx);
        }
        self.discard_unavailable_quick_recipe(ctx);
        if ctx.input(|input| input.key_pressed(Key::Escape))
            && (self.cancel_numeric_edit(ctx) || self.cancel_quick_recipe(ctx))
        {
            if self.cancel_preview_preparation() {
                self.notice = localization::text(ctx, "preview_progress.cancelling");
            }
            ctx.request_repaint();
            return;
        }
        if self.node_editor.is_none() {
            self.clear_node_orphaned_popups(ctx);
        }
        if machine_splitter::cancel_on_escape(ctx) {
            return;
        }
        if self.chat_owns_project_input() {
            if !ctx.wants_keyboard_input() {
                if Self::plain_key_pressed(ctx, Key::H) {
                    self.tool = Tool::Pan;
                }
                if Self::plain_key_pressed(ctx, Key::V) {
                    self.tool = Tool::Select;
                }
                if Self::plain_key_pressed(ctx, Key::F) {
                    self.fit = true;
                }
            }
            return;
        }
        if (self.text_editor.is_some()
            || self.text_path_editor.is_some()
            || self.code_editor.is_some()
            || self.image_editor.is_some()
            || self.effect_editor.is_some()
            || self.modifier.is_some())
            && form_controls::close_popup_on_escape(ctx)
        {
            return;
        }
        if self.about_open || self.updates.open {
            return;
        }
        if self.recovery_close_error.is_some() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                self.recovery_close_error = None;
            }
            return;
        }
        if self.smooth_curve_review.is_some() {
            return;
        }
        if self.pending.is_some() {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)) {
                self.cancel_pending_project_action(ctx);
            }
            return;
        }
        if self.menu_modal_open() {
            return;
        }
        if self.drawing_field_or_popup_active(ctx) {
            form_controls::close_popup_on_escape(ctx);
            return;
        }
        let (escape_pressed, primary_pressed) = ctx.input(|input| {
            (
                input.key_pressed(Key::Escape),
                input.pointer.primary_pressed(),
            )
        });
        let order_escape_in_canvas = escape_pressed
            && (self.transform_handle_drag_active()
                || (primary_pressed
                    && self.content_placement.is_none()
                    && self.selection_controls_idle()
                    && !self.selected_ids().is_empty()));
        if self.job.is_some() {
            let stop_preparation = if order_escape_in_canvas {
                // Keep the key available to the gesture without delaying the stop request.
                ctx.input(|input| {
                    input.events.iter().any(|event| {
                        matches!(event, egui::Event::Key { key: Key::Escape, pressed: true, modifiers, .. }
                            if modifiers.matches_logically(egui::Modifiers::NONE))
                    })
                })
            } else {
                ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape))
            };
            if stop_preparation {
                self.cancel_preview_preparation();
                self.cancel_artwork_drag();
                self.notice = localization::text(ctx, "preview_progress.cancelling");
                ctx.request_repaint();
                return;
            }
        }
        // Node editing owns keyboard input; completed history has explicit shared admission.
        if self.node_editor.is_some() {
            if !self.node_escape_shortcut(ctx) {
                self.node_history_shortcut(ctx);
            }
            return;
        }
        if self.text_editor.is_none() && self.cad_shortcuts(ctx) {
            return;
        }
        if self.conic.is_some()
            && ctx
                .memory(|m| m.focused())
                .is_none_or(|id| egui::text_edit::TextEditState::load(ctx, id).is_none())
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            self.conic_escape(ctx);
            return;
        }
        if escape_pressed {
            if order_escape_in_canvas {
                if ctx.input(|input| input.events.iter().any(canvas::is_escape_press)) {
                    canvas::defer_workspace_escape(ctx);
                }
                return;
            }
            if self.effect_handle_drag_active() {
                self.cancel_effect_handle_drag();
                return;
            }
            self.escape_workspace();
        }
        // A newly opened draft owns the keys even before egui focuses its field.
        if self.text_editor.is_some() {
            return;
        }
        // egui's broad keyboard predicate includes focused buttons and tabs.
        // Preserve text/numeric editing shortcuts without blocking document commands.
        if ctx
            .memory(|memory| memory.focused())
            .is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some())
        {
            return;
        }
        use crate::native_menu::Action;
        for (key, action) in [
            (Key::N, Action::New),
            (Key::O, Action::Open),
            (Key::W, Action::CloseWindow),
        ] {
            if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, key)) {
                self.dispatch_menu(ctx, action);
            }
        }
        if let Some(save_as) = project_integration::save_shortcut(ctx) {
            self.dispatch_menu(
                ctx,
                if save_as {
                    Action::SaveAs
                } else {
                    Action::Save
                },
            );
        }
        if ctx
            .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::Z))
        {
            self.dispatch_menu(ctx, Action::Redo);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Z)) {
            self.dispatch_menu(ctx, Action::Undo);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::A)) {
            self.dispatch_menu(ctx, Action::SelectAll);
        }
        if ctx
            .input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::D))
        {
            self.dispatch_menu(ctx, Action::AdvancedDuplicate);
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::D)) {
            self.dispatch_menu(ctx, Action::Duplicate);
        }
        if Self::plain_key_pressed(ctx, Key::Backspace) && self.construction_in_progress() {
            if let Some(session) = self.drawing_session.as_mut() {
                if session.replace_object_id().is_none()
                    && !session.is_dragging_handle()
                    && !session.is_dragging_radial()
                    && session.remove_last_source_point().is_ok()
                {
                    self.snap_feedback = None;
                }
            }
        } else if Self::plain_key_pressed(ctx, Key::Delete)
            || Self::plain_key_pressed(ctx, Key::Backspace)
        {
            self.dispatch_menu(ctx, Action::Delete);
        }
        if self.tool_switch_available(ctx) {
            for (key, tool) in [
                (Key::V, Tool::Select),
                (Key::R, Tool::Rectangle),
                (Key::E, Tool::Ellipse),
                (Key::H, Tool::Pan),
            ] {
                if Self::plain_key_pressed(ctx, key) {
                    self.activate_tool(tool);
                }
            }
            for (key, drawing) in [
                (Key::L, crate::drawing::DrawingKind::Line),
                (Key::B, crate::drawing::DrawingKind::BezierPath),
            ] {
                if Self::plain_key_pressed(ctx, key) {
                    self.start_drawing(drawing);
                }
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::M)) {
            self.dispatch_menu(ctx, Action::PreciseMove);
        }
        if Self::plain_key_pressed(ctx, Key::F) {
            self.fit = true
        }
        self.nudge_selection_shortcuts(ctx);
    }
    fn escape_workspace(&mut self) {
        self.cancel_drag();
        self.pending = None;
        self.preview_open = false;
        self.activate_tool(Tool::Select);
    }

    fn plain_key_pressed(ctx: &egui::Context, key: Key) -> bool {
        ctx.input(|input| {
            input.events.iter().any(|event| {
                matches!(event,
            egui::Event::Key { key: event_key, pressed: true, repeat: false, modifiers, .. }
            if *event_key == key && *modifiers == egui::Modifiers::NONE)
            })
        })
    }

    fn delete(&mut self) {
        if !self.selected_ids().is_empty() {
            self.apply_artwork(crate::commands::ArtworkCommand::Delete);
        }
    }
    fn preview_milestone(&self, name: &'static str) {
        if let Some(observation) = &self.preview_observation {
            observation.milestone(name);
        }
    }
}
impl eframe::App for Studio {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        image_tone_controls::route_dither_navigation(ctx, raw_input);
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if !cfg!(test) && self.settings_editor.is_none() && !self.machine_busy() {
            if let Some(key) = self.backup_timer.poll(&self.preferences_path, ctx) {
                self.notice = localization::text(ctx, key);
            }
        }
        let cpu_usage = frame.info().cpu_usage;
        let camera_before = self
            .automation
            .is_some()
            .then_some((self.zoom, self.offset));
        if camera_before.is_some() && ctx.output(|output| output.num_completed_passes == 0) {
            // eframe updates its timing after rendering the whole frame, including extra UI passes.
            let same_viewport = ctx.input(|input| input.raw.viewports.len() == 1);
            let seconds = if same_viewport { cpu_usage } else { None };
            self.transform_motion_frames
                .record_previous_frame(self.frames, seconds);
            self.camera_motion_frames
                .record_previous_frame(self.frames, seconds);
        }
        let previous_frame = cpu_usage.map(|seconds| diagnostic_bridge::FrameObservation {
            cpu_ms: seconds * 1000.,
            transform_drag_active: self.transform_handle_drag_active(),
        });
        self.frames += 1;
        self.poll_live_shape(ctx);
        self.observe_diagnostics();
        self.poll_independence(ctx);
        self.poll_artwork_clipboard(ctx);
        self.poll_calibration_integrity(ctx);
        self.poll_chat(ctx);
        self.poll_machine(ctx);
        self.poll_smooth_curve_review(ctx);
        self.poll_arrangement(ctx);
        self.refresh_daily_preview();
        self.poll(ctx);
        self.poll_source_svg_export(ctx);
        self.poll_pdf_export(ctx);
        self.source_svg_export_ui(ctx);
        self.poll_project_io(ctx);
        self.poll_recent_projects(ctx);
        self.poll_recovery(ctx);
        self.poll_updates(ctx);
        self.poll_export(ctx);
        self.poll_materials(ctx);
        self.begin_selection_read();
        self.poll_system_menu(ctx);
        if !Self::toolbar_overflow_owns_keyboard(ctx) {
            self.artwork_clipboard_events(ctx);
        }
        self.shortcuts(ctx);
        self.dropped_artwork(ctx);
        let viewport_close = ctx.input(|i| i.viewport().close_requested());
        let native_close = crate::native_quit::take_request();
        if self.close_origin.is_some() {
            if viewport_close {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
            if native_close {
                crate::native_quit::cancel();
            }
        } else if native_close {
            self.handle_close_request(ctx, crate::native_quit::QuitOrigin::NativeApplication);
        } else if viewport_close {
            self.handle_close_request(ctx, crate::native_quit::QuitOrigin::Viewport);
        }
        let dirty = self.dirty();
        let title = format!(
            "SparkLine Studio — {}{}",
            self.path
                .as_ref()
                .and_then(|path| path.file_name())
                .and_then(|name| name.to_str())
                .unwrap_or(&self.doc.name),
            if dirty { " *" } else { "" }
        );
        if self.last_window_title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.last_window_title = title;
        }
        self.check_photo();
        self.workspace(ctx);
        if let Some(before) = camera_before {
            self.camera_motion_frames
                .observe_change(before, (self.zoom, self.offset));
        }
        self.end_selection_read();
        self.interruption.track(self.preview_open, ctx);
        self.preview_window(ctx);
        self.interruption.track(self.preview_open, ctx);
        self.live_window(ctx);
        self.poll_job_transfer(ctx);
        self.export_review_modal(ctx);
        self.verification_modal(ctx);
        self.scissors_confirmation_modal(ctx);
        self.smooth_curve_review_modal(ctx);
        self.recovery_review_modal(ctx);
        self.recovery_close_modal(ctx);
        self.bed_monitor(ctx);
        self.photo_dialog(ctx);
        self.settings_editor_modal(ctx);
        self.optimization_modal(ctx);
        self.advanced_duplicate_modal(ctx);
        self.interruption_modal(ctx);
        self.feedback_modal(ctx);
        self.connection_report_modal(ctx);
        self.devices_modal(ctx);
        self.machine_connection_picker_modal(ctx);
        self.machine_operation_modal(ctx);
        self.machine_positions_modal(ctx);
        self.machine_parking_modal(ctx);
        self.machine_tools_modal(ctx);
        self.gcode_editor_modal(ctx);
        self.layer_editor_modal(ctx);
        self.layer_removal_modal(ctx);
        self.material_program_modal(ctx);
        self.symbol_browser_modal(ctx);
        self.workspace_modal(ctx);
        self.calibration_window(ctx);
        self.box_window(ctx);
        self.reference_sheets_window(ctx);
        self.nesting_window(ctx);
        self.variable_text_editor_modal(ctx);
        self.update_notification(ctx);
        self.support_notification(ctx, dirty);
        self.about_modal(ctx);
        self.updates_modal(ctx);
        self.help_modal(ctx);
        self.poll_link_resolution(ctx);
        self.poll_machine(ctx);
        self.poll_code_editor(ctx);
        self.poll_image_editor(ctx);
        self.poll_effect_editor(ctx);
        self.poll_modifier(ctx);
        self.poll_system_paste(ctx);
        self.poll_file_import(ctx);
        self.import_progress_modal(ctx);
        self.pdf_export_ui(ctx);
        self.pending_project_modal(ctx);
        self.air_exit_modal(ctx);
        self.synchronize_system_menu(ctx);
        self.automation(ctx, previous_frame);
        self.observe_recovery(ctx);
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.interruption
            .session
            .phase(crate::diagnostics::interruption::Phase::Shutdown);
        self.cancel_box_editor();
        if let (Some(shared), Some(gl)) = (&self.assembly_renderer, gl) {
            if let Ok(mut renderer) = shared.lock() {
                renderer.destroy(gl);
            }
        }
        self.cancel_nesting_editor();
        crate::native_menu::unregister();
        crate::native_quit::unregister();
        self.interruption.session.finish();
    }
}

#[cfg(test)]
mod interaction_tests {
    use super::*;
    fn input(events: Vec<egui::Event>, modifiers: egui::Modifiers) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            events,
            modifiers,
            ..Default::default()
        }
    }

    #[test]
    fn arrows_use_lossless_nudge_steps_and_leave_focused_controls_alone() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Selection", Geometry::Rectangle, [20., 20.], [4., 5.]);
        app.select_single(Some(id));
        let key = |key, modifiers, repeat| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat,
            modifiers,
        };
        let before = app.doc.clone();
        for (arrow, modifiers, repeat) in [
            (Key::ArrowRight, egui::Modifiers::SHIFT, false),
            (Key::ArrowUp, egui::Modifiers::CTRL, false),
            (Key::ArrowUp, egui::Modifiers::CTRL, true),
            (
                Key::ArrowLeft,
                egui::Modifiers::SHIFT | egui::Modifiers::CTRL,
                false,
            ),
            (Key::ArrowDown, egui::Modifiers::NONE, false),
        ] {
            let _ = ctx.run(
                input(vec![key(arrow, modifiers, repeat)], modifiers),
                |ctx| {
                    app.shortcuts(ctx);
                },
            );
        }
        let actual = app.doc.objects[0].bounds().origin();
        assert!((actual.x - 29.).abs() < 1e-10);
        assert!((actual.y - 20.8).abs() < 1e-10);
        assert_eq!(app.history.undo.len(), 5);
        for _ in 0..5 {
            app.undo_action();
        }
        assert_eq!(app.doc, before);
        app.select_single(Some(id));
        let _ = ctx.run(
            input(
                vec![key(Key::ArrowRight, egui::Modifiers::NONE, false)],
                egui::Modifiers::NONE,
            ),
            |ctx| {
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("another-control")));
                app.shortcuts(ctx);
            },
        );
        assert_eq!(app.doc, before);
    }
    #[test]
    fn fallback_close_shortcut_uses_guarded_dirty_review() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.doc
            .add("Unsaved", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.history.record(before, &app.doc);
        let document = app.doc.clone();
        let modifiers = egui::Modifiers::COMMAND;
        let event = egui::Event::Key {
            key: Key::W,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let _ = ctx.run(input(vec![event], modifiers), |ctx| app.shortcuts(ctx));
        assert_eq!(app.pending.as_deref(), Some("quit"));
        assert_eq!(app.doc, document);
        assert_eq!(app.history.undo.len(), 1);
        app.cancel_close_request();
        assert_eq!(app.doc, document);
    }

    #[test]
    fn fast_drag_is_one_undo_transaction() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.tool = Tool::Rectangle;
        let _ = ctx.run(input(vec![], egui::Modifiers::NONE), |ctx| app.canvas(ctx));
        let m = egui::Modifiers::NONE;
        let events = vec![
            egui::Event::PointerMoved(Pos2::new(150., 150.)),
            egui::Event::PointerButton {
                pos: Pos2::new(150., 150.),
                button: PointerButton::Primary,
                pressed: true,
                modifiers: m,
            },
            egui::Event::PointerMoved(Pos2::new(350., 300.)),
            egui::Event::PointerButton {
                pos: Pos2::new(350., 300.),
                button: PointerButton::Primary,
                pressed: false,
                modifiers: m,
            },
        ];
        let _ = ctx.run(input(events, m), |ctx| app.canvas(ctx));
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.doc.objects[0].size[0] > 10.);
        app.history.undo(&mut app.doc);
        assert!(app.doc.objects.is_empty());
    }
    #[test]
    fn button_focus_allows_document_undo_but_text_focus_keeps_its_history() {
        for text_focus in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let before = app.doc.clone();
            app.doc
                .add("Rect", Geometry::Rectangle, [0., 0.], [20., 20.]);
            app.history.record(before, &app.doc);
            let focus = egui::Id::new("shortcut-focus");
            let mut text = String::from("draft");
            let _ = ctx.run(input(vec![], egui::Modifiers::NONE), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if text_focus {
                        ui.add(egui::TextEdit::singleline(&mut text).id(focus));
                    } else {
                        ui.push_id(focus, |ui| {
                            ui.button("Action").request_focus();
                        });
                    }
                });
                if text_focus {
                    ctx.memory_mut(|memory| memory.request_focus(focus));
                }
            });
            let modifiers = egui::Modifiers::COMMAND;
            let key = egui::Event::Key {
                key: Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let _ = ctx.run(input(vec![key], modifiers), |ctx| app.shortcuts(ctx));
            assert_eq!(app.doc.objects.len(), usize::from(text_focus));
        }
    }

    #[test]
    fn redo_shortcut_is_not_consumed_as_undo() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.doc
            .add("Rect", Geometry::Rectangle, [10., 10.], [20., 20.]);
        app.history.record(before, &app.doc);
        app.history.undo(&mut app.doc);
        let m = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let event = egui::Event::Key {
            key: Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: m,
        };
        let _ = ctx.run(input(vec![event], m), |ctx| app.shortcuts(ctx));
        assert_eq!(app.doc.objects.len(), 1);
        assert!(app.history.redo.is_empty());
    }
    #[test]
    fn empty_history_and_untouched_drag_preserve_revision_and_preview() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 10.], [8., 4.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        let revision = app.revision;
        app.preview_open = true;
        app.preview_revision = Some(revision);
        app.undo_action();
        app.redo_action();
        app.begin_artwork_drag(Pos2::new(100., 100.), [10., 10.], id, None);
        app.cancel_drag();
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert_eq!(app.preview_revision, Some(revision));
        assert!(app.preview_open);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn node_draft_owns_document_keyboard_shortcuts() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 10.], [30., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        let before = app.doc.clone();
        let revision = app.revision;
        for (key, modifiers) in [
            (Key::Delete, egui::Modifiers::NONE),
            (Key::R, egui::Modifiers::NONE),
            (Key::L, egui::Modifiers::NONE),
            (Key::B, egui::Modifiers::NONE),
            (Key::A, egui::Modifiers::COMMAND),
            (Key::D, egui::Modifiers::COMMAND),
            (Key::Z, egui::Modifiers::COMMAND),
        ] {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let _ = ctx.run(input(vec![event], modifiers), |ctx| app.shortcuts(ctx));
            assert!(app.node_editor.is_some());
            assert_eq!(app.doc, before);
            assert_eq!(app.revision, revision);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn workspace_history_refits_topology_but_preserves_artwork_camera() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.fit = false;
        let before = app.doc.clone();
        app.doc.add_job("Second").unwrap();
        app.history.record(before.clone(), &app.doc);
        app.undo_action();
        assert!(app.fit);
        assert_eq!(app.doc, before);
        app.fit = false;
        let before = app.doc.clone();
        app.doc
            .add("Rectangle", Geometry::Rectangle, [10., 10.], [30., 20.]);
        app.history.record(before, &app.doc);
        let camera = (app.zoom, app.offset);
        app.undo_action();
        assert!(!app.fit);
        assert_eq!((app.zoom, app.offset), camera);
    }
}
