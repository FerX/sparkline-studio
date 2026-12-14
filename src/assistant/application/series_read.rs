//! Lazy, paginated series data; no source binaries or ownership digests are projected.
use crate::{
    assistant::chat::SceneRead, document::Document, variable_text::PersistedVariableTemplate,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
fn summary(document: &Document, record: &PersistedVariableTemplate) -> Value {
    json!({"id":record.id,"template_page_id":record.template_page_id,
        "job_id":document.pages.iter().find(|p|p.id==record.template_page_id).map(|p|p.job_id),
        "source_count":record.source_snapshots.len(),"field_count":record.dataset.fields.len(),"row_count":record.dataset.rows.len(),
        "quantities":record.dataset.quantities,"layout":record.layout,"binding_count":record.bindings.len(),
        "generated_object_count":record.generated_object_ids.len(),"generated_page_count":record.generated_page_ids.len(),
        "detached_item_count":record.detached_item_keys.len(),"template_authority":"Stored immutable source snapshot; live sources are not implicitly refreshed",
        "queries":{"rows":format!("rows:{}",record.id),"fields":format!("fields:{}",record.id),"bindings":format!("bindings:{}",record.id),"sources":format!("sources:{}",record.id),"ownership":format!("ownership:{}",record.id)}})
}
fn projection(record: &PersistedVariableTemplate, section: &str, index: usize) -> Option<Value> {
    match section {
        "fields"=>record.dataset.fields.get(index).map(|value|json!(value)),
        "bindings"=>record.bindings.get(index).map(|value|json!(value)),
        "sources"=>record.source_snapshots.get(index).map(|o| { let bounds=o.bounds();json!({"id":o.id,"name":o.name,"location":o.location,"layer_id":o.layer_id,"source_kind":super::query::source_kind(o),"bounds_mm":[bounds.x0,bounds.y0,bounds.x1,bounds.y1]}) }),
        _=>None,
    }
}
fn segments(value: &str, request: &SceneRead, cancel: &AtomicBool) -> Result<Value, String> {
    let scalars = value.chars().count();
    let total = scalars.div_ceil(1024);
    let mut chars = value.chars().skip(request.offset.saturating_mul(1024));
    let mut values = Vec::new();
    for index in request.offset..total.min(request.offset.saturating_add(request.limit)) {
        if cancel.load(Ordering::Acquire) {
            return Err("Series read cancelled".into());
        }
        let text = chars.by_ref().take(1024).collect::<String>();
        values.push(json!({"segment_index":index,"text":text}));
    }
    let mut result = super::read::page_window(values, total, request.offset, request.limit);
    result["value_scalar_count"] = json!(scalars);
    result["segment_scalars"] = json!(1024);
    if cancel.load(Ordering::Acquire) {
        return Err("Series read cancelled".into());
    }
    Ok(result)
}
pub(super) fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Series read cancelled".into());
    }
    if request.query.is_empty() {
        let values = document
            .variable_templates
            .iter()
            .skip(request.offset)
            .take(request.limit)
            .map(|r| summary(document, r))
            .collect();
        return Ok(super::read::page_window(
            values,
            document.variable_templates.len(),
            request.offset,
            request.limit,
        ));
    }
    let (section, id) = request
        .query
        .split_once(':')
        .ok_or("Use series query section:id, or empty query to list models")?;
    if section == "value" {
        let mut parts = id.rsplitn(3, ':');
        let column = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or("Invalid series column index")?;
        let row = parts
            .next()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or("Invalid series row index")?;
        let id = parts.next().ok_or("Missing series identity")?;
        let record = document
            .variable_templates
            .iter()
            .find(|r| r.id == id)
            .ok_or("Series no longer exists")?;
        let value = record
            .dataset
            .rows
            .get(row)
            .and_then(|r| r.values.get(column))
            .ok_or("Series value no longer exists")?;
        return segments(value, request, cancel);
    }
    if section == "json" {
        let mut parts = id.rsplitn(3, ':');
        let index = parts
            .next()
            .and_then(|part| part.parse::<usize>().ok())
            .ok_or("Invalid metadata record index")?;
        let projection_kind = parts.next().ok_or("Missing metadata projection")?;
        let id = parts.next().ok_or("Missing series identity")?;
        let record = document
            .variable_templates
            .iter()
            .find(|record| record.id == id)
            .ok_or("Series no longer exists")?;
        let value = projection(record, projection_kind, index)
            .ok_or("Unknown metadata projection or record")?;
        let mut result = segments(&value.to_string(), request, cancel)?;
        result["encoding"] = json!("Concatenate text segments in order, then parse JSON once");
        return Ok(result);
    }
    let record = document
        .variable_templates
        .iter()
        .find(|r| r.id == id)
        .ok_or("Series no longer exists")?;
    let (values,total)=match section {
        "id"=>(vec![summary(document,record)],1),
        "fields"|"bindings"|"sources"=>{
            let total=match section {"fields"=>record.dataset.fields.len(),"bindings"=>record.bindings.len(),_=>record.source_snapshots.len()};
            let values=(request.offset..total.min(request.offset.saturating_add(request.limit))).map(|index|{
                let value=projection(record,section,index).expect("Projection index was bounded above");
                if value.to_string().len()>40000 {
                    json!({"record_inline":false,"record_index":index,"json_query":format!("json:{}:{section}:{index}",record.id)})
                } else {value}
            }).collect();(values,total)
        },
        "rows"=>{
            let values=record.dataset.rows.iter().enumerate().skip(request.offset).take(request.limit).map(|(index,row)|{
                let value=json!(row);
                if value.to_string().len()<=40000 { value } else {
                    json!({"id":row.id,"included":row.included,"quantity":row.quantity,"row_index":index,"values_inline":false,"values":null,"column_count":row.values.len(),"value_query_pattern":format!("value:{}:{index}:<column_index>",record.id)})
                }
            }).collect();(values,record.dataset.rows.len())
        },
        "ownership"=>{
            let inspection=crate::variable_text::update::inspect(document,record,cancel).map_err(|e|e.to_string())?;
            let total=inspection.len();let values=inspection.iter().skip(request.offset).take(request.limit).map(|item|json!({"item_key":item.key,"parts":item.parts,"moved":item.moved,"conflict":item.conflict.map(|c|format!("{c:?}")),"note":"Final update review also validates desired data/layout and replacement eligibility"})).collect();(values,total)
        },
        _=>return Err("Unknown series section; use id, fields, bindings, sources, rows, ownership, value or json".into()),
    };
    if cancel.load(Ordering::Acquire) {
        return Err("Series read cancelled".into());
    }
    let offset = if section == "id" { 0 } else { request.offset };
    Ok(super::read::page_window(
        values,
        total,
        offset,
        request.limit,
    ))
}
