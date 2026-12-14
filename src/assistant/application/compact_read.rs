//! Compact document reads: an index, aggregate summaries and short artwork rows.
//! Complete records stay in the artwork read; these never replace source geometry.
use super::super::chat::{ReadFamily, SceneRead};
use super::query::{matching, object_kind, source_kind, validate_identities};
use crate::document::{ArtworkLocation, Document, Object};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};

const INDEX_JOBS: usize = 200;
const INDEX_PAGES: usize = 500;
const INDEX_LAYERS: usize = 500;
const INDEX_SELECTION: usize = 100;
const LARGEST: usize = 5;
const NAME_CHARS: usize = 128;

/// The immutable inputs every compact read observes.
#[derive(Clone, Copy)]
pub struct ReadSnapshot<'a> {
    pub document: &'a Document,
    pub revision: u64,
    pub selected: &'a [u64],
}

pub fn is_compact(family: ReadFamily) -> bool {
    matches!(
        family,
        ReadFamily::DocumentIndex | ReadFamily::Summary | ReadFamily::ObjectList
    )
}

pub fn capture(
    snapshot: ReadSnapshot<'_>,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Chat read cancelled".into());
    }
    let result = match request.family {
        ReadFamily::DocumentIndex => index(snapshot),
        ReadFamily::Summary => summary(snapshot, request, cancel)?,
        ReadFamily::ObjectList => list(snapshot, request, cancel)?,
        _ => return Err("Not a compact read family".into()),
    };
    if cancel.load(Ordering::Acquire) {
        return Err("Chat read cancelled".into());
    }
    Ok(result)
}

fn owner_of(location: ArtworkLocation) -> Value {
    match location {
        ArtworkLocation::Page(id) => json!({"page_id":id}),
        ArtworkLocation::Unplaced { unplaced_job } => json!({"unplaced_job":unplaced_job}),
    }
}

fn index(snapshot: ReadSnapshot<'_>) -> Value {
    let document = snapshot.document;
    let mut per_location: HashMap<ArtworkLocation, usize> = HashMap::new();
    let mut per_layer: HashMap<u64, usize> = HashMap::new();
    for object in &document.objects {
        *per_location.entry(object.location).or_default() += 1;
        *per_layer.entry(object.layer_id).or_default() += 1;
    }
    let mut pages_left = INDEX_PAGES;
    let mut layers_left = INDEX_LAYERS;
    let mut pages_truncated = false;
    let mut layers_truncated = false;
    let jobs: Vec<Value> = document
        .jobs
        .iter()
        .take(INDEX_JOBS)
        .map(|job| {
            let pages: Vec<Value> = document
                .pages
                .iter()
                .filter(|page| page.job_id == job.id)
                .filter(|_| {
                    let keep = pages_left > 0;
                    pages_left = pages_left.saturating_sub(1);
                    pages_truncated |= !keep;
                    keep
                })
                .map(|page| {
                    json!({"id":page.id,"name":bounded(&page.name),"size_mm":page.size,
                        "origin_workspace_mm":page.origin,"visible":page.visible,
                        "object_count":per_location.get(&ArtworkLocation::Page(page.id)).copied().unwrap_or(0)})
                })
                .collect();
            let layers: Vec<Value> = document
                .job_layers(job.id)
                .filter(|_| {
                    let keep = layers_left > 0;
                    layers_left = layers_left.saturating_sub(1);
                    layers_truncated |= !keep;
                    keep
                })
                .map(|layer| {
                    json!({"id":layer.id,"name":bounded(&layer.name),"enabled":layer.enabled,
                        "visible":layer.view_enabled,"object_count":per_layer.get(&layer.id).copied().unwrap_or(0)})
                })
                .collect();
            let unplaced = per_location
                .get(&ArtworkLocation::Unplaced { unplaced_job: job.id })
                .copied()
                .unwrap_or(0);
            json!({"id":job.id,"name":bounded(&job.name),"active_layer_id":job.active_layer,
                "pages":pages,"layers":layers,"unplaced_object_count":unplaced})
        })
        .collect();
    let selection: Vec<u64> = snapshot
        .selected
        .iter()
        .copied()
        .take(INDEX_SELECTION)
        .collect();
    json!({"revision":snapshot.revision,"active_job_id":document.active_job,
        "active_page_id":document.active_page,"active_layer_id":document.active_layer_id(),
        "selection":{"object_ids":selection,"count":snapshot.selected.len()},
        "object_count":document.objects.len(),"job_count":document.jobs.len(),
        "page_count":document.pages.len(),"layer_count":document.layers.len(),
        "group_count":document.groups.len(),"reference_sheet_count":document.reference_sheets.len(),
        "jobs":jobs,"jobs_truncated":document.jobs.len() > INDEX_JOBS,
        "pages_truncated":pages_truncated,"layers_truncated":layers_truncated,
        "complete_workspace_read":{"family":"workspace","target":null,"query":"","offset":0,"limit":100},
        "detail_read":"Use summary or object_list with target filters (job_id, location, layer_id, kind, name_contains); artwork with target.object_ids returns complete records."})
}

fn selected<'a>(
    snapshot: ReadSnapshot<'a>,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Vec<&'a Object>, String> {
    let query = request.target.clone().unwrap_or_default();
    validate_identities(snapshot.document, &query)?;
    matching(snapshot.document, &query, None, cancel)
}

fn outside_page(document: &Document, object: &Object) -> Option<bool> {
    let page = document
        .pages
        .iter()
        .find(|page| Some(page.id) == object.location.page_id())?;
    let b = object.bounds();
    Some(b.x0 < -1e-9 || b.y0 < -1e-9 || b.x1 > page.size[0] + 1e-9 || b.y1 > page.size[1] + 1e-9)
}

fn row(document: &Document, object: &Object) -> Value {
    let b = object.bounds();
    json!({"id":object.id,"name":bounded(&object.name),
        "name_truncated":object.name.chars().count() > NAME_CHARS,
        "kind":object_kind(object),"source_kind":source_kind(object),
        "owner":owner_of(object.location),"job_id":document.location_job(object.location),
        "layer_id":object.layer_id,"visible":document.artwork_visible(object),
        "bounds_mm":[b.x0,b.y0,b.x1,b.y1]})
}

fn summary(
    snapshot: ReadSnapshot<'_>,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if request.offset != 0 {
        return Err("Summary reads are not paginated; use offset 0".into());
    }
    let document = snapshot.document;
    let objects = selected(snapshot, request, cancel)?;
    let mut by_kind = BTreeMap::new();
    let mut by_source = BTreeMap::new();
    let mut by_layer: BTreeMap<u64, usize> = BTreeMap::new();
    let mut by_owner: Vec<(ArtworkLocation, usize)> = Vec::new();
    let mut hidden = 0;
    let mut outside = 0;
    let mut bounds: Option<[f64; 4]> = None;
    for object in &objects {
        *by_kind
            .entry(
                serde_json::to_value(object_kind(object))
                    .unwrap_or_default()
                    .to_string(),
            )
            .or_insert(0usize) += 1;
        *by_source
            .entry(
                serde_json::to_value(source_kind(object))
                    .unwrap_or_default()
                    .to_string(),
            )
            .or_insert(0usize) += 1;
        *by_layer.entry(object.layer_id).or_default() += 1;
        match by_owner
            .iter_mut()
            .find(|(owner, _)| *owner == object.location)
        {
            Some((_, count)) => *count += 1,
            None => by_owner.push((object.location, 1)),
        }
        hidden += usize::from(!document.artwork_visible(object));
        outside += usize::from(outside_page(document, object) == Some(true));
        let b = object.bounds();
        bounds = Some(match bounds {
            None => [b.x0, b.y0, b.x1, b.y1],
            Some(a) => [
                a[0].min(b.x0),
                a[1].min(b.y0),
                a[2].max(b.x1),
                a[3].max(b.y1),
            ],
        });
    }
    let mut largest = objects.clone();
    largest.sort_by(|a, b| {
        let area = |o: &Object| {
            let b = o.bounds();
            b.width() * b.height()
        };
        area(b).total_cmp(&area(a)).then(a.id.cmp(&b.id))
    });
    let unquote = |map: BTreeMap<String, usize>| -> Map<String, Value> {
        map.into_iter()
            .map(|(key, count)| (key.trim_matches('"').to_owned(), json!(count)))
            .collect()
    };
    Ok(
        json!({"revision":snapshot.revision,"object_count":objects.len(),
        "by_kind":unquote(by_kind),"by_source_kind":unquote(by_source),
        "by_layer":by_layer.into_iter().map(|(id,count)| json!({"layer_id":id,"count":count})).collect::<Vec<_>>(),
        "by_owner":by_owner.into_iter().map(|(owner,count)| {
            let mut value = owner_of(owner);
            value["count"] = json!(count);
            value
        }).collect::<Vec<_>>(),
        "hidden_count":hidden,"outside_page_count":outside,
        "bounds_mm":if objects.iter().all(|o| Some(o.location) == objects.first().map(|f| f.location)) { json!(bounds) } else { Value::Null },
        "bounds_frame":"owner Page or Unplaced frame, f64 mm; null when objects have different owners",
        "largest_by_bounds_area":largest.into_iter().take(LARGEST).map(|o| row(document,o)).collect::<Vec<_>>()}),
    )
}

fn list(
    snapshot: ReadSnapshot<'_>,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    let objects = selected(snapshot, request, cancel)?;
    let total = objects.len();
    let rows = objects
        .into_iter()
        .skip(request.offset)
        .take(request.limit)
        .map(|object| row(snapshot.document, object))
        .collect();
    let mut result = super::read::page_window(rows, total, request.offset, request.limit);
    result["revision"] = json!(snapshot.revision);
    result["bounds_frame"] = json!("owner Page or Unplaced frame, f64 mm");
    Ok(result)
}

fn bounded(text: &str) -> String {
    text.chars().take(NAME_CHARS).collect()
}

#[cfg(test)]
#[path = "compact_read_tests.rs"]
mod tests;
