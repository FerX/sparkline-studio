//! Bounded read projections. Raw embedded sources and host paths never leave here.
use super::super::chat::{ReadFamily, SceneRead};
use crate::document::Document;
use crate::symbols::SymbolCatalog;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_READ_BYTES: usize = 48 * 1024;
const OVERVIEW_ROWS: usize = 32;
/// Same wire shape as a provider read: the rows the projection leaves out.
fn complete_objects_read(page_id: u64) -> Value {
    json!({"family":"object_list","target":{"location":page_id},"query":"","offset":0,"limit":100})
}

/// Explicit first-page projection; complete records remain available through workspace reads.
pub fn workspace_overview(
    summary: &crate::assistant::direct::DirectDocumentSummary,
) -> Result<Value, String> {
    let active_layer = summary
        .jobs
        .iter()
        .find(|j| j.id == summary.active_job_id)
        .map(|j| j.active_layer_id);
    let jobs = summary
        .jobs
        .iter()
        .enumerate()
        .filter(|(n, j)| *n < OVERVIEW_ROWS || j.id == summary.active_job_id)
        .map(|(_, j)| serde_json::to_value(j))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Could not project Jobs")?;
    let pages = summary
        .pages
        .iter()
        .enumerate()
        .filter(|(n, p)| *n < OVERVIEW_ROWS || p.id == summary.active_page_id)
        .map(|(_, p)| serde_json::to_value(p))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Could not project Pages")?;
    let layers = summary
        .layers
        .iter()
        .enumerate()
        .filter(|(n, l)| *n < OVERVIEW_ROWS || Some(l.id) == active_layer)
        .map(|(_, l)| serde_json::to_value(l))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "Could not project layers")?;
    Ok(
        json!({"document_id":summary.document_id,"revision":summary.revision,"name":summary.name,
        "active_job_id":summary.active_job_id,"active_page_id":summary.active_page_id,"selection":summary.selection,
        "job_count":summary.jobs.len(),"page_count":summary.pages.len(),"layer_count":summary.layers.len(),
        "jobs_truncated":jobs.len()<summary.jobs.len(),"pages_truncated":pages.len()<summary.pages.len(),"layers_truncated":layers.len()<summary.layers.len(),
        "jobs":jobs,"pages":pages,"layers":layers,
        "complete_workspace_read":{"family":"workspace","target":null,"query":"","offset":0,"limit":100}}),
    )
}

pub fn active_context(
    document: &Document,
    revision: u64,
    selected: &[u64],
) -> Result<Value, String> {
    let mut context = crate::assistant::DocumentReadModel::capture(document, revision, selected);
    let total = context.layers.len();
    let active = context.active_layer_id;
    context.layers = context
        .layers
        .into_iter()
        .enumerate()
        .filter(|(n, l)| *n < OVERVIEW_ROWS || l.id == active)
        .map(|(_, l)| l)
        .collect();
    let truncated = context.layers.len() < total;
    context.truncated |= truncated;
    // Every identity stays; only the first page of rows travels with each turn,
    // selected artwork first. Paginated reads return the remaining rows.
    let object_count = document.active_objects().count();
    let object_ids: Vec<u64> = context.objects.iter().map(|object| object.id).collect();
    if context.objects.len() > OVERVIEW_ROWS {
        let chosen: std::collections::HashSet<_> = context.selected_ids.iter().copied().collect();
        context
            .objects
            .sort_by_key(|object| !chosen.contains(&object.id));
        context.objects.truncate(OVERVIEW_ROWS);
        context.truncated = true;
    }
    let mut result = serde_json::to_value(context).map_err(|_| "Could not project active Page")?;
    result["object_count"] = json!(object_count);
    result["all_object_ids"] = json!(object_ids);
    result["complete_objects_read"] = complete_objects_read(document.active_page);
    result["layer_count"] = json!(total);
    result["layers_truncated"] = json!(truncated);
    Ok(result)
}

fn bounded(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn page(values: Vec<Value>, offset: usize, limit: usize) -> Value {
    let total = values.len();
    let mut output = Vec::new();
    let mut bytes = 0;
    for value in values.into_iter().skip(offset).take(limit) {
        let size = value.to_string().len();
        if bytes + size > MAX_READ_BYTES {
            break;
        }
        bytes += size;
        output.push(value);
    }
    let next = offset.saturating_add(output.len());
    json!({"items":output,"offset":offset,"total":total,"next_offset":if next < total {Some(next)} else {None}})
}

pub(crate) fn page_window(values: Vec<Value>, total: usize, offset: usize, limit: usize) -> Value {
    let mut result = page(values, 0, limit);
    let count = result["items"].as_array().unwrap().len();
    result["offset"] = json!(offset);
    result["total"] = json!(total);
    result["next_offset"] = json!(if offset.saturating_add(count) < total {
        Some(offset + count)
    } else {
        None
    });
    result
}

pub fn capture(
    document: &Document,
    request: &SceneRead,
    catalog: &SymbolCatalog,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    capture_with_fonts(document, request, catalog, cancel, None)
}

pub fn capture_with_fonts(
    document: &Document,
    request: &SceneRead,
    catalog: &SymbolCatalog,
    cancel: &AtomicBool,
    fonts: Option<&crate::font_catalog::FontCatalog>,
) -> Result<Value, String> {
    request.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Chat read cancelled".into());
    }
    let result = match request.family {
        ReadFamily::Workspace
            if request.query == "optimization"
                || request.query == "reference_sheets"
                || request.query.starts_with("reference_sheet:")
                || request.query.starts_with("points:") =>
        {
            super::workspace_read::capture(document, request, cancel)?
        }
        ReadFamily::Workspace if request.query == "snapping" => {
            json!({"settings":document.snapping,"settings_sha256":crate::commands::snapping::fingerprint(&document.snapping)?,
                "scope":"Current document only. Preserve every unrequested field; settings_json is complete native JSON data. Defaults/preferences are separate."})
        }
        ReadFamily::Workspace => {
            let mut records = Vec::new();
            for job in &document.jobs {
                records.push(json!({"kind":"job","id":job.id,"name":bounded(&job.name,128),"active_layer_id":job.active_layer}));
            }
            for p in &document.pages {
                records.push(json!({"kind":"page","id":p.id,"job_id":p.job_id,"name":bounded(&p.name,128),"size_mm":p.size,"origin_workspace_mm":p.origin,"visible":p.visible}));
            }
            for l in &document.layers {
                records.push(json!({"kind":"layer","id":l.id,"job_id":l.job_id,"name":bounded(&l.name,128),"enabled":l.enabled,"visible":l.view_enabled,"stage_count":l.program.stages().len()}));
            }
            for g in &document.groups {
                records.push(json!({"kind":"group","id":g.id,"name":bounded(&g.name,128),"member_ids":g.member_ids.iter().take(100).collect::<Vec<_>>(),"member_count":g.member_ids.len(),"members_truncated":g.member_ids.len()>100}));
            }
            for sheet in &document.reference_sheets {
                records.push(json!({"kind":"reference_sheet","id":sheet.id,"owner_id":sheet.owner_id,
                    "name":bounded(&sheet.name,128),"name_truncated":sheet.name.chars().count()>128,
                    "size_mm":sheet.size_mm,"processing":false,"source_query":format!("reference_sheet:{}",sheet.id)}));
            }
            page(records, request.offset, request.limit)
        }
        ReadFamily::Symbols => {
            let query = match request.query.trim().to_lowercase().as_str() {
                "albero" => "tree".to_owned(),
                "casa" => "house".to_owned(),
                "cuore" => "heart".to_owned(),
                "stella" => "star".to_owned(),
                "cerchio" => "circle".to_owned(),
                "fiore" => "flower".to_owned(),
                _ => request.query.clone(),
            };
            let matches = catalog.search(&query, catalog.len(), cancel);
            let total = matches.len();
            let mut records = Vec::new();
            for entry in matches.into_iter().skip(request.offset).take(request.limit) {
                let proposal = catalog.place(&entry.stored.id, 1., cancel)?;
                records.push(json!({"id":entry.stored.id,"title":entry.stored.title,"category":entry.category,
                    "collection":entry.stored.collection,"collection_version":entry.stored.collection_version,
                    "content_sha256":entry.stored.content_sha256,"normalized_footprint_mm":proposal.footprint_mm,
                    "source_url":entry.stored.source_url,"license_spdx":entry.stored.license.spdx,
                    "author":entry.stored.license.author,"license_url":entry.stored.license.license_url,
                    "notice":bounded(&entry.stored.license.notice,256),"notice_truncated":entry.stored.license.notice.chars().count()>256}));
            }
            let mut result = page(records, 0, request.limit);
            let n = result["items"].as_array().unwrap().len();
            result["offset"] = json!(request.offset);
            result["total"] = json!(total);
            result["next_offset"] = json!(if request.offset + n < total {
                Some(request.offset + n)
            } else {
                None
            });
            result["query_used"] = json!(query);
            result["search_mode"] = json!("deterministic English token/prefix search with a small explicit Italian alias list; no downloads");
            result
        }
        ReadFamily::Measurements
        | ReadFamily::Artwork
        | ReadFamily::GroupMembers
        | ReadFamily::Distance => super::query::capture(document, request, cancel)?,
        ReadFamily::VisualPreview => {
            return Err("Visual preview requires a host image transport snapshot".into())
        }
        ReadFamily::DatasetAttachments => {
            return Err("Dataset attachments require a host turn snapshot".into())
        }
        ReadFamily::FileIo => return Err("File operations require a native host snapshot".into()),
        ReadFamily::Preferences => return Err("Preferences require a native host snapshot".into()),
        ReadFamily::Preparation => {
            return Err("Preparation reads require a native host snapshot".into())
        }
        ReadFamily::Materials => {
            return Err("Material reads require a host catalog snapshot".into())
        }
        ReadFamily::Processing => super::processing_read::capture(document, request, cancel)?,
        ReadFamily::Nesting => super::nesting_read::capture(request, cancel)?,
        ReadFamily::Calibration => super::calibration_read::capture(document, request, cancel)?,
        ReadFamily::Boxes => super::box_read::capture(document, request, cancel)?,
        ReadFamily::Effects => super::effect_read::capture(document, request, cancel)?,
        ReadFamily::Nodes => super::node_read::capture(document, request, cancel)?,
        ReadFamily::Corners => super::node_read::capture_corners(document, request, cancel)?,
        ReadFamily::Series => super::series_read::capture(document, request, cancel)?,
        ReadFamily::ImageAssets => {
            let rows = crate::commands::image::asset_rows(document, &request.query, cancel)?;
            let mut result = page(rows, request.offset, request.limit);
            result["scope"]=json!("Existing document image originals only; no pixels, paths, uploads or visual understanding. Use exact returned reference for create_image.");
            result
        }
        ReadFamily::ImagePalette => crate::commands::image_trace::palette_read(
            document,
            &request.query,
            request.offset,
            request.limit,
            cancel,
        )?,
        ReadFamily::Fonts => {
            let values = crate::commands::text::font_rows_with_system(
                document,
                &request.query,
                cancel,
                fonts,
            )?;
            let mut result = page(values, request.offset, request.limit);
            result["scope"] = json!(if fonts.is_some() {
                "Bundled, document-embedded and admitted system fonts. No paths or binary font data are included."
            } else {
                "Bundled faces and fonts already embedded in Text artwork; system discovery is not available for this client. No paths or binary font data are included."
            });
            result
        }
        ReadFamily::Capabilities => {
            let schema = crate::assistant::chat_schema::reply_schema();
            let variants = schema["properties"]["operations"]["items"]["anyOf"]
                .as_array()
                .ok_or("Capability schema is unavailable")?;
            let query = request.query.trim();
            if query.is_empty() {
                return Ok(super::capabilities::catalog());
            }
            if query.contains(',') {
                let mut families = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for name in query.split(',').map(str::trim) {
                    if !seen.insert(name) {
                        return Err("Duplicate capability family".into());
                    }
                    super::capabilities::get(name).ok_or("Unknown capability family")?;
                    let mut part = request.clone();
                    part.query = name.into();
                    families.push(capture_with_fonts(document, &part, catalog, cancel, fonts)?);
                }
                return Ok(
                    json!({"families":families,"instructions":"All requested available families are loaded together. Batch independent native operations; use one private Python script for SDK-supported dependent edits and local fresh reads; host-runtime box generation/nesting use normal operations."}),
                );
            }
            let family = super::capabilities::get(query).ok_or("Unknown capability family")?;
            if !family.available {
                return Ok(super::capabilities::describe(family));
            }
            if query == "measurements" {
                return Ok(
                    json!({"family":"measurements","available":true,"effect":"read_only",
                    "read_contracts":{
                        "objects":"Read family:measurements with query empty and optional typed target.object_ids/location filters. Returns native bounds/length/area; follow next_offset. Source f64 mm, not screen pixels.",
                        "two_objects":"Read family:distance with query empty, target.object_ids exactly two existing artwork IDs sharing a Page or Unplaced owner, no other filters, offset0. Native contour distance, not only bounding boxes.",
                        "two_points":"Read family:workspace with query points: followed by JSON DATA {page_id:integer,points_mm:[[x1,y1],[x2,y2]]}. Use existing current Page ID from context. Exact Page-local f64 mm, Y down; returns signed dx_mm/dy_mm, distance_mm and native angle_degrees. Workspace origin is not added. No document changes or physical measurement."
                    }}),
                );
            }
            if query == "vision" {
                return Ok(
                    json!({"family":"vision","available":true,"read_family":"visual_preview",
                    "instructions":"Request visual_preview with target:null for active Page, or target.object_ids/location for one owner. Other filters are unsupported. query must be empty. offset/limit paginate metadata, not rendered artwork. The host sends a native image with source IDs, f64 bounds, revision and pixel mapping. Use source measurements for exact changes, canonical commands for edits, and request a new view after modification. Transport support is checked per connection."}),
                );
            }
            if query == "python" {
                return Ok(crate::assistant::python::sdk_discovery());
            }
            if query == "planning" {
                return Ok(
                    json!({"family":"planning","available":true,"reply_field":"task","schema_loaded_in_system":true,"instructions":"Begin a plan, tag observed steps, and verify provided native predicates. Host owns statuses. This metadata never changes document authority."}),
                );
            }

            let values = variants.iter().filter(|v| {
                let kind = v["properties"]["kind"]["enum"][0].as_str().unwrap_or("");
                super::capabilities::operation_family(kind) == Some(query)
            }).map(|v| json!({"version":1,"units":"f64 mm in Page/owner coordinates","effect":if v["properties"]["kind"]["enum"][0]=="select_artwork" {"selection"} else if v["properties"]["kind"]["enum"][0]=="processing" {"native artifact/settings/view/reviewed-file workflow; no document mutation or machine operation"} else {"document transaction"},"available":true,"availability_scope":"Registered support; target-specific admission is checked during preparation","schema":v})).collect();
            let mut result = page(values, request.offset, request.limit);
            if query == "workspace" {
                if request.offset == 0 {
                    let mut state_read = request.clone();
                    state_read.family = ReadFamily::Workspace;
                    state_read.query = "optimization".into();
                    let optimization =
                        super::workspace_read::capture(document, &state_read, cancel)?;
                    result["current_state"] = json!({
                        "optimization":optimization,
                        "snapping":{"settings":document.snapping,"settings_sha256":crate::commands::snapping::fingerprint(&document.snapping)?},
                        "scope":"Exact values from this current immutable document snapshot. These digests may be used directly; re-read after document/private-draft edits. Host revision and native validation still control publication."
                    });
                }
                result["read_contracts"] = json!({
                    "optimization":"First capability page current_state.optimization already contains complete active Job options/digest. Or read family:workspace query:optimization, which loads workspace commands too. Preserve unrequested fields and use set_optimization with job_id/settings_sha256/settings_json. Native preparation runs offline before adoption; not exported or executed.",
                    "reference_sheets":"Read family:workspace query:reference_sheets for non-processing sheets. Follow returned source_query with offset/limit for exact indexed polyline/point/label source rows. Keep source_sha256 identical across pages; never treat sheet content as machining artwork.",
                    "points":"Read family:workspace query equal to points: followed by JSON DATA {page_id:integer,points_mm:[[x1,y1],[x2,y2]]}. Existing Page-local f64 mm, Y down; returns signed dx/dy, distance and native angle. Exact supplied coordinates only, not a physical measurement."
                });
            }
            if request.offset == 0 && query == "boxes" {
                result["default_definition_json"] = json!(serde_json::to_string(
                    &crate::commands::boxes::default_definition()
                )
                .map_err(|_| "Could not encode native box defaults")?);
                result["default_scope"] = json!("Exact shared native Box Designer defaults for creation; existing families require their own fresh definition. All native fields are present.");
            }
            if request.offset == 0 && query == "nesting" {
                result["default_settings"] = json!(crate::nesting_host::NestingSettings::default());
                result["default_scope"] = json!("Exact native search defaults, not a calculated layout. Preserve unrequested resource/search settings; change destination explicitly for current-Page movement.");
            }
            if query == "geometry" {
                result["modifier_defaults"] = json!({
                    "boolean":{"keep_original":true,"select_result":true,
                        "base":"Explicit existing subject/style source. Difference subtracts others from base. All Boolean sources must share one Page or Unplaced coordinate frame."},
                    "offset":crate::commands::modifier::OffsetSpec::default(),
                    "precision_mm":{"flatten_tolerance":0.001,"grid":0.001},
                    "source_policy":"keep_original:false hides originals without deleting source records; hidden objects are excluded from processing. Outputs retain native style, processing policy and imported contributors. Offsets map each output to its source owner; cross-Page Boolean is rejected.",
                    "composition":"Independent edits use one operation array. For dependent results in internal Python, app.apply returns only prepared_steps; call app.read_scene()['selected_ids'] after select_result:true, then apply the next native operation to those actual IDs in the same private draft. One final host publication/Undo.",
                    "offset_semantics":"outward_or_left grows closed material and offsets each open subpath to its left; inward_or_right insets closed material and offsets open subpaths to their right; both emits both. Open parallels from the same source, distance and side form one object. close_open joins open bands into one material result per source and distance using the selected cap. Direction still applies to closed regions. Count/step repeat the offset at successive distances.",
                    "cancellation":"Host worker checks capture, between offset pieces and admission. Fixed-grid native library calls are not internally interruptible; cancelled/stale results cannot publish. Report returned maximum error/diagnostics honestly."
                });

                result["read_contracts"] = json!({"corners":{
                    "query":"Explicit object ID as a string; available inside Python app.read('corners',query=str(object_id))",
                    "fields":["object_id","node_version","tolerance_mm","requires_conversion","requires_unlink","manual_bridge_count","total","offset","items","next_offset"],
                    "items":"List of {position_mm:[x,y],radius_mm:number|null,target:exact round_corner address}. Read result['items']; follow next_offset for additional items. position_mm is the original sharp intersection even for an existing fillet.",
                    "instructions":"Reuse node_version, tolerance_mm and the chosen item's target directly. Read again after each private edit; addresses/versions change. This read also supplies bridge and conversion flags; a separate nodes read is unnecessary for corner edits. Respect requires_unlink and manual_bridge_count; never discard either implicitly."
                }});
            }
            if query == "images" {
                result["trace_defaults"] =
                    json!(crate::image_tools::SmoothTraceSettings::default());
                result["centerline_defaults"] =
                    json!(crate::image_tools::CenterlineSettings::default());
                result["palette_read"] = json!({"family":"image_palette","query":"JSON data {object_id:existing raster ID,count:8,alpha_cutoff:1}; empty query returns defaults. Follow next_offset and keep source_sha256 identical across pages. Uses native adjusted color pixels; no upload or document change.","color_output":["fill_regions","unique_shared_outlines"],"instructions":"Choose explicit palette colors/included mask/alpha_cutoff, and one layer_mappings entry per color. Null leaves outputs unassigned; Fill mappings require compatible same-Job Fill layers and adjacent included colors must not share one layer. Shared outlines require all-null mappings and remain LineOnly. Centerline uses optional Line layer; preserve isolated marks as ReferenceOnly. Native source image and all peers remain unchanged."});
            }
            result
        }
        ReadFamily::Scene => return Err("Scene reads belong to DirectSession".into()),
        ReadFamily::DocumentIndex | ReadFamily::Summary | ReadFamily::ObjectList => {
            return Err("Compact reads require a host revision snapshot".into())
        }
    };
    if cancel.load(Ordering::Acquire) {
        return Err("Chat read cancelled".into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(family: ReadFamily, query: &str, offset: usize) -> SceneRead {
        SceneRead {
            family,
            target: None,
            query: query.into(),
            offset,
            limit: 2,
        }
    }
    #[test]
    fn symbol_alias_search_is_real_bounded_and_does_not_claim_missing_content() {
        let catalog = SymbolCatalog::builtins();
        let document = Document::default();
        let cancel = AtomicBool::new(false);
        let result = capture(
            &document,
            &request(ReadFamily::Symbols, "stella", 0),
            &catalog,
            &cancel,
        )
        .unwrap();
        assert_eq!(result["items"][0]["id"], "sparkline:star");
        assert!(result["items"][0]["content_sha256"].as_str().unwrap().len() == 64);
        let absent = capture(
            &document,
            &request(ReadFamily::Symbols, "albero", 0),
            &catalog,
            &cancel,
        )
        .unwrap();
        assert_eq!(absent["total"], 0);
        assert_eq!(absent["query_used"], "tree");
    }
    #[test]
    fn workspace_pagination_and_measurement_keep_real_ids_units_and_editable_sources() {
        let catalog = SymbolCatalog::builtins();
        let mut document = Document::default();
        let id = document.add(
            "Too far",
            crate::document::Geometry::Rectangle,
            [299., 0.],
            [30., 40.],
        );
        let first = capture(
            &document,
            &request(ReadFamily::Workspace, "", 0),
            &catalog,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(first["items"].as_array().unwrap().len(), 2);
        assert_eq!(first["next_offset"], 2);
        let measurements = capture(
            &document,
            &request(ReadFamily::Measurements, "", 0),
            &catalog,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(measurements["items"][0]["id"], id);
        assert_eq!(measurements["items"][0]["size_mm"], json!([30., 40.]));
        assert_eq!(measurements["items"][0]["outside_page"], true);
    }
    #[test]
    fn capability_discovery_uses_the_executed_schema_and_refuses_unknown_families() {
        let catalog = SymbolCatalog::builtins();
        let document = Document::default();
        let result = capture(
            &document,
            &request(ReadFamily::Capabilities, "symbols", 0),
            &catalog,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            result["items"][0]["schema"]["properties"]["kind"]["enum"][0],
            "insert_symbol"
        );
        assert!(capture(
            &document,
            &request(ReadFamily::Capabilities, "shell", 0),
            &catalog,
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(capture(
            &document,
            &request(ReadFamily::Workspace, "", 0),
            &catalog,
            &AtomicBool::new(true)
        )
        .is_err());
    }

    #[test]
    fn known_unavailable_families_have_explicit_reasons_without_loading_schemas() {
        let catalog = SymbolCatalog::builtins();
        let document = Document::default();
        let result = capture(
            &document,
            &request(ReadFamily::Capabilities, "plugins", 0),
            &catalog,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result["available"], false);
        assert!(result["reason"]
            .as_str()
            .unwrap()
            .contains("not implemented"));
        assert!(result.get("schema").is_none());
        let result = capture(
            &document,
            &request(ReadFamily::Capabilities, "", 0),
            &catalog,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(result["families"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["family"] == "workspace" && f["available"] == true));
        assert!(!result.to_string().contains("first_page_bind_as"));
    }

    #[test]
    fn large_workspace_overview_keeps_active_records_and_full_pages_remain_readable() {
        let mut document = Document::default();
        for n in 0..1000 {
            let mut page = document.pages[0].clone();
            page.id = document.next_page_id;
            document.next_page_id += 1;
            page.name = format!("Projection page {n}");
            document.pages.push(page);
        }
        document.active_page = document.pages.last().unwrap().id;
        document.validate().unwrap();
        let before = document.clone();
        let session =
            crate::assistant::direct::DirectSession::new("projection".into(), &document, 3, &[])
                .unwrap();
        let summary = session.overview(&document, 3).unwrap();
        let projected = workspace_overview(&summary).unwrap();
        assert_eq!(projected["page_count"], 1001);
        assert_eq!(projected["pages_truncated"], true);
        assert!(projected["pages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == document.active_page));
        assert!(projected.to_string().len() < serde_json::to_string(&summary).unwrap().len());
        let mut read = request(ReadFamily::Workspace, "", 1001);
        read.limit = 1;
        let complete = capture(
            &document,
            &read,
            &SymbolCatalog::builtins(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(complete["items"][0]["id"], document.active_page);
        assert_eq!(document, before);
    }
}

#[cfg(test)]
mod combined_capability_tests {
    use super::*;
    #[test]
    fn measurement_discovery_registers_no_mutation_schema() {
        let document = Document::default();
        let request = SceneRead {
            family: ReadFamily::Capabilities,
            target: None,
            query: "measurements".into(),
            offset: 0,
            limit: 100,
        };
        let value = capture(
            &document,
            &request,
            &SymbolCatalog::builtins(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(value["effect"], "read_only");
        assert!(value["read_contracts"]["two_points"]
            .as_str()
            .unwrap()
            .contains("points:"));
        let mut scope = crate::assistant::chat_context::SchemaScope::default();
        let before = scope.schema();
        scope.enable("measurements").unwrap();
        assert_eq!(scope.schema(), before);
    }
    #[test]
    fn workspace_discovery_supplies_current_complete_options_without_mutation_or_later_page_duplication(
    ) {
        let mut document = Document::default();
        let before = document.clone();
        let catalog = SymbolCatalog::builtins();
        let cancel = AtomicBool::new(false);
        let mut request = SceneRead {
            family: ReadFamily::Capabilities,
            target: None,
            query: "workspace".into(),
            offset: 0,
            limit: 100,
        };
        let first = capture(&document, &request, &catalog, &cancel).unwrap();
        assert_eq!(
            first["current_state"]["snapping"]["settings"],
            serde_json::to_value(&document.snapping).unwrap()
        );
        assert_eq!(
            first["current_state"]["optimization"]["settings_sha256"],
            crate::commands::optimization::fingerprint(&document, document.active_job).unwrap()
        );
        assert_eq!(first["current_state"]["optimization"]["persisted"], false);
        assert_eq!(document, before);
        request.offset = 1;
        assert!(capture(&document, &request, &catalog, &cancel)
            .unwrap()
            .get("current_state")
            .is_none());
        request.offset = 0;
        request.query = "workspace,python".into();
        let combined = capture(&document, &request, &catalog, &cancel).unwrap();
        assert_eq!(
            combined["families"][0]["current_state"],
            first["current_state"]
        );
        assert!(combined["families"][1].get("current_state").is_none());
        document.snapping.enabled = true;
        document.jobs[0].optimization = Some(
            crate::path_optimization::OptimizationProfile::new(
                crate::path_optimization::OptimizationSettings {
                    enabled: true,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        request.query = "workspace".into();
        let fresh = capture(&document, &request, &catalog, &cancel).unwrap();
        assert_ne!(
            fresh["current_state"]["snapping"]["settings_sha256"],
            first["current_state"]["snapping"]["settings_sha256"]
        );
        assert_ne!(
            fresh["current_state"]["optimization"]["settings_sha256"],
            first["current_state"]["optimization"]["settings_sha256"]
        );
        assert_eq!(fresh["current_state"]["optimization"]["persisted"], true);
        assert!(capture(&document, &request, &catalog, &AtomicBool::new(true)).is_err());
    }
    #[test]
    fn related_capabilities_are_complete_in_one_read_and_bad_names_are_not_silently_dropped() {
        let document = Document::default();
        let catalog = SymbolCatalog::builtins();
        let cancel = AtomicBool::new(false);
        let request = SceneRead {
            family: ReadFamily::Capabilities,
            target: None,
            query: "geometry,python".into(),
            offset: 0,
            limit: 20,
        };
        let result = capture(&document, &request, &catalog, &cancel).unwrap();
        assert_eq!(result["families"].as_array().unwrap().len(), 2);
        assert!(result.to_string().contains("round_corner"));
        assert!(result.to_string().contains("app.apply"));
        let mut source = document.clone();
        let id = source.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [30., 20.],
        );
        let read = SceneRead {
            family: ReadFamily::Corners,
            query: id.to_string(),
            ..request.clone()
        };
        let actual = capture(&source, &read, &catalog, &cancel).unwrap();
        for field in result["families"][0]["read_contracts"]["corners"]["fields"]
            .as_array()
            .unwrap()
        {
            assert!(
                actual.get(field.as_str().unwrap()).is_some(),
                "Discovered corner field is absent from the SDK result"
            );
        }
        assert_eq!(actual["items"].as_array().unwrap().len(), 4);
        for query in ["geometry,unknown", "python,python", "geometry,"] {
            let mut bad = request.clone();
            bad.query = query.into();
            assert!(capture(&document, &bad, &catalog, &cancel).is_err());
        }
    }
}
