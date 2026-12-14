//! Schemas for the explicit application adapters, without host authority fields.
use crate::assistant::chat_schema::object;
use serde_json::{json, Value};

fn variant(kind: &str, mut fields: Vec<(&str, Value)>) -> Value {
    fields.insert(0, ("kind", json!({"type":"string","enum":[kind]})));
    object(fields)
}

pub fn code_spec_schema() -> Value {
    let number = json!({"type":"number","exclusiveMinimum":0,"maximum":10000});
    let flag = json!({"type":"boolean"});
    let quiet = json!({"type":"integer","minimum":1,"maximum":255});
    object(vec![
        ("schema", json!({"type":"integer","enum":[1]})),
        ("kind", json!({"type":"string","enum":["qr","code128"]})),
        (
            "content",
            json!({"type":"string","minLength":1,"maxLength":4096}),
        ),
        (
            "sizing",
            json!({"anyOf":[object(vec![("overall_width_mm",number.clone())]),object(vec![("module_width_mm",number.clone())])]}),
        ),
        (
            "qr",
            object(vec![
                (
                    "correction",
                    json!({"type":"string","enum":["low","medium","quartile","high"]}),
                ),
                (
                    "version",
                    json!({"anyOf":[{"type":"integer","minimum":1,"maximum":40},{"type":"null"}]}),
                ),
                (
                    "quiet_modules",
                    json!({"type":"integer","minimum":4,"maximum":255}),
                ),
            ]),
        ),
        (
            "linear",
            object(vec![
                ("bar_height_mm", number.clone()),
                ("quiet_modules", quiet),
            ]),
        ),
        (
            "caption",
            object(vec![
                ("enabled", flag.clone()),
                ("use_payload", flag),
                ("text", json!({"type":"string","maxLength":4096})),
                ("height_mm", number),
                ("font_family", json!({"type":"string","enum":["Roboto"]})),
            ]),
        ),
    ])
}

pub fn drawing_source_schema() -> Value {
    let pair = json!({"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2});
    let kind = json!({"anyOf":[
        {"type":"string","enum":["Line","Polyline","ArcThreePoint","BezierPath"]},
        object(vec![("RegularPolygon",object(vec![("sides",json!({"type":"integer","minimum":3,"maximum":1024}))]))]),
        object(vec![("Star",object(vec![("tips",json!({"type":"integer","minimum":3,"maximum":1024})),("inner_ratio",json!({"type":"number","exclusiveMinimum":0.,"exclusiveMaximum":1.}))]))]),
        object(vec![("DualStar",object(vec![("pairs",json!({"type":"integer","minimum":3,"maximum":512})),("inner_ratio",json!({"type":"number","exclusiveMinimum":0.,"exclusiveMaximum":1.})),("secondary_ratio",json!({"type":"number","exclusiveMinimum":0.,"exclusiveMaximum":1.}))]))]),
        object(vec![("ArcCenterStartEnd",object(vec![("direction",json!({"type":"string","enum":["Clockwise","CounterClockwise"]}))]))]),
        object(vec![("BSpline",object(vec![("periodic",json!({"type":"boolean"}))]))])
    ]});
    let mut schema = object(vec![
        ("kind", kind),
        (
            "points",
            json!({"type":"array","items":pair.clone(),"minItems":2,"maxItems":100000}),
        ),
        (
            "handles",
            json!({"type":"array","items":{"type":"array","items":pair,"minItems":2,"maxItems":2},"maxItems":100000}),
        ),
        ("closed", json!({"type":"boolean"})),
    ]);
    schema["description"] = json!("Native editable source coordinates before the artwork affine pose, in owner-frame f64 mm. Line: exactly two endpoints, open. RegularPolygon: center and first vertex, closed. Star: exactly three affine-frame points (center, X-axis point, Y-axis point), closed, 3–1024 tips and 0<inner_ratio<1; noncollinear axes retain deformation.  ArcThreePoint: start, through, end, open. ArcCenterStartEnd: center, start-radius point, end-ray pointer and explicit direction, open; the third point selects only the end angle, not an independent end radius. BezierPath: one [incoming,outgoing] absolute handle pair per anchor. Other kinds require handles:[]. BSpline periodic equals closed. Arcs use native 0.001mm cubic approximation error; no screen tessellation input.");
    schema["description"] = json!(format!("{} DualStar: same three-point affine star frame, closed, 3–512 pairs of long/short tips; 0<inner_ratio<secondary_ratio<1, one contour. Requires document schema31.", schema["description"].as_str().unwrap_or_default()));
    schema
}

pub fn text_spec_schema() -> Value {
    let flag = json!({"type":"boolean"});
    let number = json!({"type":"number"});
    let font = json!({"anyOf":[
        variant("system",vec![("content_sha256",json!({"type":"string","minLength":64,"maxLength":64})),("face_index",json!({"type":"integer","minimum":0}))]),
        variant("bundled_outline",vec![]),
        variant("bundled_single_line",vec![("family",json!({"type":"string","enum":["SparkLine Sans","SparkLine Bird","SparkLine Brush","SparkLine Technical","SparkLine Serif","SparkLine Draft"]}))]),
        variant("document_text",vec![("object_id",json!({"type":"integer","minimum":0})),("content_sha256",json!({"type":"string","minLength":64,"maxLength":64})),("face_index",json!({"type":"integer","minimum":0})),("monoline",flag.clone())]),
        variant("current",vec![])
    ]});
    object(vec![
        ("content", json!({"type":"string","maxLength":4096})),
        ("font", font),
        ("height_mm", number.clone()),
        ("line_height_mm", number.clone()),
        ("letter_spacing_mm", number.clone()),
        (
            "horizontal_align",
            json!({"type":"string","enum":["left","center","right"]}),
        ),
        (
            "vertical_align",
            json!({"type":"string","enum":["bottom","middle","top"]}),
        ),
        ("uppercase", flag.clone()),
        ("welded", flag),
        ("bend_angle_degrees", number),
    ])
}

pub fn text_path_spec_schema() -> Value {
    object(vec![
        (
            "alignment",
            json!({"type":"string","enum":["start","center","end"]}),
        ),
        ("start_offset_mm", json!({"type":"number"})),
        ("baseline_offset_mm", json!({"type":"number"})),
        ("extra_spacing_mm", json!({"type":"number"})),
        ("reverse_path", json!({"type":"boolean"})),
        ("use_kerning", json!({"type":"boolean"})),
        (
            "tolerance_mm",
            json!({"type":"number","minimum":0.000001,"maximum":10.}),
        ),
    ])
}

pub fn image_spec_schema() -> Value {
    let unit = json!({"type":"integer","minimum":0});
    object(vec![
        (
            "crop",
            json!({"anyOf":[{"type":"null"},object(vec![("x",unit.clone()),("y",unit),("width",json!({"type":"integer","minimum":1})),("height",json!({"type":"integer","minimum":1}))])]}),
        ),
        ("flip_horizontal", json!({"type":"boolean"})),
        ("flip_vertical", json!({"type":"boolean"})),
        (
            "quarter_turn",
            json!({"type":"string","enum":["None","Clockwise90","Clockwise180","Clockwise270"]}),
        ),
        (
            "tone",
            object(vec![
                ("invert", json!({"type":"boolean"})),
                (
                    "brightness",
                    json!({"type":"number","minimum":-1.,"maximum":1.}),
                ),
                (
                    "contrast",
                    json!({"type":"number","minimum":-0.99,"maximum":0.99}),
                ),
                (
                    "gamma",
                    json!({"type":"number","minimum":0.1,"maximum":10.}),
                ),
                (
                    "threshold",
                    json!({"type":"number","minimum":0.,"maximum":1.}),
                ),
                (
                    "dither",
                    json!({"type":"string","enum":["None","Threshold","Ordered4x4","FloydSteinberg","Atkinson","Stucki"]}),
                ),
            ]),
        ),
    ])
}

pub fn copy_spec_schema() -> Value {
    let number = json!({"type":"number"});
    let pair = json!({"type":"array","items":number,"minItems":2,"maxItems":2});
    let flag = json!({"type":"boolean"});
    let count = json!({"type":"integer","minimum":2,"maximum":4096});
    let spacing = json!({"anyOf":[object(vec![("mode",json!({"type":"string","enum":["count"]})),("count",count.clone())]),object(vec![("mode",json!({"type":"string","enum":["spacing"]})),("spacing_mm",json!({"type":"number","exclusiveMinimum":0.}))]),object(vec![("mode",json!({"type":"string","enum":["count_and_spacing"]})),("count",count.clone()),("spacing_mm",json!({"type":"number","exclusiveMinimum":0.}))])]});
    json!({"anyOf":[variant("clone",vec![]),
        variant("linear_array",vec![("settings",object(vec![("columns",json!({"type":"integer","minimum":1,"maximum":4096})),("rows",json!({"type":"integer","minimum":1,"maximum":4096})),("pitch_mm",pair.clone())]))]),
        variant("radial_array",vec![("settings",object(vec![("count",count),("center_mm",pair.clone()),("start_degrees",number.clone()),("step_degrees",number.clone()),("rotate_items",flag.clone())]))]),
        variant("offset",vec![("settings",object(vec![("distance_mm",json!({"type":"number","exclusiveMinimum":0.,"maximum":10000.})),("count",json!({"type":"integer","minimum":1,"maximum":1000})),("step_mm",json!({"type":"number","exclusiveMinimum":0.,"maximum":10000.})),("direction",json!({"type":"string","enum":["positive","negative","both"]})),("join",json!({"type":"string","enum":["round","bevel","miter"]})),("close_open",flag.clone()),("cap",json!({"type":"string","enum":["straight","round"]})),("tolerance_mm",json!({"type":"number","minimum":0.000001,"maximum":0.1}))]))]),
        variant("path_array",vec![("settings",object(vec![("spacing",spacing),("start_offset_mm",number.clone()),("end_offset_mm",number.clone()),("reverse",flag.clone()),("align",flag),("phase_degrees",number),("extra_translation_mm",pair),("pattern",json!({"type":"array","items":{"type":"number","exclusiveMinimum":0.},"maxItems":4096})),("tolerance_mm",json!({"type":"number","minimum":0.000001,"maximum":10.}))]))]) ]})
}

pub fn node_edit_schema() -> Value {
    let node = object(vec![
        ("subpath", json!({"type":"integer","minimum":0})),
        ("index", json!({"type":"integer","minimum":0})),
    ]);
    let nodes = json!({"type":"array","items":node.clone(),"minItems":1,"maxItems":100000,"uniqueItems":true});
    let pair = json!({"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2});
    let kind = json!({"type":"string","enum":["corner","smooth","symmetric"]});
    json!({"anyOf":[
        variant("move_anchors",vec![("nodes",nodes.clone()),("delta_mm",pair.clone())]),
        variant("move_handle",vec![("node",node.clone()),("side",json!({"type":"string","enum":["incoming","outgoing"]})),("position_mm",pair),("constraint",kind.clone())]),
        variant("set_kinds",vec![("nodes",nodes.clone()),("constraint",kind)]),
        variant("insert",vec![("start",node.clone()),("t",json!({"type":"number","exclusiveMinimum":0,"exclusiveMaximum":1}))]),
        variant("delete",vec![("nodes",nodes)]),
        variant("close",vec![("subpath",json!({"type":"integer","minimum":0}))]),
        variant("split",vec![("node",node.clone())]),
        variant("join",vec![("first",node.clone()),("second",node)])
    ]})
}

fn path_reference_schema() -> Value {
    object(vec![
        ("object_id", json!({"type":"integer","minimum":0})),
        (
            "node_version",
            json!({"type":"string","pattern":"^[0-9a-f]{64}$"}),
        ),
    ])
}

pub fn effect_spec_schema() -> Value {
    let number = json!({"type":"number"});
    let pair = json!({"type":"array","items":number,"minItems":2,"maxItems":2});
    let corners = json!({"type":"array","items":pair.clone(),"minItems":4,"maxItems":4});
    let corners_net = corners.clone();
    let point_net = pair.clone();
    let fit = json!({"type":"string","enum":["preserve_length","stretch_to_guide"]});
    let flag = json!({"type":"boolean"});
    let effect = json!({"anyOf":[
        variant("affine",vec![("coefficients",json!({"type":"array","items":{"type":"number"},"minItems":6,"maxItems":6}))]),
        variant("perspective",vec![("corners",corners.clone())]),
        variant("envelope",vec![("corners",corners.clone())]),
        variant("curved_envelope",vec![("boundaries",json!({"type":"array","items":corners.clone(),"minItems":4,"maxItems":4}))]),
        variant("circular_bend",vec![("center",pair),("radius_mm",json!({"type":"number","exclusiveMinimum":0})),("start_radians",json!({"type":"number"})),("sweep_radians",json!({"type":"number"})),("baseline_mm",json!({"type":"number"})),("offset_mm",json!({"type":"number"})),("reverse",flag.clone()),("fit",fit.clone())]),
        variant("guide_bend",vec![("guide",json!({"type":"array","items":corners,"minItems":1,"maxItems":256})),("baseline_mm",json!({"type":"number"})),("offset_mm",json!({"type":"number"})),("reverse",flag.clone()),("fit",fit)]),
        variant("simplify",vec![("tolerance_mm",json!({"type":"number","minimum":0.001,"maximum":100})),("corner_degrees",json!({"type":"number","minimum":0,"maximum":180}))]),
        variant("lattice",vec![("points",json!({"type":"array","items":corners_net,"minItems":4,"maxItems":4}))]),
        variant("roughen",vec![("amplitude_mm",json!({"type":"number","minimum":0.001,"maximum":1000})),("segment_mm",json!({"type":"number","minimum":0.01,"maximum":10000})),("seed",json!({"type":"integer","minimum":0,"maximum":4294967295u32})),("smooth",flag.clone())]),
        variant("knot",vec![("gap_mm",json!({"type":"number","minimum":0.01,"maximum":1000})),("swap",flag.clone())]),
        variant("mirror",vec![("origin",point_net.clone()),("angle_degrees",json!({"type":"number"})),("keep_original",flag.clone())]),
        variant("rotate",vec![("center",point_net),("copies",json!({"type":"integer","minimum":2,"maximum":360})),("step_degrees",json!({"type":"number"})),("full_circle",flag.clone()),("mirror_alternate",flag.clone())]),
        variant("hinge",vec![("cut_mm",json!({"type":"number","minimum":0.2,"maximum":10000})),("bridge_mm",json!({"type":"number","minimum":0.2,"maximum":1000})),("spacing_mm",json!({"type":"number","minimum":0.2,"maximum":1000})),("angle_degrees",json!({"type":"number"})),("keep_outline",flag.clone())])
    ]});
    object(vec![
        ("enabled", flag.clone()),
        (
            "tolerance_mm",
            json!({"type":"number","minimum":0.000001,"maximum":10}),
        ),
        (
            "stages",
            json!({"type":"array","maxItems":64,"items":object(vec![
                ("id",json!({"type":"string","minLength":1,"maxLength":128})),("enabled",flag.clone()),
                ("frame",json!({"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4})),
                ("fit_input",flag),("effect",effect)
            ])}),
        ),
    ])
}

pub fn processing_edit_schema() -> Value {
    let stage = json!({"type":"integer","minimum":1});
    let index =
        json!({"type":"integer","minimum":0,"maximum":crate::document::MAX_PROCESSING_STAGES});
    let passes = json!({"type":"integer","minimum":1,"maximum":1000});
    let optional = |schema: Value| json!({"anyOf":[schema,{"type":"null"}]});
    json!({"anyOf":[
        variant("replace_program",vec![("program_json",json!({"type":"string","description":"Complete native ProcessingProgram JSON DATA from processing read's program field, all nested fields required; retain exact existing stage IDs. Not executable code."}))]),
        variant("update_stage",vec![
            ("stage_id",stage.clone()),
            ("name",optional(json!({"type":"string","minLength":1,"maxLength":128}))),
            ("enabled",optional(json!({"type":"boolean"}))),
            ("speed_mm_min",optional(json!({"type":"number","exclusiveMinimum":0,"maximum":1000000}))),
            ("power_percent",optional(json!({"type":"number","minimum":0,"maximum":100}))),
            ("passes",optional(passes.clone())),
            ("sample_interval_mm",optional(json!({"type":"number","minimum":0.001,"maximum":100})))
        ]),
        variant("copy_from_layer",vec![
            ("source_layer_id",json!({"type":"integer","minimum":0})),
            ("source_layer_sha256",json!({"type":"string","pattern":"^[0-9a-f]{64}$","description":"Fresh source layer digest from a native processing read. Copies the complete portable native program with new stage IDs, not layer identity/color/artwork or material links. Target layer_sha256 must also be current."}))
        ]),
        variant("global_passes",vec![("passes",passes)]),
        variant("insert_stage",vec![("index",index.clone()),("name",json!({"type":"string","minLength":1,"maxLength":128})),("recipe_json",json!({"type":"string","description":"Complete native StageRecipe JSON DATA. Copy an inspected stage recipe and change requested values, retain every nested native field. Host allocates stage identity."}))]),
        variant("duplicate_stage",vec![("stage_id",stage.clone())]),
        variant("remove_stage",vec![("stage_id",stage.clone())]),
        variant("move_stage",vec![("stage_id",stage),("index",index)])
    ]})
}

pub fn nesting_settings_schema() -> Value {
    object(vec![
        (
            "fill_sheet",
            json!({"type":"boolean","description":"Repeat one rigid unit on one finite active Page; quantity is computed within resource limits. Not a maximum-capacity guarantee."}),
        ),
        (
            "objective",
            json!({"type":"string","enum":["material","shared_cuts"]}),
        ),
        ("spacing_mm", json!({"type":"number","minimum":0})),
        ("edge_margin_mm", json!({"type":"number","minimum":0})),
        (
            "rotation",
            json!({"type":"string","enum":["off","deg90","deg45","deg15"]}),
        ),
        (
            "destination",
            json!({"type":"string","enum":["new_pages","active_page","existing_job_pages"]}),
        ),
        (
            "quantity",
            json!({"type":"integer","minimum":1,"maximum":4294967295u64}),
        ),
        (
            "max_pages",
            json!({"type":"integer","minimum":1,"maximum":4294967295u64}),
        ),
        (
            "tolerance_mm",
            json!({"type":"number","minimum":0.001,"maximum":1.}),
        ),
        (
            "duration",
            json!({"type":"string","enum":["seconds10","minute1","minutes5","custom","unlimited"]}),
        ),
        (
            "custom_seconds",
            json!({"type":"number","minimum":0.01,"maximum":86400.}),
        ),
        (
            "memory_mib",
            json!({"type":"integer","minimum":16,"maximum":512}),
        ),
        ("allow_parts_in_holes", json!({"type":"boolean"})),
        ("keep_internal_objects", json!({"type":"boolean"})),
        ("allow_incomplete", json!({"type":"boolean"})),
    ])
}

pub fn steps_schema(artwork: Value) -> Value {
    let string = json!({"type":"string","minLength":1,"maxLength":256});
    let id = json!({"type":"integer","minimum":0});
    let number = json!({"type":"number"});
    let pair = json!({"type":"array","items":number,"minItems":2,"maxItems":2});
    let ids = json!({"type":"array","items":id,"minItems":1,"maxItems":1000});
    let flag = json!({"type":"boolean"});
    let direction = json!({"type":"integer","enum":[-1,1]});
    let reference = json!({"anyOf":[id, object(vec![("created",string.clone())])]});
    let mut workspace = vec![variant("new_job", vec![("name", string.clone())])];
    workspace.push(variant(
        "add_page",
        vec![
            ("job_id", id.clone()),
            ("name", string.clone()),
            ("size_mm", pair.clone()),
            ("origin_mm", pair.clone()),
        ],
    ));
    workspace.push(variant("set_active_page", vec![("page_id", id.clone())]));
    for kind in ["rename_job", "copy_job"] {
        workspace.push(variant(
            kind,
            vec![("job_id", id.clone()), ("name", string.clone())],
        ));
    }
    workspace.push(variant("delete_job", vec![("job_id", id.clone())]));
    workspace.push(variant(
        "reorder_job",
        vec![("job_id", id.clone()), ("direction", direction.clone())],
    ));
    workspace.push(variant(
        "rename_page",
        vec![("page_id", id.clone()), ("name", string.clone())],
    ));
    workspace.push(variant(
        "copy_page",
        vec![
            ("page_id", id.clone()),
            ("target_job_id", id.clone()),
            ("name", string.clone()),
        ],
    ));
    workspace.push(variant(
        "delete_page",
        vec![("page_id", id.clone()), ("delete_artwork", flag.clone())],
    ));
    workspace.push(variant(
        "reorder_page",
        vec![("page_id", id.clone()), ("direction", direction.clone())],
    ));
    workspace.push(variant(
        "set_page_size",
        vec![("page_id", id.clone()), ("size_mm", pair.clone())],
    ));
    workspace.push(variant("set_optimization",vec![
        ("job_id",id.clone()),
        ("settings_sha256",json!({"type":"string","pattern":"^[0-9a-f]{64}$"})),
        ("settings_json",json!({"type":"string","description":"Complete native Job optimization options as JSON DATA from workspace query:optimization. Preserve unrequested fields. Activate the requested Job first. Cancellable native preparation validates the proposal; no export or machine action."}))
    ]));
    workspace.push(variant("set_snapping",vec![
        ("settings_sha256",json!({"type":"string","pattern":"^[0-9a-f]{64}$"})),
        ("settings_json",json!({"type":"string","description":"Complete current native document Snap options as JSON DATA. Read workspace query:snapping; change only requested fields. Does not change global defaults or artwork."}))
    ]));
    workspace.push(variant("arrange_workspace", vec![]));
    workspace.push(variant(
        "move_objects_to_page",
        vec![
            ("object_ids", ids.clone()),
            ("page_id", id.clone()),
            ("preserve_workspace", flag.clone()),
        ],
    ));
    workspace.push(variant("detach_objects", vec![("object_ids", ids.clone())]));
    let variants = vec![
        variant(
            "create_series",
            vec![
                (
                    "source_ids",
                    json!({"type":"array","minItems":1,"uniqueItems":true,"items":{"type":"integer","minimum":1}}),
                ),
                ("inputs", series_inputs_schema()),
                ("dataset", series_dataset_schema()),
                ("bindings", series_bindings_schema()),
                ("layout", series_layout_schema()),
                ("generate", json!({"type":"boolean"})),
            ],
        ),
        variant(
            "update_series",
            vec![
                ("series_id", string.clone()),
                ("dataset", series_dataset_schema()),
                ("bindings", series_bindings_schema()),
                ("layout", series_layout_schema()),
                ("generate", json!({"type":"boolean"})),
                ("relayout", json!({"type":"boolean"})),
                ("decisions", series_decisions_schema()),
            ],
        ),
        variant(
            "import_series_attachment",
            vec![
                ("series_id", string.clone()),
                ("attachment_id", string.clone()),
                (
                    "mappings",
                    json!({"type":"array","items":object(vec![
                        ("field_id",string.clone()),
                        ("column",json!({"type":"integer","minimum":0,"maximum":255})),
                    ])}),
                ),
                (
                    "quantity_column",
                    json!({"anyOf":[{"type":"integer","minimum":0,"maximum":255},{"type":"null"}]}),
                ),
                ("generate", json!({"type":"boolean"})),
                ("relayout", json!({"type":"boolean"})),
                ("decisions", series_decisions_schema()),
            ],
        ),
        variant(
            "import_series_data",
            vec![
                ("series_id", string.clone()),
                ("text", string.clone()),
                ("delimiter", json!({"type":"string","enum":[",",";","\t"]})),
                (
                    "mappings",
                    json!({"type":"array","items":object(vec![
                        ("field_id",string.clone()),
                        ("column",json!({"type":"integer","minimum":0,"maximum":255})),
                    ])}),
                ),
                (
                    "quantity_column",
                    json!({"anyOf":[{"type":"integer","minimum":0,"maximum":255},{"type":"null"}]}),
                ),
                ("generate", json!({"type":"boolean"})),
                ("relayout", json!({"type":"boolean"})),
                ("decisions", series_decisions_schema()),
            ],
        ),
        variant(
            "edit_series_data",
            vec![
                ("series_id", string.clone()),
                ("inputs", series_inputs_schema()),
                ("generate", json!({"type":"boolean"})),
                ("relayout", json!({"type":"boolean"})),
                ("decisions", series_decisions_schema()),
            ],
        ),
        variant(
            "refresh_series_sources",
            vec![
                ("series_id", string.clone()),
                ("generate", json!({"type":"boolean"})),
                ("relayout", json!({"type":"boolean"})),
                ("decisions", series_decisions_schema()),
            ],
        ),
        variant("detach_series", vec![("series_id", string.clone())]),
        variant(
            "create_copies",
            vec![
                ("name", string.clone()),
                (
                    "sources",
                    json!({"type":"array","items":reference.clone(),"minItems":1,"maxItems":100}),
                ),
                ("spec", copy_spec_schema()),
                (
                    "guide",
                    json!({"anyOf":[reference.clone(),{"type":"null"}]}),
                ),
                ("world_offset_mm", pair.clone()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "update_copies",
            vec![
                ("object", reference.clone()),
                ("spec", copy_spec_schema()),
                (
                    "guide",
                    json!({"anyOf":[reference.clone(),{"type":"null"}]}),
                ),
            ],
        ),
        variant(
            "unlink_copies",
            vec![(
                "objects",
                json!({"type":"array","items":reference.clone(),"minItems":1,"maxItems":1000}),
            )],
        ),
        variant("explode_copies", vec![("object", reference.clone())]),
        variant(
            "create_image",
            vec![
                ("name", string.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                (
                    "asset",
                    object(vec![
                        ("object_id", id.clone()),
                        (
                            "content_sha256",
                            json!({"type":"string","minLength":64,"maxLength":64}),
                        ),
                    ]),
                ),
                ("origin_mm", pair.clone()),
                ("size_mm", pair.clone()),
                ("spec", image_spec_schema()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "import_image_attachment",
            vec![
                ("attachment_id", string.clone()),
                ("name", string.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("origin_mm", pair.clone()),
                ("size_mm", pair.clone()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "trace_image",
            vec![
                ("object", reference.clone()),
                ("layer", reference.clone()),
                ("settings", trace_settings_schema()),
            ],
        ),
        variant(
            "boolean_artwork",
            vec![
                ("base", reference.clone()),
                (
                    "others",
                    json!({"type":"array","minItems":1,"maxItems":1000,"items":reference.clone()}),
                ),
                (
                    "operation",
                    json!({"type":"string","enum":["union","difference","intersection","xor"]}),
                ),
                ("keep_original", flag.clone()),
                ("select_result", flag.clone()),
            ],
        ),
        variant(
            "offset_artwork",
            vec![
                (
                    "objects",
                    json!({"type":"array","minItems":1,"maxItems":1000,"items":reference.clone()}),
                ),
                (
                    "spec",
                    object(vec![
                        ("distance_mm", json!({"type":"number"})),
                        (
                            "count",
                            json!({"type":"integer","minimum":1,"maximum":1000}),
                        ),
                        (
                            "step_mm",
                            json!({"type":"number","minimum":0.001,"maximum":1000}),
                        ),
                        (
                            "side",
                            json!({"type":"string","enum":["outward_or_left","inward_or_right","both"]}),
                        ),
                        ("close_open", flag.clone()),
                        ("cap", json!({"type":"string","enum":["straight","round"]})),
                        (
                            "join",
                            json!({"type":"string","enum":["round","bevel","miter"]}),
                        ),
                        ("keep_original", flag.clone()),
                        ("select_result", flag.clone()),
                    ]),
                ),
            ],
        ),
        variant(
            "trace_image_centerline",
            vec![
                ("object", reference.clone()),
                (
                    "layer",
                    json!({"anyOf":[reference.clone(),{"type":"null"}]}),
                ),
                (
                    "settings",
                    object(vec![
                        (
                            "threshold",
                            json!({"type":"integer","minimum":0,"maximum":255}),
                        ),
                        ("max_pixels", json!({"type":"integer","minimum":1})),
                        ("max_paths", json!({"type":"integer","minimum":1})),
                        ("max_points", json!({"type":"integer","minimum":1})),
                    ]),
                ),
                (
                    "keep_isolated_marks",
                    json!({"type":"boolean","description":"Preserve isolated pixels as non-processing ReferenceOnly marks. False refuses a source containing isolated marks; never silently discard them."}),
                ),
            ],
        ),
        variant(
            "trace_image_colors",
            vec![
                ("object", reference.clone()),
                (
                    "settings",
                    object(vec![
                        (
                            "palette",
                            object(vec![
                                (
                                    "colors",
                                    json!({"type":"array","minItems":1,"maxItems":256,"items":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"integer","minimum":0,"maximum":255}}}),
                                ),
                                (
                                    "included",
                                    json!({"type":"array","minItems":1,"maxItems":256,"items":{"type":"boolean"}}),
                                ),
                                (
                                    "alpha_cutoff",
                                    json!({"type":"integer","minimum":0,"maximum":255}),
                                ),
                            ]),
                        ),
                        (
                            "output",
                            json!({"type":"string","enum":["fill_regions","unique_shared_outlines"]}),
                        ),
                    ]),
                ),
                (
                    "layer_mappings",
                    json!({"type":"array","minItems":1,"maxItems":256,"items":{"anyOf":[reference.clone(),{"type":"null"}]},"description":"Exactly one entry per palette color. Null leaves native output unassigned. Adjacent included Fill regions require distinct compatible same-Job Fill layers. Shared outlines require every entry null."}),
                ),
            ],
        ),
        variant(
            "update_image",
            vec![("object", reference.clone()), ("spec", image_spec_schema())],
        ),
        variant(
            "attach_text_to_path",
            vec![
                ("object", reference.clone()),
                ("guide", reference.clone()),
                ("path_spec", text_path_spec_schema()),
            ],
        ),
        variant(
            "update_text_on_path",
            vec![
                ("object", reference.clone()),
                ("text", text_spec_schema()),
                ("path_spec", text_path_spec_schema()),
            ],
        ),
        variant("detach_text_from_path", vec![("object", reference.clone())]),
        variant(
            "create_text",
            vec![
                ("name", string.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("origin_mm", pair.clone()),
                ("spec", text_spec_schema()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "update_text",
            vec![("object", reference.clone()), ("spec", text_spec_schema())],
        ),
        variant(
            "create_drawing",
            vec![
                ("name", string.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("source", drawing_source_schema()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "file_operation",
            vec![("request", crate::assistant::file_operations::schema())],
        ),
        variant(
            "preferences",
            vec![("request", crate::assistant::preferences::schema())],
        ),
        variant(
            "processing",
            vec![(
                "request",
                json!({"anyOf":[
                    variant("configure",vec![("configuration_sha256",json!({"type":"string","minLength":64,"maxLength":64})),("options",object(vec![
                        ("selected_only",json!({"type":"boolean"})),("start",json!({"type":"string","enum":["work_zero","current_position"]})),
                        ("anchor",json!({"type":"string","enum":["top_left","top_center","top_right","center_left","center","center_right","bottom_left","bottom_center","bottom_right"]})),
                        ("return_to_finish",json!({"type":"boolean"}))
                    ]))]),
                    variant("prepare",vec![("input_key",json!({"type":"string","minLength":64,"maxLength":64})),("open_preview",json!({"type":"boolean"}))]),
                    variant("show_preview",vec![("plan_id",json!({"type":"string","minLength":64,"maxLength":64}))]),
                    variant("review_export",vec![("plan_id",json!({"type":"string","minLength":64,"maxLength":64}))]),
                    variant("export",vec![("plan_id",json!({"type":"string","minLength":64,"maxLength":64})),("path",json!({"type":"string","minLength":1})),("overwrite",json!({"type":"boolean"}))])
                ]}),
            )],
        ),
        variant(
            "edit_material",
            vec![
                ("layer", reference.clone()),
                (
                    "layer_sha256",
                    json!({"type":"string","minLength":64,"maxLength":64}),
                ),
                (
                    "catalog_sha256",
                    json!({"type":"string","minLength":64,"maxLength":64}),
                ),
                ("family", json!({"type":"string","enum":["Vector","Image"]})),
                (
                    "edit",
                    json!({"anyOf":[
                        variant("apply",vec![("library_id",json!({"type":"string","minLength":1,"maxLength":100})),("recipe_id",json!({"type":"string","minLength":1,"maxLength":100})),("link",json!({"type":"boolean"}))]),
                        variant("refresh",vec![]),variant("unlink",vec![])
                    ]}),
                ),
            ],
        ),
        variant(
            "edit_processing",
            vec![
                ("layer", reference.clone()),
                (
                    "layer_sha256",
                    json!({"type":"string","minLength":64,"maxLength":64}),
                ),
                ("edit", processing_edit_schema()),
            ],
        ),
        variant(
            "nest_artwork",
            vec![
                (
                    "objects",
                    json!({"type":"array","items":reference.clone(),"minItems":1,"maxItems":crate::document::MAX_DOCUMENT_OBJECTS}),
                ),
                ("settings", nesting_settings_schema()),
            ],
        ),
        variant(
            "generate_calibration",
            vec![(
                "request",
                object(vec![
                    (
                        "config_json",
                        json!({"type":"string","description":"Complete native CalibrationConfig JSON DATA, from calibration query:new or new:<kind>. Use native defaults for unspecified parameters and the native kind process mode. Preserve unrequested fields; never script code."}),
                    ),
                    ("page_size_mm", pair.clone()),
                    ("margin_mm", json!({"type":"number","minimum":0})),
                    (
                        "replace_group",
                        json!({"anyOf":[id.clone(),{"type":"null"}]}),
                    ),
                    (
                        "publication_sha256",
                        json!({"anyOf":[{"type":"string","pattern":"^[0-9a-f]{64}$"},{"type":"null"}]}),
                    ),
                ]),
            )],
        ),
        variant(
            "generate_box",
            vec![
                (
                    "definition_json",
                    json!({"type":"string","description":"Complete native BoxDefinition JSON DATA. Read boxes query:new for native defaults, or ID:definition to update. Preserve all unrequested fields; never code."}),
                ),
                (
                    "family_id",
                    json!({"anyOf":[string.clone(),{"type":"null"}]}),
                ),
                (
                    "family_version",
                    json!({"anyOf":[{"type":"string","pattern":"^[0-9a-f]{64}$"},{"type":"null"}]}),
                ),
                ("group_panels", flag.clone()),
                ("create_reference_sheet", flag.clone()),
                ("refresh_copies", flag.clone()),
            ],
        ),
        variant(
            "update_effects",
            vec![
                ("object", reference.clone()),
                (
                    "effect_version",
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$"}),
                ),
                ("spec", effect_spec_schema()),
            ],
        ),
        variant(
            "edit_path",
            vec![
                ("object", reference.clone()),
                (
                    "node_version",
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$"}),
                ),
                ("convert_to_contours", json!({"type":"boolean"})),
                ("clear_manual_bridges", json!({"type":"boolean"})),
                (
                    "tolerance_mm",
                    json!({"type":"number","exclusiveMinimum":0}),
                ),
                (
                    "edit",
                    json!({"anyOf":[
                        variant("trim",vec![("cutters",json!({"type":"array","items":path_reference_schema(),"minItems":1,"maxItems":100})),("picked_mm",pair.clone())]),
                        variant("trim_extend",vec![("boundary",path_reference_schema()),("endpoint",json!({"type":"string","enum":["start","end"]}))]),
                        variant("split",vec![("subpath",json!({"type":"integer","minimum":0})),("segment",json!({"type":"integer","minimum":0})),("t",json!({"type":"number","exclusiveMinimum":0,"exclusiveMaximum":1}))]),
                        variant("join",vec![("others",json!({"type":"array","items":path_reference_schema(),"minItems":1,"maxItems":999}))]),
                        variant("set_manual_bridges",vec![("anchors_mm",json!({"type":"array","items":pair.clone(),"maxItems":100,"description":"Complete desired manual anchor list in owner-frame mm. Native closed-contour projection; [] clears. Preserves editable source and geometry."}))]),
                        variant("round_corners",vec![("radius_mm",json!({"type":"number","exclusiveMinimum":0,"maximum":1000000}))]),
                        variant("round_corner",vec![("radius_mm",json!({"type":"number","exclusiveMinimum":0,"maximum":1000000})),("target",json!({"anyOf":[
                            variant("sharp",vec![("subpath",json!({"type":"integer","minimum":0})),("incoming_element",json!({"type":"integer","minimum":0})),("outgoing_element",json!({"type":"integer","minimum":0}))]),
                            variant("rounded",vec![("first_element",json!({"type":"integer","minimum":0})),("last_element",json!({"type":"integer","minimum":0}))])]}))]),
                        variant("stretch",vec![("bounds_mm",json!({"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4})),("delta_mm",pair.clone())])
                    ]}),
                ),
            ],
        ),
        variant(
            "edit_nodes",
            vec![
                ("object", reference.clone()),
                (
                    "node_version",
                    json!({"type":"string","pattern":"^[0-9a-f]{64}$"}),
                ),
                ("convert_to_contours", json!({"type":"boolean"})),
                ("edit", node_edit_schema()),
            ],
        ),
        variant(
            "update_drawing",
            vec![
                ("object", reference.clone()),
                ("source", drawing_source_schema()),
            ],
        ),
        variant(
            "create_code",
            vec![
                ("name", string.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("origin_mm", pair.clone()),
                ("spec", code_spec_schema()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "update_code",
            vec![("object", reference.clone()), ("spec", code_spec_schema())],
        ),
        variant(
            "import_svg",
            vec![
                ("name", string.clone()),
                (
                    "source",
                    json!({"type":"string","minLength":1,"maxLength":4194304}),
                ),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("origin_mm", pair.clone()),
                (
                    "fit_bounds_mm",
                    json!({"anyOf":[object(vec![
                    ("width_mm", json!({"anyOf":[{"type":"number","exclusiveMinimum":0},{"type":"null"}]})),
                    ("height_mm", json!({"anyOf":[{"type":"number","exclusiveMinimum":0},{"type":"null"}]})),
                ]), {"type":"null"}]}),
                ),
                (
                    "tolerance_mm",
                    json!({"type":"number","minimum":0.00000001,"maximum":0.1}),
                ),
            ],
        ),
        variant(
            "create_shape",
            vec![
                (
                    "shape",
                    json!({"type":"string","enum":["rectangle","ellipse"]}),
                ),
                ("name", string.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("origin_mm", pair.clone()),
                ("size_mm", pair.clone()),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "translate_artwork",
            vec![
                (
                    "objects",
                    json!({"type":"array","items":reference.clone(),"minItems":1,"maxItems":1000}),
                ),
                ("delta_mm", pair.clone()),
            ],
        ),
        variant(
            "select_artwork",
            vec![(
                "objects",
                json!({"type":"array","items":reference.clone(),"maxItems":1000}),
            )],
        ),
        variant(
            "insert_symbol",
            vec![
                ("symbol_id", string.clone()),
                ("content_sha256", string.clone()),
                (
                    "dimension",
                    json!({"type":"string","enum":["width","height","longest_side"]}),
                ),
                ("size_mm", number.clone()),
                ("page", reference.clone()),
                ("layer", reference.clone()),
                ("center_mm", pair.clone()),
                ("rotation_degrees", number.clone()),
                ("bind_as", string.clone()),
            ],
        ),
        variant("artwork", vec![("actions", artwork)]),
        variant("workspace", vec![("command", json!({"anyOf":workspace}))]),
        variant(
            "create_job",
            vec![
                ("name", string.clone()),
                ("bind_as", string.clone()),
                ("first_page_name", string.clone()),
                ("first_page_size_mm", pair.clone()),
                ("first_page_bind_as", string.clone()),
            ],
        ),
        variant(
            "create_page",
            vec![
                ("job", reference.clone()),
                ("name", string.clone()),
                ("size_mm", pair.clone()),
                ("origin_mm", pair.clone()),
                ("bind_as", string.clone()),
            ],
        ),
        variant("activate_page", vec![("page", reference.clone())]),
        variant("activate_layer", vec![("layer", reference.clone())]),
        variant(
            "update_layer",
            vec![
                ("layer", reference.clone()),
                (
                    "enabled",
                    json!({"anyOf":[{"type":"boolean"},{"type":"null"}],"description":"Processing output inclusion only; null preserves. Tool layers refuse."}),
                ),
                (
                    "visible",
                    json!({"anyOf":[{"type":"boolean"},{"type":"null"}],"description":"Display-only layer visibility; null preserves. Does not change processing output."}),
                ),
            ],
        ),
        variant(
            "create_layer",
            vec![
                ("job", reference.clone()),
                ("name", string.clone()),
                (
                    "color",
                    json!({"type":"array","items":{"type":"integer","minimum":0,"maximum":255},"minItems":3,"maxItems":3}),
                ),
                (
                    "mode",
                    json!({"type":"string","enum":["Line","Image","Fill","FillLine"]}),
                ),
                ("speed_mm_min", number.clone()),
                ("power_percent", number.clone()),
                ("enabled", flag),
                ("bind_as", string.clone()),
            ],
        ),
        variant(
            "rename_layer",
            vec![("layer", reference.clone()), ("name", string)],
        ),
        variant(
            "reorder_layer",
            vec![("layer", reference.clone()), ("direction", direction)],
        ),
        variant("remove_unused_layer", vec![("layer", reference.clone())]),
        variant(
            "assign_layer",
            vec![("object_ids", ids), ("layer", reference)],
        ),
    ];
    json!({"type":"array","maxItems":super::MAX_APPLICATION_STEPS,"items":{"anyOf":variants}})
}

pub fn series_dataset_schema() -> Value {
    object(vec![
        (
            "fields",
            json!({"type":"array","minItems":1,"maxItems":256,"items":object(vec![("id",json!({"type":"string"})),("label",json!({"type":"string"}))])}),
        ),
        (
            "rows",
            json!({"type":"array","maxItems":100000,"items":object(vec![("id",json!({"type":"string"})),("values",json!({"type":"array","items":{"type":"string"}})),("included",json!({"type":"boolean"})),("quantity",json!({"type":"string"}))])}),
        ),
        ("quantities", json!({"type":"boolean"})),
    ])
}
pub fn series_bindings_schema() -> Value {
    let number = json!({"type":"number"});
    json!({"type":"array","minItems":1,"items":object(vec![
        ("source_object_id",json!({"type":"integer","minimum":1})),("field_id",json!({"type":"string"})),
        ("required",json!({"type":"boolean"})),("prefix",json!({"type":"string"})),("suffix",json!({"type":"string"})),
        ("policy",json!({"type":"string","enum":["keep_size","wrap","reduce_to_fit"]})),
        ("width_mm",number.clone()),("height_mm",number.clone()),("minimum_height_mm",number),
        ("maximum_lines",json!({"type":"integer","minimum":1})),("kind",json!({"type":"string","enum":["text","code"]})),
    ])})
}
pub fn series_layout_schema() -> Value {
    let pair = json!({"type":"array","minItems":2,"maxItems":2,"items":{"type":"number"}});
    object(vec![
        ("mode", json!({"type":"string","enum":["page","matrix"]})),
        ("page_size_mm", pair.clone()),
        ("columns", json!({"type":"integer","minimum":1})),
        ("rows", json!({"type":"integer","minimum":1})),
        ("gap_mm", pair),
        ("margin_mm", json!({"type":"number"})),
        ("order", json!({"type":"string","enum":["rows","columns"]})),
    ])
}

pub fn series_inputs_schema() -> Value {
    let sequence = object(vec![
        ("start", json!({"type":"integer"})),
        ("step", json!({"type":"integer"})),
        (
            "count",
            json!({"type":"integer","minimum":0,"maximum":100000}),
        ),
        ("digits", json!({"type":"integer","minimum":0,"maximum":32})),
        ("prefix", json!({"type":"string"})),
        ("suffix", json!({"type":"string"})),
    ]);
    json!({"type":"array","items":object(vec![
        ("field_id",json!({"type":"string"})),
        ("values",json!({"anyOf":[variant("list",vec![("settings",json!({"type":"string"}))]),variant("sequence",vec![("settings",sequence)])]})),
    ])})
}

pub fn series_decisions_schema() -> Value {
    json!({"type":"array","items":object(vec![("item_key",json!({"type":"string"})),("decision",json!({"type":"string","enum":["detach","replace"]}))])})
}

pub fn trace_settings_schema() -> Value {
    let number = json!({"type":"number"});
    let integer = json!({"type":"integer","minimum":0});
    object(vec![
        (
            "preset",
            json!({"type":"string","enum":["Binary","Poster","Photo"]}),
        ),
        (
            "fit",
            json!({"type":"string","enum":["Pixel","Polygon","Spline"]}),
        ),
        (
            "threshold",
            json!({"type":"integer","minimum":0,"maximum":255}),
        ),
        ("filter_speckle", integer.clone()),
        ("corner_threshold_degrees", integer.clone()),
        ("length_threshold_px", number.clone()),
        ("max_iterations", integer.clone()),
        ("splice_threshold_degrees", integer.clone()),
        ("simplify_px", json!({"anyOf":[number,{"type":"null"}]})),
        ("max_pixels", integer.clone()),
        ("max_shapes", integer.clone()),
        ("max_commands", integer),
    ])
}
