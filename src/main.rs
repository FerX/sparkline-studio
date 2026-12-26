#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod array_independence;
mod artwork_clipboard;
pub mod assistant;
pub mod assistant_secrets;
mod benchmark;
mod box_copy_host;
mod box_family_host;
mod box_history;
mod box_host;
mod box_marking;
mod box_material_mesh;
mod box_presets;
mod box_reference_sheet;
mod cad;
pub mod calibration;
mod calibration_integrity;
mod calibration_processing;
mod carton_host;
mod carton_presets;
mod commands;
pub mod common_line;
mod conic_construction;
pub mod corner_rounding;
mod curve_flatten;
pub mod curve_sampling;
pub mod cut_settings;
mod diagnostics;
mod display_curves;
mod document;
pub mod drawing;
pub mod effect_handles;
pub mod effect_stack;
pub mod effects;
pub mod fill;
pub mod font_catalog;
pub mod gcode_import;
pub mod generators;
mod geometry;
pub mod geometry_read_cache;
pub mod geometry_services;
mod grbl_syntax;
pub mod image_tools;
pub mod job_layers;
pub mod layer_defaults;
mod layout_snapping;
pub mod lbrn_import;
pub mod linked_artwork;
pub mod machine;
pub mod material_contract;
pub mod material_operations;
pub mod material_storage;
pub mod materials;
pub mod measurement;
mod native_fixtures;
mod native_menu;
mod native_quit;
mod nesting_host;
mod nesting_settings;
pub mod nodes;
pub mod offset_fill;
mod page_division;
pub mod palette;
pub mod path_array;
pub mod path_contacts;
pub mod path_editing;
pub mod path_optimization;
pub mod pattern_path;
mod pdf_export;
mod pdf_io;
pub mod placement;
pub mod plan_export;
mod polyhedron_host;
pub mod preferences;
mod preview;
mod process_window;
pub mod processing;
pub mod project_recovery;
pub mod project_storage;
mod recent_projects;
pub mod reference_points;
pub mod rotation;
pub mod scissors_join;
pub mod shape_blend;
mod snap_centers;
mod snap_settings;
pub mod source_export;
mod svg_centers;
mod svg_io;
pub mod symbols;
pub mod text;
pub mod text_on_path;
mod updates;
pub mod variable_text;
#[cfg(any(windows, test))]
mod windows_rendering;
pub mod workspace_canvas;
use app::Studio;
use eframe::egui;
use std::path::PathBuf;

const BUILD_REVISION: &str = include_str!("../BUILD_REVISION");
const BUILD_IDENTITY: &str = concat!(
    "SPARKLINE_BUILD_REVISION=",
    include_str!("../BUILD_REVISION")
);

fn main() -> eframe::Result {
    {
        // A CLI started by the chat runs this as its stdio MCP server; no window.
        let args: Vec<String> = std::env::args().collect();
        if args
            .iter()
            .any(|arg| arg == assistant::chat_read_door::RELAY_FLAG)
        {
            std::process::exit(assistant::chat_read_door::run_relay(&args));
        }
    }
    #[cfg(windows)]
    windows_rendering::prepare_process();
    diagnostics::install_panic_hook();
    let args: Vec<_> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!(
            "SparkLine Studio {} (build {})",
            env!("CARGO_PKG_VERSION"),
            BUILD_REVISION.trim()
        );
        println!("{}", BUILD_IDENTITY.trim());
        return Ok(());
    }
    if let Some(index) = args.iter().position(|arg| arg == "--write-native-fixtures") {
        let Some(directory) = args.get(index + 1).filter(|value| !value.starts_with('-')) else {
            eprintln!("--write-native-fixtures requires a new output directory");
            std::process::exit(2);
        };
        match native_fixtures::write(std::path::Path::new(directory)) {
            Ok(receipt) => println!(
                "Wrote {} verified projects to {}; oracle: {}",
                receipt.project_files.len(),
                receipt.directory.display(),
                receipt.oracle_path.display()
            ),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--qualify-effects") {
        if let Err(error) = benchmark::run_effects(&args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--qualify-artwork") {
        if let Err(error) = benchmark::run_artwork(&args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--benchmark-preview-detail") {
        if let Err(error) = benchmark::run_preview_detail(&args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--benchmark") {
        if let Err(error) = benchmark::run(&args) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if updates::redirect(&args) {
        return Ok(());
    }
    let demo = args.iter().any(|a| a == "--demo");
    let automation = args
        .iter()
        .position(|a| a == "--automation-dir")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    if let Some(p) = &automation {
        std::fs::create_dir_all(p).expect("automation directory");
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SparkLine Studio")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icons/SparkLine.png"))
                    .expect("Embedded SparkLine application icon"),
            )
            .with_inner_size([1280., 820.])
            .with_maximized(automation.is_some())
            .with_min_inner_size([900., 450.]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    #[cfg(windows)]
    let created = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(windows)]
    let created_in_callback = created.clone();
    let after_close = updates::AfterClose::default();
    let restart = after_close.clone();
    if preferences::transfer::journal::recover(&Studio::preferences_for(&args)).is_err() {
        rfd::MessageDialog::new().set_title("SparkLine Studio")
            .set_description("Profile recovery could not finish. Close other copies of SparkLine and check write access before restarting.")
            .set_level(rfd::MessageLevel::Error).show();
        return Ok(());
    }
    let session = diagnostics::interruption::Session::start(&Studio::preferences_for(&args));
    let marker = session.handle();
    let result = eframe::run_native(
        "SparkLine Studio",
        options,
        Box::new(move |cc| {
            #[cfg(windows)]
            created_in_callback.store(true, std::sync::atomic::Ordering::Relaxed);
            let mut studio = Studio::new(cc, demo, automation);
            studio.attach_session(session);
            studio.initialize_updates(restart);
            Ok(Box::new(studio))
        }),
    );
    if result.is_ok() {
        if let Some(file) = marker {
            let _ = file.set_len(0);
        }
        after_close.run();
    }
    #[cfg(windows)]
    return windows_rendering::finish(result, created.load(std::sync::atomic::Ordering::Relaxed));
    #[cfg(not(windows))]
    result
}
