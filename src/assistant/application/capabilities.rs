//! Small explicit family inventory: registered support, not a GUI/reflection registry.
use serde_json::{json, Value};

pub struct Family {
    pub name: &'static str,
    pub summary: &'static str,
    pub available: bool,
    pub reason: Option<&'static str>,
}
pub const FAMILIES: &[Family] = &[
    Family {name:"planning",summary:"Optional observed task plan, dependencies and objective native checks; reply task metadata, not document commands",available:true,reason:None},
    Family {name:"artwork",summary:"Artwork creation, editing, arrangement and selection",available:true,reason:None},
    Family {name:"workspace",summary:"Document Snap (query:snapping/set_snapping), active Job path optimization (query:optimization/set_optimization), non-processing reference sheets (query:reference_sheets), Page-local two-point measurement; Job/Page lifecycle and artwork relocation",available:true,reason:None},
    Family {name:"measurements",summary:"Read-only native object measurements, two-object contour distance and explicit Page-local point distance/deltas/angle; no document mutation",available:true,reason:None},
    Family {name:"layers",summary:"Job-local layer lifecycle, activation and independent processing output/display visibility",available:true,reason:None},
    Family {name:"symbols",summary:"Installed catalog search and symbol insertion",available:true,reason:None},
    Family {name:"content",summary:"Editable QR/Code128 creation and update; text/images have separate families",available:true,reason:None},
    Family {name:"drawing",summary:"Editable line/polyline/polygon/arcs/Bezier/B-spline creation and update",available:true,reason:None},
    Family {name:"series",summary:"Text/Code series and canonical pasted/admitted dataset replacement; native tracked ownership and explicit conflict decisions",available:true,reason:None},
    Family {name:"copies",summary:"Native linked clones, linear/radial/path arrays and offsets; explicit update, unlink and exact cached-subpath independence",available:true,reason:None},
    Family {name:"images",summary:"Native nondestructive image edits/import, outline, centerline and palette-based color-region/shared-outline tracing; image_palette read observes native colors, vision handles visual preview",available:true,reason:None},
    Family {name:"text_path",summary:"Editable text attachment, explicit guide refresh, source/options update and detach",available:true,reason:None},
    Family {name:"text",summary:"Editable outline and single-line text; bundled/document fonts, admitted system fonts",available:true,reason:None},
    Family {name:"geometry",summary:"Native Union/Difference/Intersection/Xor and free offsets (boolean_artwork/offset_artwork); native all/single corner rounding and verified existing fillet radius changes (round_corners/round_corner, radius_mm; read corners), node/handle edits, cross-object join, native manual bridge anchors (set_manual_bridges), segment split, stretch and trim/extend; effects have a separate family",available:true,reason:None},
    Family {name:"effects",summary:"Native nondestructive ordered effect-stack update, bypass and original-source restoration",available:true,reason:None},
    Family {name:"calibration",summary:"Native offline calibration/test coupons with native defaults for unspecified size/mode/labels: use valid defaults and execute, not unnecessary questions. Exact recipes, source groups and integrity-verified regeneration; read calibration query:new or new:<kind>, then current group definition; no machine operation or invented observations",available:true,reason:None},
    Family {name:"boxes",summary:"Canonical full native box generation and original-family/copy refresh; complete native parameters loaded lazily",available:true,reason:None},
    Family {name:"nesting",summary:"Native verified nesting with canonical copies/moves, explicit partial layouts and host progress/Stop/Cancel",available:true,reason:None},
    Family {name:"advanced",summary:"Legacy aggregate; use the explicit nesting, boxes and effects families",available:false,reason:Some("This legacy aggregate has no commands; native AI adapters are available in nesting, boxes and effects")},
    Family {name:"preparation",summary:"Native preparation controls/plan/report, Preview and reviewed explicit-path G-code export; no machine operation",available:true,reason:None},
    Family {name:"materials",summary:"Native catalog discovery and canonical family apply/link/refresh/unlink; no catalog writes or machine execution",available:true,reason:None},
    Family {name:"processing",summary:"Canonical native processing stage/program edits; materials and preparation use separate families",available:true,reason:None},
    Family {name:"svg",summary:"Native f64 generated vector SVG import with explicit dimensions, owner and tolerance",available:true,reason:None},
    Family {name:"python",summary:"Internal Python automation on a private draft with canonical automatic Apply/Undo; Monty subset",available:true,reason:None},
    Family {name:"plugins",summary:"User plugins and opt-in automations",available:false,reason:Some("Plugin execution and event adapters are not implemented yet")},
    Family {name:"vision",summary:"Reference images and revision-scoped visual_preview with source IDs and f64 bounds; connection support checked separately",available:true,reason:None},
    Family {name:"preferences",summary:"Non-secret display, panel layout and new-project/new-Job defaults; native persisted settings, not artwork Undo",available:true,reason:None},
    Family {name:"file_io",summary:"Explicit project inspect/open/save and native SVG import/export. Read file_io for current path and requirements; opening ends this document exchange. Retained G-code export is in preparation",available:true,reason:None},
    Family {name:"machine",summary:"Physical machine operation",available:false,reason:Some("Physical machine operation remains operator-owned; AI command execution is excluded")},
];
pub fn get(name: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.name == name)
}
pub fn describe(family: &Family) -> Value {
    json!({"family":family.name,"summary":family.summary,"available":family.available,"reason":family.reason,"availability_scope":"Registered adapter support; target IDs, ownership and current editor state are validated separately"})
}
pub fn catalog() -> Value {
    json!({"families":FAMILIES.iter().map(describe).collect::<Vec<_>>(),"instructions":"Read capabilities with query set to an available family to load its schemas"})
}

/// One source of family ownership for schema projection and discovery.
pub fn operation_family(kind: &str) -> Option<&'static str> {
    match kind {
        "import_svg" => Some("svg"),
        "artwork" | "select_artwork" | "create_shape" | "translate_artwork" => Some("artwork"),
        "workspace" | "create_job" | "create_page" | "activate_page" => Some("workspace"),
        "activate_layer"
        | "update_layer"
        | "create_layer"
        | "rename_layer"
        | "reorder_layer"
        | "remove_unused_layer"
        | "assign_layer" => Some("layers"),
        "insert_symbol" => Some("symbols"),
        "create_code" | "update_code" => Some("content"),
        "create_drawing" | "update_drawing" => Some("drawing"),
        "edit_nodes" | "edit_path" | "boolean_artwork" | "offset_artwork" => Some("geometry"),
        "update_effects" => Some("effects"),
        "generate_calibration" => Some("calibration"),
        "generate_box" => Some("boxes"),
        "nest_artwork" => Some("nesting"),
        "edit_processing" => Some("processing"),
        "edit_material" => Some("materials"),
        "processing" => Some("preparation"),
        "preferences" => Some("preferences"),
        "file_operation" => Some("file_io"),
        "create_text" | "update_text" => Some("text"),
        "create_image"
        | "update_image"
        | "import_image_attachment"
        | "trace_image"
        | "trace_image_centerline"
        | "trace_image_colors" => Some("images"),
        "create_series"
        | "update_series"
        | "import_series_attachment"
        | "import_series_data"
        | "edit_series_data"
        | "refresh_series_sources"
        | "detach_series" => Some("series"),
        "create_copies" | "update_copies" | "unlink_copies" | "explode_copies" => Some("copies"),
        "attach_text_to_path" | "update_text_on_path" | "detach_text_from_path" => {
            Some("text_path")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn discovery_has_one_authoritative_entry_per_family() {
        let mut names = std::collections::HashSet::new();
        for family in super::FAMILIES {
            assert!(
                names.insert(family.name),
                "Duplicate capability: {}",
                family.name
            );
        }
    }
}
