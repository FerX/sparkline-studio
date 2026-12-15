//! Project-owned SVG icons and small original fallback paths for the standalone host.
use super::*;

fn source(key: &str) -> String {
    let project_svg = match key {
        "array-linear" => Some(include_str!("../../assets/icons/freecad/Draft_Array.svg")),
        "array-radial" => Some(include_str!(
            "../../assets/icons/freecad/Draft_PolarArray.svg"
        )),
        "array-path" => Some(include_str!(
            "../../assets/icons/freecad/Draft_PathArray.svg"
        )),
        "action-new" => Some(include_str!("../../assets/icons/action-new.svg")),
        "action-open" => Some(include_str!("../../assets/icons/action-open.svg")),
        "action-save" => Some(include_str!("../../assets/icons/action-save.svg")),
        "frame-rectangle" => Some(include_str!("../../assets/icons/frame-rectangle.svg")),
        "frame-hull" => Some(include_str!("../../assets/icons/frame-hull.svg")),
        "head-pin" => Some(include_str!("../../assets/icons/head-pin.svg")),
        "action-close" => Some(include_str!("../../assets/icons/action-close.svg")),
        "action-import" => Some(include_str!("../../assets/icons/action-import.svg")),
        "action-cut" => Some(include_str!("../../assets/icons/action-cut.svg")),
        "action-copy" => Some(include_str!("../../assets/icons/action-copy.svg")),
        "action-paste" => Some(include_str!("../../assets/icons/action-paste.svg")),
        "action-undo" => Some(include_str!("../../assets/icons/action-undo.svg")),
        "action-redo" => Some(include_str!("../../assets/icons/action-redo.svg")),
        "action-rotate" | "node-angle" => {
            Some(include_str!("../../assets/icons/action-rotate.svg"))
        }
        "action-rotation-reset" => {
            Some(include_str!("../../assets/icons/action-rotation-reset.svg"))
        }
        "sparkline" => Some(include_str!("../../assets/icons/sparkline.svg")),
        "new" => Some(include_str!("../../assets/icons/job.svg")),
        "import-image" => Some(include_str!("../../assets/icons/image.svg")),
        "fit-page" => Some(include_str!("../../assets/icons/view-zoom-page.svg")),
        "fit-all" => Some(include_str!("../../assets/icons/view-fit-all.svg")),
        "zoom-in" => Some(include_str!("../../assets/icons/view-zoom-in.svg")),
        "zoom-out" => Some(include_str!("../../assets/icons/view-zoom-out.svg")),
        "pan" => Some(include_str!("../../assets/icons/view-pan.svg")),
        "top" => Some(include_str!("../../assets/icons/view-top.svg")),
        "measure" => Some(include_str!("../../assets/icons/measure.svg")),
        "settings" | "theme" => Some(include_str!("../../assets/icons/settings.svg")),
        "note" => Some(include_str!("../../assets/icons/note.svg")),
        "preview" => Some(include_str!("../../assets/icons/preview.svg")),
        "offset" => Some(include_str!("../../assets/icons/artwork-offset.svg")),
        "boolean" => Some(include_str!("../../assets/icons/planar-tools.svg")),
        "edit" => Some(include_str!("../../assets/icons/edit-artwork.svg")),
        "trim" | "node-trim" => Some(include_str!("../../assets/icons/scissors.svg")),
        "codes" => Some(include_str!("../../assets/icons/codes.svg")),
        "test" => Some(include_str!("../../assets/icons/test-lab.svg")),
        "box" => Some(include_str!("../../assets/icons/box.svg")),
        "nesting" => Some(include_str!("../../assets/icons/nesting.svg")),
        "deform" => Some(include_str!("../../assets/icons/deform.svg")),
        "fit-bounds" => Some(include_str!("../../assets/icons/fit-bounds.svg")),
        "cut" => Some(include_str!("../../assets/icons/cut.svg")),
        "laser-view" => Some(include_str!("../../assets/icons/laser-view.svg")),
        "text" => Some(include_str!("../../assets/icons/text.svg")),
        "symbols" => Some(include_str!("../../assets/icons/symbols.svg")),
        "duplicate" => Some(include_str!("../../assets/icons/duplicate.svg")),
        "align" => Some(include_str!("../../assets/icons/align.svg")),
        "mirror-horizontal" => Some(include_str!("../../assets/icons/mirror-horizontal.svg")),
        "mirror-vertical" => Some(include_str!("../../assets/icons/mirror-vertical.svg")),
        _ => None,
    };
    if let Some(svg) = project_svg {
        return svg.to_owned();
    }

    let path = match key {
        "duplicate-advanced" => "M10 5H4v19h5 M15 5h7v4 M12 9h16v18H12z M16 18h8 M20 14v8",
        "joinery" => "M3 4H29V10H24V15H19V10H13V15H8V10H3Z M3 16H6V21H15V16H17V21H26V16H29V28H3Z",
        "cad" => "M16 2v3 M12 9a4 4 0 1 1 8 0a4 4 0 1 1-8 0 M14 13L6 29 M18 13l8 16 M4 17q12 11 24 0 M22 17l4 7",
        "position-reference" => "M5 5h22v22H5z M16 10v12 M10 16h12",
        "artwork-to-head" => "M3 20h9v9H3z M12 20l9-9 M17 11h4v4 M23 2v5 M23 13v5 M15 10h4 M27 10h4 M19 10a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
        // Original alignment diagrams, sharing all toolbar semantic paint roles.
        "arrangement-0" => "M5 3v26 M9 7h17v6H9z M9 19h10v6H9z",
        "arrangement-1" => "M16 2v28 M5 7h22v6H5z M10 19h12v6H10z",
        "arrangement-2" => "M27 3v26 M5 7h18v6H5z M13 19h10v6H13z",
        "arrangement-3" => "M3 5h26 M7 9h6v17H7z M19 9h6v10h-6z",
        "arrangement-4" => "M2 16h28 M7 5h6v22H7z M19 10h6v12h-6z",
        "arrangement-5" => "M3 27h26 M7 5h6v18H7z M19 13h6v10h-6z",
        "arrangement-6" => "M16 2v28 M2 16h28 M6 9h20v14H6z M11 5h10v22H11z",
        "arrangement-7" => "M5 3v26 M16 3v26 M27 3v26 M2 10h6v12H2z M12 7h8v18h-8z M24 10h6v12h-6z",
        "arrangement-8" => "M3 5h26 M3 16h26 M3 27h26 M10 2h12v6H10z M7 12h18v8H7z M10 24h12v6H10z",
        "arrangement-9" => "M5 8h22v7H5z M5 20h22v7H5z M5 2v4 M27 2v4 M5 4h22",
        "arrangement-10" => "M8 5h7v22H8z M20 5h7v22h-7z M2 5h4 M2 27h4 M4 5v22",
        "arrangement-11" => "M2 7h5v18H2z M13 4h6v24h-6z M25 7h5v18h-5z M8 16h4 M20 16h4",
        "arrangement-12" => "M7 2h18v5H7z M4 13h24v6H4z M7 25h18v5H7z M16 8v4 M16 20v4",
        "arrangement-13" => "M2 4h6v24H2z M24 4h6v24h-6z M10 16h12 M12 13l-3 3 3 3 M20 13l3 3-3 3",
        "arrangement-14" => "M4 2h24v6H4z M4 24h24v6H4z M16 10v12 M13 12l3-3 3 3 M13 20l3 3 3-3",
        "tab-layers" => "M3 11 16 4l13 7-13 7z M3 17l13 7 13-7 M3 23l13 7 13-7",
        "tab-materials" => "M3 5h10l3 3 3-3h10v23H19l-3 3-3-3H3z M16 8v22 M6 11h6 M20 11h6 M6 17h6 M20 17h6",
        "chat-sparkles" => "M17 4l3.5 8.5L29 16l-8.5 3.5L17 28l-3.5-8.5L5 16l8.5-3.5z M6 2v8 M2 6h8 M27 24v6 M24 27h6",
        "chat-history" => "M5 12a12 12 0 1 1 0 9 M5 4v8h8 M17 8v9l6 4",
        "chat-add" => "M16 5v22 M5 16h22",
        "chat-microphone" => "M12 7a4 4 0 0 1 8 0v9a4 4 0 0 1-8 0z M8 14v2a8 8 0 0 0 16 0v-2 M16 24v5 M11 29h10",
        "chat-attach" => "M12 22 23 11a4 4 0 0 0-6-6L5 17a7 7 0 0 0 10 10l13-13 M10 20 21 9",
        "chat-submit" => "M16 25V7 M8 15l8-8 8 8",
        "chat-stop" => "M9 9h14v14H9z",
        "chat-send" => "M4 5l25 11L4 27l5-11z M9 16h20",
        "grid" => "M5 5h22v22H5z M5 12h22 M5 20h22 M12 5v22 M20 5v22",
        "file-fills" => "M5 5h22v22H5z M5 13l8-8 M5 21 21 5 M5 27 27 5 M13 27l14-14 M21 27l6-6",
        "snap" => "M6 5v12a10 10 0 0 0 20 0V5h-6v12a4 4 0 0 1-8 0V5z M6 11h6 M20 11h6",
        "help" => "M10 10a6 6 0 1 1 12 0c0 5-6 5-6 10 M16 25v2",
        "info" => "M16 5a11 11 0 1 0 0 22 11 11 0 1 0 0-22 M16 10v1 M16 15v8",
        "gcode" => "M11 7 3 16l8 9 M21 7l8 9-8 9 M18 4l-4 24",
        "close" => "M7 7l18 18 M25 7 7 25",
        "copy" => "M4 4h16v18H4z M20 10h8v18H12v-6",
        "paste" => "M11 5h10v5H11z M11 7H5v22h22V7h-6 M10 16h12 M10 22h9",
        "fullscreen" => "M4 12V4h8 M20 4h8v8 M28 20v8h-8 M12 28H4v-8",
        "fullscreen-exit" => "M12 4v8H4 M28 12h-8V4 M20 28v-8h8 M4 20h8v8",
        "panel-detach" => "M3 10h19v19H3z M10 3h19v19 M17 3h12v12 M29 3 15 17",
        "select-all" => "M3 10V3h7 M22 3h7v7 M29 22v7h-7 M10 29H3v-7 M9 10h14v12H9z",
        "snap-endpoint" => "M5 25 25 5 M21 1h8v8h-8z",
        "snap-midpoint" => "M3 27 27 3 M12 12h8v8h-8z",
        "snap-center" => "M16 3a13 13 0 1 0 0 26a13 13 0 1 0 0-26 M16 10v12 M10 16h12",
        "snap-intersection" => "M4 4l24 24 M4 28 28 4 M12 12h8v8h-8z",
        "snap-perpendicular" => "M4 4v24h24 M4 20h8v8",
        "snap-tangent" => "M8 8a11 11 0 1 0 16 16 M3 29 29 3",
        "snap-nearest" => "M3 26Q16 0 29 26 M16 10v10 M12 16l4 4 4-4",
        "snap-bbox-corners" => "M4 11V4h7 M21 4h7v7 M28 21v7h-7 M11 28H4v-7",
        "snap-bbox-edges" => "M4 4h24v24H4z M12 2h8v4h-8z",
        "snap-bbox-midpoints" => "M4 4h24v24H4z M14 2h4v4h-4z M26 14h4v4h-4z M14 26h4v4h-4z M2 14h4v4H2z",
        "snap-bbox-center" => "M4 4h24v24H4z M16 10v12 M10 16h12",
        "snap-page-edges" => "M8 3h12l6 6v20H8z M20 3v7h6 M3 16h10 M9 12l4 4-4 4",
        "snap-page-center" => "M8 3h12l6 6v20H8z M20 3v7h6 M17 13v10 M12 18h10",
        "snap-grid" => "M4 4h24v24H4z M12 4v24 M20 4v24 M4 12h24 M4 20h24",
        "triangle" => "M16 3 29 28H3z",
        "pentagon" => "M16 3 29 12 24 28H8L3 12z",
        "hexagon" => "M9 4h14l7 12-7 12H9L2 16z",
        "bspline-periodic" => "M4 19C2 5 24 0 28 13S16 31 9 24 2 26 4 19z M2 17h4v4H2z M26 11h4v4h-4z",
        "node-corner" => "M4 26 16 8l12 18 M13 5h6v6h-6z",
        "node-smooth" => "M3 24C10 24 8 8 16 8S22 24 29 24 M10 8h12 M13 5h6v6h-6z",
        "node-symmetric" => "M3 24C9 24 9 8 16 8S23 24 29 24 M4 8h24 M13 5h6v6h-6z M4 5v6 M28 5v6",
        "node-insert" => "M3 24Q16 0 29 24 M14 12h4v4h-4z M23 3v8 M19 7h8",
        "node-midpoint" => "M3 16h26 M3 13v6 M29 13v6 M13 13h6v6h-6z",
        "nodes" => "M5 24C8 3 21 29 27 6 M3 22h4v4H3z M25 4h4v4h-4z M12 14h5v5h-5z",
        "edit-geometry" => "M4 7h24v20H4z M4 17l8-8 9 10 7-5 M10 7v6 M7 10h6",
        "codes-variable" => "M4 5h24v22H4z M8 11l3 10 3-10 M18 12h5 M18 18h5 M18 24h3",
        "path-join" => "M3 8h7l6 8 6-8h7 M3 25h7l6-9 6 9h7 M13 13h6v6h-6z",
        "path-split" => "M3 8h8l4 5 M17 19l4 6h8 M5 27 27 5 M13 13h6v6h-6z",
        "path-stretch" => "M3 16h26 M7 12l-4 4 4 4 M25 12l4 4-4 4 M10 6v20 M22 6v20",
        "trim-extend" | "node-extend" => "M3 9h22 M22 4v24 M6 27 29 3 M3 24h7v5",
        "bridges" => "M3 8h11 M18 8h11 M29 8v20H3V8 M12 4v8 M20 4v8",
        "clone" => "M3 5h14v14H3z M15 17h14v12H15z M22 3v8 M18 7h8",
        "array-linear" => "M3 11h7v11H3z M13 11h7v11h-7z M23 11h7v11h-7z M3 5h27",
        "array-radial" => "M16 3v5 M16 24v5 M3 16h5 M24 16h5 M9 9l-4-4 M23 23l4 4 M9 23l-4 4 M23 9l4-4 M12 12h8v8h-8z",
        "array-path" => "M3 24Q15-4 29 14 M3 22h5v5H3z M13 9h5v5h-5z M24 12h5v5h-5z",
        "offset-linked" => "M4 11Q16-3 28 11 M4 25Q16 11 28 25 M13 11l6 9 M10 15l7-5 M14 22l7-5",
        "link-edit" => "M3 20l7-7 5 5-7 7z M17 9l6-6 5 5-6 6 M14 27l10-12 4 3-10 12z",
        "link-source" => "M5 18l7-7 5 5-7 7z M16 10l7-7 5 5-7 7z M4 7h9 M4 7l4-4 M4 7l4 4",
        "link-guide" => "M3 26Q9 5 29 5 M3 13l5-5 5 5-5 5z M20 22l5-5 5 5-5 5z",
        "link-detach" => "M3 12l7-7 5 5-7 7z M17 22l7-7 5 5-7 7z M13 14l6 4 M17 4l3 6 M6 22l3 6",
        "boolean-union" => "M3 3h17v9h9v17H12v-9H3z",
        "boolean-difference" => "M3 3h17v9h-8v8H3z M16 16h13v13H16z",
        "boolean-intersection" => "M3 3h17v17H3z M12 12h17v17H12z M13 13h6v6h-6z M13 16h6",
        "boolean-xor" => "M3 3h17v9h-8v8H3z M20 12h9v17H12v-9h8z",
        "corners" => "M4 28V13a9 9 0 0 1 9-9h15 M12 28V15a3 3 0 0 1 3-3h13",
        "separate-contours" => "M3 3h12v12H3z M17 17h12v12H17z M19 7h8 M23 3v8",
        "convert-path" => "M5 5h22v22H5z M3 3h5v5H3z M24 24h5v5h-5z M5 16Q16 3 27 16",
        "rotate-cw" => "M7 10a11 11 0 1 0 18 0 M19 10h7V3",
        "rotate-ccw" => "M25 10a11 11 0 1 1-18 0 M13 10H6V3",
        "align-left" => "M4 3v26 M9 7h18v6H9z M9 20h11v6H9z",
        "align-hcenter" => "M16 2v28 M4 6h24v6H4z M10 20h12v6H10z",
        "align-right" => "M28 3v26 M4 7h18v6H4z M11 20h11v6H11z",
        "align-top" => "M3 4h26 M7 9h6v18H7z M20 9h6v11h-6z",
        "align-vcenter" => "M2 16h28 M6 4h6v24H6z M20 10h6v12h-6z",
        "align-bottom" => "M3 28h26 M7 4h6v18H7z M20 11h6v11h-6z",
        "align-centers" => "M16 2v28 M2 16h28 M6 8h20v16H6z M11 11h10v10H11z",
        "distribute-h" => "M3 5v22 M29 5v22 M7 10h5v12H7z M20 10h5v12h-5z M15 8h2v16h-2z",
        "distribute-v" => "M5 3h22 M5 29h22 M10 7h12v5H10z M10 20h12v5H10z M8 15h16v2H8z",
        "equal-width" => "M4 9h9v19H4z M19 17h9v11h-9z M4 4h24 M8 1 4 4l4 3 M24 1l4 3-4 3",
        "equal-height" => "M9 4h19v9H9z M17 19h11v9H17z M4 4v24 M1 8l3-4 3 4 M1 24l3 4 3-4",
        "nudge-left" => "M28 16H5 M12 9l-7 7 7 7",
        "nudge-right" => "M4 16h23 M20 9l7 7-7 7",
        "nudge-up" => "M16 28V5 M9 12l7-7 7 7",
        "nudge-down" => "M16 4v23 M9 20l7 7 7-7",
        "machine-home" => "M3 14 16 3l13 11 M6 12v17h20V12 M12 29V18h8v11",
        "optimization" => "M3 24h6V6h7v20h7V9h6 M2 3h28",
        "pages" => "M3 9h19v20H3z M9 3h20v20h-7 M7 15h11 M7 21h11",
        "unplaced" => "M4 5h24v22H4z M10 10h12v6H10z M16 16v12 M12 24l4 4 4-4",
        "arrange-pages" => "M3 4h11v9H3z M18 4h11v9H18z M3 19h11v9H3z M18 19h11v9H18z M16 2v28",
        "layer-speed" => "M5 24C-1 2 33 2 27 24 M16 18l7-9 M18 18a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
        "layer-power" => "M18 3 7 17h9l-3 12L26 13h-9z",
        "layer-show" => "M3 16Q16-2 29 16Q16 34 3 16z M21 16a5 5 0 1 0-10 0a5 5 0 1 0 10 0",
        "air-assist" => "M3 11h15a4 4 0 1 0-4-4 M3 16h22a4 4 0 1 0-4-4 M6 21h12a4 4 0 1 1-4 4",
        "layer-output" => "M10 3h12v8H10z M12 11l4 5 4-5 M16 18v11 M16 18 6 26 M16 18l10 8",
        "play" => "M10 5 26 16 10 27z",
        "pause" => "M9 5h4v22H9z M19 5h4v22h-4z",
        "previous-motion" => "M25 5 13 16l12 11 M15 5 3 16l12 11",
        "next-motion" => "M7 5l12 11L7 27 M17 5l12 11-12 11",
        "first" => "M6 5v22 M25 5 10 16l15 11z",
        "last" => "M26 5v22 M7 5l15 11L7 27z",
        "console" => "M3 5h26v22H3z M8 11l5 5-5 5 M17 22h7",
        "macros" => "M6 3h15l6 6v20H6z M21 3v7h6 M17 12l-6 9h6l-2 6 9-11h-7z",
        "diagnostics" => "M3 6h26v21H3z M5 18h5l3-8 5 14 3-9h6",
        "connection-link" => "M13 10l4-4a6 6 0 0 1 9 9l-4 4 M19 22l-4 4a6 6 0 0 1-9-9l4-4 M11 21l10-10",
        "devices" => "M11 3v8 M21 3v8 M8 11h16v5a8 8 0 0 1-16 0z M16 24v5",
        "open" => "M3 9h9l3 3h14l-4 15H3z M3 9V5h9l3 4",
        "save" => "M5 4h20l3 3v21H4V4z M10 4v9h12V4 M9 28V18h14v10",
        "import-svg" => "M5 3h15l7 7v19H5z M20 3v8h7 M8 23C10 10 21 30 24 16",
        "export" => "M16 4v18 M10 10l6-6 6 6 M5 21v7h22v-7",
        "undo" => "M13 8 5 15l8 7 M6 15h11c7 0 10 4 10 11",
        "redo" => "m19 8 8 7-8 7 M26 15H15C8 15 5 19 5 26",
        "distribute" => "M3 5v22 M29 5v22 M7 10h5v12H7z M20 10h5v12h-5z M15 8h2v16h-2z",
        "match-size" => "M3 9h11v16H3z M20 9h9v16h-9z M3 5h26 M7 2 3 5l4 3 M25 2l4 3-4 3",
        "group" => "M3 11V3h8 M21 3h8v8 M29 21v8h-8 M11 29H3v-8 M8 9h10v10H8z M15 16h10v9H15z",
        "ungroup" => "M3 4h11v11H3z M18 18h11v11H18z M20 5h7v7 M5 20v7h7",
        "move" => "M16 3v26 M3 16h26 M11 8l5-5 5 5 M11 24l5 5 5-5 M8 11l-5 5 5 5 M24 11l5 5-5 5",
        "select" => "M5 3v24l7-7 5 9 5-3-5-9 10-2z",
        "rectangle" => "M5 5h22v22H5z",
        "text-edit" => "M3 23 9 5l5 15 M5 17h7 M15 25l10-13 4 3-10 13-5 1z M23 15l4 3",
        "text-path" => "M8 20 15 4l7 16 M11 14h8 M3 27Q16 17 29 27",
        "text-detach" => {
            "M4 17 10 3l6 14 M7 11h6 M3 28Q10 22 16 25 M23 21V7 M19 11l4-4 4 4 M23 27h6"
        }
        "image-edit" => "M4 26V4h23v9 M4 22l7-8 5 6 M8 9h2 M14 25l10-12 4 3-10 12-5 1z M22 16l4 3",
        "image-trace" => "M4 13V4h23v7 M4 20v8h23 M5 24C7 7 18 28 27 12 M2 22h5v5H2z M24 9h5v5h-5z",
        "star" => "M16 2 20 11 30 12 22 19 25 29 16 24 7 29 10 19 2 12 12 11z",
        "dual-star" => "M16 2 18 11 24 6 21 13 30 16 21 18 26 25 19 21 16 30 13 21 6 26 11 19 2 16 11 13 6 6 13 11z",
        "polygon" => "M16 3 29 12 24 28H8L3 12z",
        "octagon" => "M10 3H22L29 10V22L22 29H10L3 22V10z",
        "polyline" => "M4 25 11 8 21 21 28 5 M2 23h4v4H2z M9 6h4v4H9z M19 19h4v4h-4z M26 3h4v4h-4z",
        "arc-center" => "M5 25A20 20 0 0 1 25 5 M5 5v20 M5 5h20 M2 5h6 M5 2v6",
        "bspline" => "M3 25C7 25 5 7 15 7S22 25 29 7 M2 23h4v4H2z M13 5h4v4h-4z M27 5h4v4h-4z",
        "circle" => "M16 4a12 12 0 1 0 0 24 12 12 0 1 0 0-24",
        "circle-diameter" => "M16 4a12 12 0 1 0 0 24 12 12 0 1 0 0-24 M7.5 24.5 24.5 7.5 M4 22l6 6 M22 4l6 6",
        "circle-three" => "M16 4a12 12 0 1 0 0 24 12 12 0 1 0 0-24 M14 2h4v4h-4z M2 14h4v4H2z M26 14h4v4h-4z",
        "ellipse" => "M16 7a13 9 0 1 0 0 18 13 9 0 1 0 0-18",
        "ellipse-axis" => "M7 7C13 1 30 19 25 25S1 13 7 7z M5 5l22 22 M3 7l4-4 M25 29l4-4",
        "ellipse-center-axes" => "M16 7a13 9 0 1 0 0 18 13 9 0 1 0 0-18 M16 16H29 M16 16V7 M14 14h4v4h-4z M27 14h4v4h-4z M14 5h4v4h-4z",
        "line" => "M5 26 27 6 M22 6h5v5",
        "arc" => "M5 25C7 9 18 4 27 10 M5 25l2-7 M27 10l-7 1",
        // Text paragraphs, and their anchor line, for the text panel.
        "text-align-left" => "M4 6h24 M4 13h15 M4 20h24 M4 27h15",
        "text-align-center" => "M4 6h24 M9 13h14 M4 20h24 M9 27h14",
        "text-align-right" => "M4 6h24 M13 13h15 M4 20h24 M13 27h15",
        // Two lines of text high, centered or low inside the same frame.
        "text-align-top" => "M4 3h24v26H4z M9 9h14 M9 14h14",
        "text-align-middle" => "M4 3h24v26H4z M9 13.5h14 M9 18.5h14",
        "text-align-bottom" => "M4 3h24v26H4z M9 18h14 M9 23h14",
        "text-bold" => "M9 5h8a5.5 5.5 0 0 1 0 11H9 M9 16h10a5.5 5.5 0 0 1 0 11H9z M9 5v22 M11 5v22",
        "text-italic" => "M13 5h13 M6 27h13 M20 5 12 27",
        "text-uppercase" => "M2 26 8 7l6 19 M4.5 19h7 M18 26l6-19 6 19 M20.5 19h7",
        "font-browse" => "M13 3a10 10 0 1 0 0 20a10 10 0 1 0 0-20 M20.5 20.5 29 29 M9 17l4-9 4 9 M10.5 14h5",
        "font-load" => "M3 10V5h9l3 4h14v6 M3 10v17h21l5-13H8L3 27",
        "line-fit" => "M3 4h26 M3 28h26 M16 9v14 M12 13l4-4 4 4 M12 19l4 4 4-4",
        "grip" => "M10.5 7a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0 M18.5 7a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0 M10.5 16a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0 M18.5 16a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0 M10.5 25a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0 M18.5 25a1.5 1.5 0 1 0 3 0a1.5 1.5 0 1 0-3 0",
        "effect-hidden" => "M3 16Q16-2 29 16Q16 34 3 16z M5 28 27 4",
        "chevron-down" => "M5 11l11 11 11-11",
        "layer-up" => "M16 27V5 M7 14l9-9 9 9",
        "layer-down" => "M16 5v22 M7 18l9 9 9-9",
        "delete" => "M7 8h18l-2 21H9L7 8 M4 8h24 M12 8V4h8v4 M13 13v10 M19 13v10",
        "stage-left" => "M21 6 11 16l10 10",
        "stage-right" => "m11 6 10 10-10 10",
        "bezier" => "M4 25C4 2 28 30 28 7 M4 25l3-8 M28 7l-3 8",
        "lock" => "M9 14V9a7 7 0 0 1 14 0v5 M6 14h20v15H6z",
        _ => "M6 6h20v20H6z",
    };
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 32 32\"><path d=\"{path}\" fill=\"none\" stroke=\"#1679a0\" stroke-width=\"2\" stroke-linejoin=\"round\" stroke-linecap=\"round\"/></svg>"
    )
}

fn recolor_svg(source: &str, key: &str, color: Color32) -> String {
    if matches!(
        key,
        "sparkline" | "array-linear" | "array-radial" | "array-path"
    ) {
        return source.to_owned();
    }
    let replacement = format!("#{:02x}{:02x}{:02x}", color.r(), color.g(), color.b());
    let bytes = source.as_bytes();
    let mut output = String::with_capacity(source.len());
    let mut cursor = 0;
    while cursor < bytes.len() {
        if bytes[cursor] == b'#'
            && cursor + 7 <= bytes.len()
            && bytes[cursor + 1..cursor + 7]
                .iter()
                .all(u8::is_ascii_hexdigit)
        {
            output.push_str(&replacement);
            cursor += 7;
        } else {
            output.push(bytes[cursor] as char);
            cursor += 1;
        }
    }
    output
}

fn texture(ui: &egui::Ui, key: &str, color: Color32) -> egui::TextureHandle {
    let id = egui::Id::new(("sparkline-icon", key, color.to_array()));
    ui.ctx()
        .data_mut(|data| data.get_temp::<egui::TextureHandle>(id))
        .unwrap_or_else(|| {
            let svg = recolor_svg(&source(key), key, color);
            let data = svg_io::render(&svg, 48, 48).expect("bundled icon is valid");
            let texture = ui.ctx().load_texture(
                format!("icon-{key}"),
                egui::ColorImage::from_rgba_premultiplied([48, 48], &data),
                egui::TextureOptions::LINEAR,
            );
            ui.ctx()
                .data_mut(|store| store.insert_temp(id, texture.clone()));
            texture
        })
}

/// A small on/off icon for a form row, with exactly the size the row needs.
pub(super) fn toggle(
    ui: &mut egui::Ui,
    key: &str,
    tooltip: &str,
    enabled: bool,
    selected: bool,
    size: Vec2,
) -> egui::Response {
    button_with_geometry(
        ui,
        key,
        tooltip,
        enabled,
        selected,
        super::ui::TOOL_BLUE,
        (size, (size.min_elem() - 6.).min(18.)),
    )
}

pub(super) fn paint(ui: &egui::Ui, key: &str, rect: Rect, color: Color32) {
    let color = semantic_color(ui.visuals().dark_mode, color);
    let texture = texture(ui, key, color);
    ui.painter().image(
        texture.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
        Color32::WHITE,
    );
}

pub(super) fn image(ui: &mut egui::Ui, key: &str, label: &str, size: Vec2) -> egui::Response {
    let texture = texture(ui, key, Color32::WHITE);
    let response = ui.add(egui::Image::new((texture.id(), size)));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, label));
    response.on_hover_text(label)
}

/// Compact neutral icon action for headers and composers, using owned SVG assets.
pub(super) fn compact_button(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    enabled: bool,
) -> egui::Response {
    sized_button(ui, key, label, enabled, 32.)
}

/// The compact action in a caller's own square, for rows denser than a header.
pub(super) fn sized_button(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    enabled: bool,
    side: f32,
) -> egui::Response {
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    let texture = texture(ui, key, color);
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            ui.allocate_response(Vec2::splat(side), egui::Sense::click())
        })
        .inner;
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(response.rect, 5., ui.visuals().widgets.hovered.weak_bg_fill);
    }
    ui.painter().image(
        texture.id(),
        Rect::from_center_size(response.rect.center(), Vec2::splat(17.)),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
        Color32::WHITE,
    );
    let label = label.to_owned();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &label));
    response.on_hover_text(&label).on_disabled_hover_text(label)
}

/// Transparent owned icon bytes for native menus; one rasterization per key/theme.
pub(super) fn menu_png(ctx: &egui::Context, key: &str, creation: bool) -> Arc<[u8]> {
    let dark = ctx.style().visuals.dark_mode;
    let color = semantic_color(
        dark,
        if creation {
            ui::CREATE_ORANGE
        } else {
            ui::TOOL_BLUE
        },
    );
    let id = egui::Id::new(("native-menu-icon-png", key, color.to_array()));
    if let Some(bytes) = ctx.data_mut(|data| data.get_temp::<Arc<[u8]>>(id)) {
        return bytes;
    }
    let data = svg_io::render(&recolor_svg(&source(key), key, color), 48, 48)
        .expect("owned menu SVG is valid");
    let mut pixmap = resvg::tiny_skia::Pixmap::new(48, 48).expect("bounded icon size");
    pixmap.data_mut().copy_from_slice(&data);
    // tiny-skia's encoder converts premultiplied pixels to straight PNG alpha.
    let bytes: Arc<[u8]> = pixmap
        .encode_png()
        .expect("bounded menu PNG encodes")
        .into();
    ctx.data_mut(|data| data.insert_temp(id, Arc::clone(&bytes)));
    bytes
}

/// A native-style submenu label reserves one icon column without padding strings.
pub(super) fn submenu_label(ui: &egui::Ui, label: &str) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        label,
        super::menu_style::GLYPH + super::menu_style::ICON_GAP,
        egui::TextFormat {
            font_id: egui::TextStyle::Button.resolve(ui.style()),
            color: ui.visuals().text_color(),
            ..Default::default()
        },
    );
    job
}
pub(super) fn submenu_glyph(ui: &mut egui::Ui, bytes: Option<&Arc<[u8]>>, rect: egui::Rect) {
    let Some(glyph) = bytes.and_then(|png| menu_png_texture(ui, png)) else {
        return;
    };
    let glyph_size = super::menu_style::GLYPH;
    ui.painter().image(
        glyph.id(),
        egui::Rect::from_center_size(
            egui::Pos2::new(
                rect.left() + glyph_size * 0.5 + super::menu_style::PADDING_X,
                rect.center().y,
            ),
            Vec2::splat(glyph_size),
        ),
        egui::Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
        if ui.is_enabled() {
            Color32::WHITE
        } else {
            Color32::from_white_alpha(100)
        },
    );
}
fn menu_png_texture(ui: &egui::Ui, bytes: &Arc<[u8]>) -> Option<egui::TextureHandle> {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hash);
    let id = egui::Id::new(("menu-snapshot-texture", hash.finish()));
    if let Some((previous, texture)) = ui
        .ctx()
        .data_mut(|data| data.get_temp::<(Arc<[u8]>, egui::TextureHandle)>(id))
    {
        if previous.as_ref() == bytes.as_ref() {
            return Some(texture);
        }
    }
    let image = image::load_from_memory(bytes).ok()?.into_rgba8();
    let texture = ui.ctx().load_texture(
        "menu-snapshot",
        egui::ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            image.as_raw(),
        ),
        egui::TextureOptions::LINEAR,
    );
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, (Arc::clone(bytes), texture.clone())));
    Some(texture)
}
/// Scope this to popup rows: quiet at rest, neutral gray on hover/focus.
pub(super) fn menu_row_style(ui: &mut egui::Ui) {
    super::menu_style::apply(ui);
    ui.visuals_mut().button_frame = true;
    let fill = if ui.visuals().dark_mode {
        Color32::from_gray(66)
    } else {
        Color32::from_gray(221)
    };
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    widgets.inactive.bg_fill = Color32::TRANSPARENT;
    widgets.inactive.bg_stroke = egui::Stroke::NONE;
    widgets.hovered.weak_bg_fill = fill;
    widgets.hovered.bg_fill = fill;
    widgets.hovered.bg_stroke = egui::Stroke::NONE;
    widgets.active.weak_bg_fill = fill;
    widgets.active.bg_fill = fill;
    widgets.active.bg_stroke = egui::Stroke::NONE;
}

pub(super) fn snapshot_menu_action(
    ui: &mut egui::Ui,
    bytes: Option<&Arc<[u8]>>,
    label: &str,
    enabled: bool,
    selected: bool,
) -> egui::Response {
    menu_row_style(ui);
    let glyph_size = super::menu_style::GLYPH;
    let image = bytes.and_then(|bytes| menu_png_texture(ui, bytes));
    let button = match image {
        Some(texture) => egui::Button::image_and_text(
            egui::Image::new((texture.id(), Vec2::splat(glyph_size))).tint(if enabled {
                Color32::WHITE
            } else {
                Color32::from_white_alpha(100)
            }),
            super::form_controls::selected_text(ui, label, selected),
        ),
        None => egui::Button::new(submenu_label(ui, label)),
    };
    ui.add_enabled(
        enabled,
        button
            .frame(true)
            .selected(selected)
            .wrap_mode(egui::TextWrapMode::Extend)
            .min_size(Vec2::new(
                ui.available_width(),
                super::menu_style::ROW_HEIGHT,
            )),
    )
}

/// Non-action symbol for a compact table heading, with a semantic accessible name.
pub(super) fn heading_symbol(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    color: Color32,
    width: f32,
) -> egui::Response {
    let metrics = super::ui_metrics::get(ui.ctx());
    let glyph = texture(ui, key, semantic_color(ui.visuals().dark_mode, color));
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, metrics.row_height), egui::Sense::hover());
    ui.painter().image(
        glyph.id(),
        egui::Rect::from_center_size(rect.center(), Vec2::splat(metrics.heading_glyph())),
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::Pos2::new(1., 1.)),
        Color32::WHITE,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Image, true, label));
    response.on_hover_text(label)
}

/// Daily action with the same owned glyphs as the tool rail and a readable label.
pub(super) fn labeled_action(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    enabled: bool,
    color: Color32,
    minimum_width: f32,
) -> egui::Response {
    let metrics = super::ui_metrics::get(ui.ctx());
    let color = if enabled && ui.is_enabled() {
        semantic_color(ui.visuals().dark_mode, color)
    } else {
        disabled_source_color(ui.visuals().dark_mode)
    };
    let glyph = texture(ui, key, color);
    let response = ui.add_enabled(
        enabled,
        egui::Button::image_and_text(
            egui::Image::new((glyph.id(), Vec2::splat(metrics.small_glyph()))),
            label,
        )
        .min_size(Vec2::new(minimum_width, metrics.row_height.max(32.0))),
    );
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new(("daily-action-test-rect", key)),
            response.rect,
        )
    });
    response
}

pub(super) fn button(
    ui: &mut egui::Ui,
    key: &str,
    tooltip: &str,
    enabled: bool,
    selected: bool,
    color: Color32,
    size: Vec2,
) -> egui::Response {
    let metrics = super::ui_metrics::get(ui.ctx());
    let hit_size = size.max(Vec2::splat(metrics.button.max(32.0)));
    button_with_geometry(
        ui,
        key,
        tooltip,
        enabled,
        selected,
        color,
        (hit_size, metrics.glyph),
    )
}

/// A lit target without a click: the command whose editor is already open.
pub(super) fn open_owner(
    ui: &mut egui::Ui,
    key: &str,
    tooltip: &str,
    color: Color32,
    size: Vec2,
) -> egui::Response {
    let metrics = super::ui_metrics::get(ui.ctx());
    let hit_size = size.max(Vec2::splat(metrics.button.max(32.0)));
    let dark = ui.visuals().dark_mode;
    let texture = texture(ui, key, semantic_color(dark, color));
    let (rect, response) = ui.allocate_exact_size(hit_size, egui::Sense::hover());
    let state = paint_state(dark, color, true, true, false, false, false);
    paint_button(ui, key, rect, metrics.glyph, &texture, state, response.id);
    response.widget_info(|| widget_info(false, true, tooltip));
    response.on_hover_text(tooltip)
}

/// Workspace chrome keeps screen-sized targets independent of toolbar preferences.
pub(super) fn canvas_button(
    ui: &mut egui::Ui,
    key: &str,
    tooltip: &str,
    enabled: bool,
    selected: bool,
    color: Color32,
    size: Vec2,
) -> egui::Response {
    button_with_geometry(
        ui,
        key,
        tooltip,
        enabled,
        selected,
        color,
        (size, (size.min_elem() * 0.6).min(18.0)),
    )
}

fn button_with_geometry(
    ui: &mut egui::Ui,
    key: &str,
    tooltip: &str,
    enabled: bool,
    selected: bool,
    color: Color32,
    (hit_size, glyph): (Vec2, f32),
) -> egui::Response {
    let effective_enabled = enabled && ui.is_enabled();
    // Disabled glyphs must be neutral, not a translucent version of the action
    // color. Tinting a blue/orange raster with white only changes its alpha and
    // was the source of the pale cyan/yellow icons seen in the native build.
    let texture_color = if effective_enabled {
        semantic_color(ui.visuals().dark_mode, color)
    } else {
        disabled_source_color(ui.visuals().dark_mode)
    };
    let texture = texture(ui, key, texture_color);
    let (rect, response) = ui
        .add_enabled_ui(effective_enabled, |ui| {
            ui.allocate_exact_size(hit_size, egui::Sense::click())
        })
        .inner;
    let pressed = effective_enabled && response.is_pointer_button_down_on();
    let hovered = effective_enabled && response.hovered();
    let state = paint_state(
        ui.visuals().dark_mode,
        color,
        effective_enabled,
        selected,
        hovered,
        pressed,
        response.has_focus(),
    );
    paint_button(ui, key, rect, glyph, &texture, state, response.id);
    response.widget_info(|| widget_info(effective_enabled, selected, tooltip));
    response
        .on_hover_text(tooltip)
        .on_disabled_hover_text(tooltip)
}

#[cfg_attr(not(test), allow(unused_variables))]
fn paint_button(
    ui: &egui::Ui,
    key: &str,
    rect: Rect,
    glyph: f32,
    texture: &egui::TextureHandle,
    state: IconButtonPaint,
    id: egui::Id,
) {
    ui.painter().rect(
        rect,
        5.,
        state.fill,
        state.stroke,
        egui::epaint::StrokeKind::Inside,
    );
    if state.focus_stroke != Stroke::NONE {
        ui.painter().rect_stroke(
            rect.shrink(2.),
            3.,
            state.focus_stroke,
            egui::epaint::StrokeKind::Inside,
        );
    }
    let icon_rect = centered_icon_rect(rect, glyph);
    ui.painter().image(
        texture.id(),
        icon_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
        state.icon_tint,
    );
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new(("icon-button-test-paint", id)), state));
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new(("toolbar-icon-rect", key)),
            (rect, ui.clip_rect()),
        )
    });
}

// The approved action families retain their hue across themes, but light
// surfaces require darker ink than the luminous dark-theme glyphs.
pub(super) fn semantic_color(dark: bool, color: Color32) -> Color32 {
    if dark {
        return color;
    }
    if color == Color32::from_rgb(89, 189, 244) {
        Color32::from_rgb(0, 106, 143)
    } else if color == Color32::from_rgb(255, 147, 79) {
        Color32::from_rgb(166, 71, 16)
    } else {
        color
    }
}

fn disabled_source_color(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(160, 166, 174)
    } else {
        Color32::from_rgb(92, 99, 108)
    }
}

fn widget_info(enabled: bool, selected: bool, tooltip: &str) -> egui::WidgetInfo {
    if selected {
        egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, true, tooltip)
    } else {
        // A momentary action is a button, not a toggle in the accessibility
        // tree. Inactive tools also remain ordinary buttons until activated.
        egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct IconButtonPaint {
    fill: Color32,
    stroke: Stroke,
    focus_stroke: Stroke,
    icon_tint: Color32,
}

#[cfg(test)]
pub(super) fn test_paint_state(
    ctx: &egui::Context,
    response_id: egui::Id,
) -> Option<(Stroke, Stroke)> {
    ctx.data_mut(|data| {
        data.get_temp::<IconButtonPaint>(egui::Id::new(("icon-button-test-paint", response_id)))
            .map(|state| (state.stroke, state.focus_stroke))
    })
}

fn semantic_tint(color: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), alpha)
}

fn centered_icon_rect(hit_rect: Rect, glyph_size: f32) -> Rect {
    Rect::from_center_size(hit_rect.center(), Vec2::splat(glyph_size))
}

fn paint_state(
    dark: bool,
    color: Color32,
    enabled: bool,
    selected: bool,
    hovered: bool,
    pressed: bool,
    focused: bool,
) -> IconButtonPaint {
    if !enabled {
        return IconButtonPaint {
            fill: Color32::TRANSPARENT,
            stroke: Stroke::NONE,
            focus_stroke: Stroke::NONE,
            // The texture is already colored with the disabled semantic role.
            // A second alpha pass makes it disappear on light panel surfaces.
            icon_tint: Color32::WHITE,
        };
    }
    let (hover_alpha, selected_alpha, pressed_alpha) =
        if dark { (32, 46, 70) } else { (24, 38, 58) };
    let focus_stroke = if focused {
        Stroke::new(
            1.,
            if dark {
                Color32::from_white_alpha(180)
            } else {
                Color32::from_black_alpha(150)
            },
        )
    } else {
        Stroke::NONE
    };
    if pressed {
        IconButtonPaint {
            fill: semantic_tint(color, pressed_alpha),
            stroke: Stroke::new(1., semantic_tint(color, 190)),
            focus_stroke,
            icon_tint: Color32::WHITE,
        }
    } else if selected {
        IconButtonPaint {
            fill: semantic_tint(color, selected_alpha),
            stroke: Stroke::new(1.5, color),
            focus_stroke,
            icon_tint: Color32::WHITE,
        }
    } else if hovered {
        IconButtonPaint {
            fill: semantic_tint(color, hover_alpha),
            stroke: Stroke::NONE,
            focus_stroke,
            icon_tint: Color32::WHITE,
        }
    } else {
        IconButtonPaint {
            fill: Color32::TRANSPARENT,
            stroke: Stroke::NONE,
            focus_stroke,
            icon_tint: Color32::WHITE,
        }
    }
}

/// Fixed-width action for compact panel rows; long labels truncate instead of widening the dock.
pub(super) fn sized_labeled_action(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    enabled: bool,
    color: Color32,
    size: Vec2,
    emphasized: bool,
) -> egui::Response {
    let color = if enabled && ui.is_enabled() {
        semantic_color(ui.visuals().dark_mode, color)
    } else {
        disabled_source_color(ui.visuals().dark_mode)
    };
    let color = if emphasized && enabled {
        Color32::WHITE
    } else {
        color
    };
    let glyph = texture(ui, key, color);
    let image = egui::Image::new((glyph.id(), Vec2::splat(16.)));
    ui.add_enabled_ui(enabled, |ui| {
        ui.add_sized(size, {
            let button = egui::Button::image_and_text(
                image,
                egui::RichText::new(label).color(if emphasized && enabled {
                    Color32::WHITE
                } else {
                    ui.visuals().text_color()
                }),
            )
            .wrap_mode(egui::TextWrapMode::Truncate);
            if emphasized && enabled {
                button.fill(semantic_color(ui.visuals().dark_mode, BLUE))
            } else {
                button
            }
        })
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_connection_and_boolean_have_distinct_symbols() {
        assert_ne!(source("devices"), source("boolean"));
    }

    #[test]
    fn state_palette_is_quiet_until_hover_and_selected_has_a_clear_border() {
        for dark in [false, true] {
            let idle = paint_state(
                dark,
                Color32::from_rgb(89, 189, 244),
                true,
                false,
                false,
                false,
                false,
            );
            let hover = paint_state(
                dark,
                Color32::from_rgb(89, 189, 244),
                true,
                false,
                true,
                false,
                false,
            );
            let selected = paint_state(
                dark,
                Color32::from_rgb(89, 189, 244),
                true,
                true,
                false,
                false,
                false,
            );
            let pressed = paint_state(
                dark,
                Color32::from_rgb(89, 189, 244),
                true,
                true,
                true,
                true,
                false,
            );
            assert_eq!(idle.fill, Color32::TRANSPARENT);
            assert_eq!(idle.stroke, Stroke::NONE);
            assert_ne!(hover.fill, Color32::TRANSPARENT);
            assert_eq!(hover.stroke, Stroke::NONE);
            assert_eq!(selected.stroke.width, 1.5);
            assert_ne!(pressed.fill, selected.fill);
        }
    }

    #[test]
    fn disabled_icon_keeps_semantic_texture_contrast_without_a_false_state() {
        let disabled = paint_state(
            false,
            Color32::from_rgb(255, 147, 79),
            false,
            true,
            true,
            true,
            true,
        );
        assert_eq!(disabled.fill, Color32::TRANSPARENT);
        assert_eq!(disabled.stroke, Stroke::NONE);
        assert_eq!(disabled.icon_tint, Color32::WHITE);
        assert_eq!(disabled_source_color(false), Color32::from_rgb(92, 99, 108));
        assert_eq!(
            disabled_source_color(true),
            Color32::from_rgb(160, 166, 174)
        );
    }

    #[test]
    fn accessibility_only_exposes_a_toggle_for_an_active_persistent_state() {
        let momentary = widget_info(true, false, "Export");
        let active_tool = widget_info(true, true, "Rectangle");
        let disabled_momentary = widget_info(false, false, "Unavailable");
        assert_eq!(momentary.selected, None);
        assert_eq!(active_tool.selected, Some(true));
        assert_eq!(disabled_momentary.selected, None);
    }

    #[test]
    fn keyboard_focus_is_visible_and_distinct_from_persistent_selection() {
        let focused = paint_state(
            false,
            Color32::from_rgb(89, 189, 244),
            true,
            false,
            false,
            false,
            true,
        );
        let selected = paint_state(
            false,
            Color32::from_rgb(89, 189, 244),
            true,
            true,
            false,
            false,
            false,
        );
        assert_ne!(focused.focus_stroke, Stroke::NONE);
        assert_eq!(focused.stroke, Stroke::NONE);
        assert_eq!(selected.focus_stroke, Stroke::NONE);
        assert_eq!(selected.stroke.width, 1.5);
    }

    #[test]
    fn project_icons_are_normalized_to_the_semantic_role_color() {
        let recolored = recolor_svg(&source("settings"), "settings", Color32::from_rgb(1, 2, 3));
        assert!(recolored.contains("#010203"));
        assert!(!recolored.contains("#56ced0"));
        let brand = source("sparkline");
        assert_eq!(recolor_svg(&brand, "sparkline", Color32::BLACK), brand);
    }

    #[test]
    fn glyph_is_optically_centered_at_each_shared_size() {
        for (size, glyph_size) in [(32., 16.), (32., 24.), (40., 32.)] {
            let target = Rect::from_min_size(Pos2::new(11., 17.), Vec2::splat(size));
            let glyph = centered_icon_rect(target, glyph_size);
            assert_eq!(glyph.size(), Vec2::splat(glyph_size));
            assert_eq!(glyph.center(), target.center());
        }
    }

    #[test]
    fn canvas_controls_keep_their_declared_target_with_large_toolbar_icons() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::ui_metrics::install(&ctx, crate::preferences::ToolbarIconSize::Large);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = canvas_button(
                    ui,
                    "settings",
                    "Page settings",
                    true,
                    false,
                    Color32::BLUE,
                    Vec2::splat(30.),
                );
                assert_eq!(response.rect.size(), Vec2::splat(30.));
                assert_eq!(super::super::ui_metrics::get(ctx).button, 40.);
            });
        });
    }
}
