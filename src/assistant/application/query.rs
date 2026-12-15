//! Targeted read-only projections over source geometry and editable metadata.
use super::super::chat::{ReadFamily, SceneRead};
use crate::document::{ArtworkLocation, ContentSource, Document, Object};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Geometry,
    Text,
    TextOnPath,
    Effects,
    Image,
    Code,
    Symbol,
    Drawing,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArtworkQuery {
    pub object_ids: Vec<u64>,
    pub group_id: Option<u64>,
    pub location: Option<ArtworkLocation>,
    pub layer_id: Option<u64>,
    pub name_contains: Option<String>,
    pub source_kind: Option<SourceKind>,
    pub visible: Option<bool>,
    /// Read predicate only: every Page and the Unplaced artwork of this Job.
    pub job_id: Option<u64>,
    /// Read predicate only: native geometry kind; curves count as paths.
    pub kind: Option<crate::assistant::ObjectKind>,
}
impl ArtworkQuery {
    pub fn validate(&self) -> Result<(), String> {
        let ids: HashSet<_> = self.object_ids.iter().collect();
        if self.object_ids.len() > super::super::MAX_TARGETS || ids.len() != self.object_ids.len() {
            return Err("Read targets contain duplicate IDs or exceed supported limits".into());
        }
        if self.name_contains.as_ref().is_some_and(|s| s.len() > 256) {
            return Err("Name query is too long".into());
        }
        Ok(())
    }
}

pub fn source_kind(object: &Object) -> SourceKind {
    match &object.content_source {
        None if matches!(object.geometry, crate::document::Geometry::Image { .. }) => {
            SourceKind::Image
        }
        None => SourceKind::Geometry,
        Some(ContentSource::Text(_)) => SourceKind::Text,
        Some(ContentSource::TextOnPath(_)) => SourceKind::TextOnPath,
        Some(ContentSource::Effects(_)) => SourceKind::Effects,
        Some(ContentSource::Image(_)) => SourceKind::Image,
        Some(ContentSource::Code(_)) => SourceKind::Code,
        Some(ContentSource::Symbol(_)) => SourceKind::Symbol,
        Some(ContentSource::Drawing(_)) => SourceKind::Drawing,
    }
}
fn text_source(source: &crate::document::TextSource) -> Value {
    json!({"content":source.content,"font_family":source.font_family.chars().take(256).collect::<String>(),"font_family_truncated":source.font_family.chars().count()>256,"font_style":source.font_style.chars().take(128).collect::<String>(),"font_style_truncated":source.font_style.chars().count()>128,"font_weight":source.font_weight,
        "italic":source.italic,"welded":source.welded,"bend_angle_degrees":source.bend_angle_degrees,"font_embedded":true,
        "face_index":source.face_index,"monoline":source.monoline,"height_mm":source.height_mm,"line_height_mm":source.line_height_mm,
        "letter_spacing_mm":source.letter_spacing_mm,"horizontal_align":source.horizontal_align,"vertical_align":source.vertical_align,"uppercase":source.uppercase})
}
fn source_metadata(object: &Object) -> Value {
    match &object.content_source {
        None if matches!(object.geometry, crate::document::Geometry::Image { .. }) => {
            let crate::document::Geometry::Image { width, height, .. } = &object.geometry else {
                unreachable!()
            };
            json!({"original_retained":true,"original_bytes_omitted":true,"original_pixels":[width,height],"original_physical_mm":object.size,
                "crop":null,"flip_horizontal":false,"flip_vertical":false,"quarter_turn":crate::image_tools::QuarterTurn::None,"tone":crate::image_tools::ToneSettings::default(),"source_semantics":"Raw image; first edit captures its immutable original"})
        }
        None => json!(null),
        Some(ContentSource::Text(source)) => text_source(source),
        Some(ContentSource::TextOnPath(source)) => {
            json!({"text":text_source(&source.text),"source_text_id":source.source_text_id,"source_path_id":source.source_path_id,
            "text_anchor_mm":source.text_anchor.unwrap_or(object.origin),"text_anchor_is_legacy_fallback":source.text_anchor.is_none(),"use_kerning":source.use_kerning,"guide_semantics":"immutable snapshot; explicit reattachment refreshes it",
            "path_operation_count":source.path_ops.len(),"alignment":source.alignment,"alignment_name":match source.alignment {1=>"center",2=>"end",_=>"start"},"start_offset_mm":source.start_offset_mm,
            "baseline_offset_mm":source.baseline_offset_mm,"extra_spacing_mm":source.extra_spacing_mm,"reverse_path":source.reverse_path,"tolerance_mm":source.tolerance_mm})
        }
        Some(ContentSource::Effects(source)) => {
            json!({"enabled":source.enabled,"stage_count":source.stages.len(),"tolerance_mm":source.tolerance_mm,"parameters_require_effects_capability":true})
        }
        Some(ContentSource::Image(source)) => {
            json!({"original_retained":true,"original_bytes_omitted":true,"original_pixels":[source.original.width,source.original.height],"original_physical_mm":source.original.physical_mm,"crop":source.crop,"flip_horizontal":source.flip_horizontal,"flip_vertical":source.flip_vertical,"quarter_turn":source.quarter_turn,"tone":source.tone})
        }
        Some(ContentSource::Code(source)) => {
            json!({"kind":source.kind,"content":source.content.chars().take(4096).collect::<String>(),"content_truncated":source.content.chars().count()>4096,"sizing":source.sizing,"qr":source.qr,"linear":source.linear,"caption":source.caption})
        }
        Some(ContentSource::Symbol(source)) => {
            json!({"id":source.id,"title":source.title,"collection":source.collection,"collection_version":source.collection_version,"source_url":source.source_url,"content_sha256":source.content_sha256,"license":source.license})
        }
        Some(ContentSource::Drawing(source)) => {
            json!({"kind":source.kind,"points":source.points.iter().take(100).collect::<Vec<_>>(),"point_count":source.points.len(),"points_truncated":source.points.len()>100,
            "handles":source.handles.iter().take(100).collect::<Vec<_>>(),"handle_count":source.handles.len(),"handles_truncated":source.handles.len()>100,"closed":source.closed})
        }
    }
}
fn object_record(document: &Document, object: &Object, details: bool) -> Value {
    let b = object.bounds();
    let outside = object
        .location
        .page_id()
        .and_then(|id| document.pages.iter().find(|p| p.id == id))
        .map(|p| {
            b.x0 < -1e-9 || b.y0 < -1e-9 || b.x1 > p.size[0] + 1e-9 || b.y1 > p.size[1] + 1e-9
        });
    let mut record = json!({"id":object.id,"name":object.name.chars().take(256).collect::<String>(),"name_truncated":object.name.chars().count()>256,
        "location":object.location,"layer_id":object.layer_id,"source_kind":source_kind(object),"visible":document.artwork_visible(object),
        "bounds_mm":[b.x0,b.y0,b.x1,b.y1],"size_mm":[b.width(),b.height()],"outside_page":outside});
    if details {
        use kurbo::Shape;
        let local = object.local_path().bounding_box();
        record["local_bounds_mm"] = json!([local.x0, local.y0, local.x1, local.y1]);
        record["placement_to_owner"] = json!(object.placement);
        record["placement_mapping"] =
            json!("[a,b,c,d,e,f]: owner x=a*x+c*y+e, y=b*x+d*y+f; source f64 mm");
        record["editable_source"] = source_metadata(object);
        if let Some(link) = crate::commands::copies::metadata(document, object.id) {
            record["linked_copy"] = link;
        }
    }
    record
}

pub fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    let query = request.target.clone().unwrap_or_default();
    query.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Chat read cancelled".into());
    }
    if query
        .object_ids
        .iter()
        .any(|id| !document.objects.iter().any(|o| o.id == *id))
    {
        return Err("Read targets include missing artwork".into());
    }
    if query
        .location
        .is_some_and(|location| document.location_job(location).is_none())
    {
        return Err("Read owner does not exist".into());
    }
    if query
        .layer_id
        .is_some_and(|id| document.layer(id).is_none())
    {
        return Err("Read layer does not exist".into());
    }
    if query
        .job_id
        .is_some_and(|id| !document.jobs.iter().any(|job| job.id == id))
    {
        return Err("Read Job does not exist".into());
    }
    if request.family == ReadFamily::Distance {
        if query.object_ids.len() != 2
            || query.group_id.is_some()
            || query.location.is_some()
            || query.layer_id.is_some()
            || query.name_contains.is_some()
            || query.source_kind.is_some()
            || query.visible.is_some()
            || query.job_id.is_some()
            || query.kind.is_some()
            || request.offset != 0
        {
            return Err(
                "Distance requires exactly two artwork IDs and no filters, group or offset".into(),
            );
        }
        let first = document
            .objects
            .iter()
            .find(|o| o.id == query.object_ids[0])
            .unwrap();
        let second = document
            .objects
            .iter()
            .find(|o| o.id == query.object_ids[1])
            .unwrap();
        if first.location != second.location {
            return Err("Distance targets must share a Page or Unplaced owner".into());
        }
        let measure = crate::measurement::measure_two_objects(&first.path(), &second.path(), 0.01)
            .map_err(|error| format!("Native measurement refused the geometry: {error:?}"))?;
        if cancel.load(Ordering::Acquire) {
            return Err("Chat read cancelled".into());
        }
        return Ok(
            json!({"object_ids":query.object_ids,"location":first.location,"first_mm":[measure.first.x,measure.first.y],"second_mm":[measure.second.x,measure.second.y],"distance_kind":"minimum_path_contour_distance","distance_mm":measure.distance_mm,"geometry_error_mm":measure.geometry_error_mm}),
        );
    }
    let group = if request.family == ReadFamily::GroupMembers {
        Some(
            document
                .groups
                .iter()
                .find(|g| Some(g.id) == query.group_id)
                .ok_or("Choose an existing group ID")?,
        )
    } else {
        if query.group_id.is_some() {
            return Err("Use group_members for group membership reads".into());
        }
        None
    };
    let group_ids: Option<HashSet<u64>> = group.map(|g| g.member_ids.iter().copied().collect());
    let matches = matching(document, &query, group_ids.as_ref(), cancel)?;
    let total = matches.len();
    let mut records = Vec::new();
    for object in matches.into_iter().skip(request.offset).take(request.limit) {
        let mut record = object_record(document, object, request.family == ReadFamily::Artwork);
        if request.family == ReadFamily::Measurements {
            let measurement = crate::measurement::measure_object(&object.path())
                .map_err(|error| format!("Native measurement refused the geometry: {error:?}"))?;
            record["path_length_mm"] = json!(measurement.path_length_mm);
            record["signed_area_mm2"] = json!(measurement.signed_area_mm2);
        }
        records.push(record);
        if cancel.load(Ordering::Acquire) {
            return Err("Chat read cancelled".into());
        }
    }
    let mut result = super::read::page_window(records, total, request.offset, request.limit);
    if let Some(group) = group {
        result["group_id"] = json!(group.id);
        result["group_member_count"] = json!(group.member_ids.len());
    }
    Ok(result)
}

pub fn object_kind(object: &Object) -> crate::assistant::ObjectKind {
    use crate::assistant::ObjectKind;
    match object.geometry {
        crate::document::Geometry::Rectangle => ObjectKind::Rectangle,
        crate::document::Geometry::Ellipse => ObjectKind::Ellipse,
        crate::document::Geometry::Curve { .. } | crate::document::Geometry::Path { .. } => {
            ObjectKind::Path
        }
        crate::document::Geometry::Image { .. } => ObjectKind::Image,
    }
}

/// Every artwork matching the typed read predicates, in document order.
/// The caller has validated the query and its referenced identities.
pub(crate) fn matching<'a>(
    document: &'a Document,
    query: &ArtworkQuery,
    group: Option<&HashSet<u64>>,
    cancel: &AtomicBool,
) -> Result<Vec<&'a Object>, String> {
    let wanted: HashSet<_> = query.object_ids.iter().copied().collect();
    let name = query.name_contains.as_ref().map(|s| s.to_lowercase());
    let mut matches = Vec::new();
    for object in &document.objects {
        if cancel.load(Ordering::Acquire) {
            return Err("Chat read cancelled".into());
        }
        if (!wanted.is_empty() && !wanted.contains(&object.id))
            || group.is_some_and(|ids| !ids.contains(&object.id))
            || query.location.is_some_and(|v| v != object.location)
            || query.layer_id.is_some_and(|v| v != object.layer_id)
            || query
                .job_id
                .is_some_and(|v| document.location_job(object.location) != Some(v))
            || query.kind.is_some_and(|v| v != object_kind(object))
            || name
                .as_ref()
                .is_some_and(|v| !object.name.to_lowercase().contains(v))
            || query.source_kind.is_some_and(|v| v != source_kind(object))
            || query
                .visible
                .is_some_and(|v| v != document.artwork_visible(object))
        {
            continue;
        }
        matches.push(object);
    }
    Ok(matches)
}

/// Validates the identities a read predicate names.
pub(crate) fn validate_identities(document: &Document, query: &ArtworkQuery) -> Result<(), String> {
    query.validate()?;
    if query
        .object_ids
        .iter()
        .any(|id| !document.objects.iter().any(|o| o.id == *id))
    {
        return Err("Read targets include missing artwork".into());
    }
    if query
        .location
        .is_some_and(|location| document.location_job(location).is_none())
    {
        return Err("Read owner does not exist".into());
    }
    if query
        .layer_id
        .is_some_and(|id| document.layer(id).is_none())
    {
        return Err("Read layer does not exist".into());
    }
    if query
        .job_id
        .is_some_and(|id| !document.jobs.iter().any(|job| job.id == id))
    {
        return Err("Read Job does not exist".into());
    }
    if query.group_id.is_some() {
        return Err("Use group_members for group membership reads".into());
    }
    Ok(())
}

/// Schema for explicit query fields; absence and null mean no predicate.
pub fn schema() -> Value {
    use crate::assistant::chat_schema::object;
    let id = json!({"type":"integer","minimum":0});
    let optional = |value: Value| json!({"anyOf":[value,{"type":"null"}]});
    object(vec![
        (
            "object_ids",
            json!({"type":"array","items":id,"maxItems":1000}),
        ),
        ("group_id", optional(id.clone())),
        (
            "location",
            optional(json!({"anyOf":[id,object(vec![("unplaced_job",id.clone())])]})),
        ),
        ("layer_id", optional(id)),
        (
            "name_contains",
            optional(json!({"type":"string","maxLength":256})),
        ),
        (
            "source_kind",
            optional(
                json!({"type":"string","enum":["geometry","text","text_on_path","effects","image","code","symbol","drawing"]}),
            ),
        ),
        ("visible", optional(json!({"type":"boolean"}))),
        ("job_id", optional(id_value())),
        (
            "kind",
            optional(json!({"type":"string","enum":["rectangle","ellipse","path","image"]})),
        ),
    ])
}

fn id_value() -> Value {
    json!({"type":"integer","minimum":0})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(family: ReadFamily, target: ArtworkQuery) -> SceneRead {
        SceneRead {
            family,
            target: Some(target),
            query: String::new(),
            offset: 0,
            limit: 10,
        }
    }
    #[test]
    fn measurement_projection_keeps_open_path_length_and_explicit_null_area() {
        use crate::geometry::{Geometry, Op};
        let mut doc = Document::default();
        doc.add(
            "Line",
            Geometry::Path {
                ops: vec![Op::M([0., 0.]), Op::L([1., 1.])],
            },
            [10., 20.],
            [30., 40.],
        );
        doc.add("Plate", Geometry::Rectangle, [10., 20.], [30., 20.]);
        let request = request(ReadFamily::Measurements, ArtworkQuery::default());
        let before = doc.clone();
        let data = capture(&doc, &request, &AtomicBool::new(false)).unwrap();
        let line = &data["items"][0];
        assert_eq!(line["path_length_mm"], json!(50.));
        assert_eq!(line.get("signed_area_mm2"), Some(&Value::Null));
        assert_eq!(data["items"][1]["signed_area_mm2"], json!(600.));
        assert_eq!(before, doc);
    }

    #[test]
    fn predicates_filter_real_artwork_and_source_metadata_omits_font_binary() {
        let mut document = Document::default();
        let id = document.add(
            "Serial LABEL",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        document.add(
            "Other",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [2., 2.],
        );
        document.objects[0].content_source =
            Some(ContentSource::Text(crate::document::TextSource {
                content: "Label".into(),
                font_family: "Fixture".into(),
                font_style: "Regular".into(),
                font_weight: 400,
                italic: false,
                welded: false,
                bend_angle_degrees: 0.,
                font_data: std::sync::Arc::new(vec![11, 22, 33]),
                face_index: 0,
                monoline: false,
                height_mm: 10.,
                line_height_mm: 12.,
                letter_spacing_mm: 0.,
                horizontal_align: 0,
                vertical_align: 0,
                uppercase: false,
            }));
        let before = document.clone();
        let query = ArtworkQuery {
            name_contains: Some("label".into()),
            source_kind: Some(SourceKind::Text),
            location: Some(document.active_page.into()),
            visible: Some(true),
            ..Default::default()
        };
        let result = capture(
            &document,
            &request(ReadFamily::Artwork, query),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result["total"], 1);
        assert_eq!(result["items"][0]["id"], id);
        assert_eq!(result["items"][0]["editable_source"]["content"], "Label");
        assert!(result["items"][0]["editable_source"]
            .get("font_data")
            .is_none());
        assert_eq!(document, before);
        let missing = ArtworkQuery {
            object_ids: vec![u64::MAX],
            ..Default::default()
        };
        assert!(capture(
            &document,
            &request(ReadFamily::Artwork, missing),
            &AtomicBool::new(false)
        )
        .is_err());
    }
    #[test]
    fn group_members_are_retrievable_beyond_the_overview_truncation() {
        let mut document = Document::default();
        let ids: Vec<_> = (0..101)
            .map(|n| {
                document.add(
                    &format!("Object {n}"),
                    crate::document::Geometry::Rectangle,
                    [n as f64, 0.],
                    [1., 1.],
                )
            })
            .collect();
        let group = document
            .create_group(document.active_page, "Batch", &ids)
            .unwrap();
        let mut request = request(
            ReadFamily::GroupMembers,
            ArtworkQuery {
                group_id: Some(group),
                ..Default::default()
            },
        );
        request.offset = 100;
        let result = capture(&document, &request, &AtomicBool::new(false)).unwrap();
        assert_eq!(result["total"], 101);
        assert_eq!(result["group_member_count"], 101);
        assert_eq!(result["items"].as_array().unwrap().len(), 1);
        assert_eq!(result["items"][0]["id"], ids[100]);
        assert!(result["next_offset"].is_null());
    }
    #[test]
    fn distance_uses_native_source_paths_and_rejects_mixed_coordinate_owners() {
        let mut document = Document::default();
        let first = document.add(
            "A",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [10., 10.],
        );
        let second = document.add(
            "B",
            crate::document::Geometry::Rectangle,
            [30., 0.],
            [10., 10.],
        );
        let request = request(
            ReadFamily::Distance,
            ArtworkQuery {
                object_ids: vec![first, second],
                ..Default::default()
            },
        );
        let result = capture(&document, &request, &AtomicBool::new(false)).unwrap();
        assert!((result["distance_mm"].as_f64().unwrap() - 20.).abs() < 1e-9);
        assert_eq!(result["geometry_error_mm"], 0.01);
        let page = document
            .add_page(document.active_job, "Other", [300., 200.], [400., 0.])
            .unwrap();
        document.objects[1].location = page.into();
        assert!(capture(&document, &request, &AtomicBool::new(false)).is_err());
        assert!(capture(&document, &request, &AtomicBool::new(true)).is_err());
    }
}
