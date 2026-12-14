//! Lazy document-owned settings and non-processing source observations.
use crate::{assistant::chat::SceneRead, document::Document};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Workspace observation cancelled".into())
    } else {
        Ok(())
    }
}

pub fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    check(cancel)?;
    if request.query == "optimization" {
        let job = document
            .jobs
            .iter()
            .find(|job| job.id == document.active_job)
            .ok_or("Active Job is missing")?;
        return Ok(
            json!({"job_id":job.id,"persisted":job.optimization.is_some(),
            "settings":job.optimization.as_ref().map(|p|p.settings.clone()).unwrap_or_default(),
            "settings_sha256":crate::commands::optimization::fingerprint(document,job.id)?,
            "scope":"Current active Job only. Complete native options; preserve every unrequested field. set_optimization performs native cancellable preparation before canonical publication; no file or machine action."}),
        );
    }
    if let Some(encoded) = request.query.strip_prefix("points:") {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Points {
            page_id: u64,
            points_mm: [[f64; 2]; 2],
        }
        let points: Points = serde_json::from_str(encoded).map_err(|_| {
            "Point query requires points:{\"page_id\":ID,\"points_mm\":[[x1,y1],[x2,y2]]}"
        })?;
        let page = document
            .pages
            .iter()
            .find(|p| p.id == points.page_id)
            .ok_or("Measurement Page does not exist")?;
        let [[x1, y1], [x2, y2]] = points.points_mm;
        let measured = crate::measurement::measure_two_points(
            kurbo::Point::new(x1, y1),
            kurbo::Point::new(x2, y2),
        )
        .map_err(|_| "Measurement coordinates must be finite")?;
        if ![
            measured.dx_mm,
            measured.dy_mm,
            measured.distance_mm,
            measured.angle_degrees,
        ]
        .iter()
        .all(|v| v.is_finite())
        {
            return Err("Point measurement exceeds finite source coordinates".into());
        }
        return Ok(
            json!({"page_id":page.id,"job_id":page.job_id,"points_mm":points.points_mm,
            "dx_mm":measured.dx_mm,"dy_mm":measured.dy_mm,"distance_mm":measured.distance_mm,"angle_degrees":measured.angle_degrees,
            "scope":"Exact supplied Page-local f64 mm coordinates, Y down. Signed deltas and native atan2 angle. Not a physical measurement or a snapped pointer observation."}),
        );
    }
    if request.query == "reference_sheets" {
        let mut rows = Vec::new();
        for sheet in document
            .reference_sheets
            .iter()
            .skip(request.offset)
            .take(request.limit)
        {
            check(cancel)?;
            rows.push(json!({"id":sheet.id,"owner_id":sheet.owner_id,"name":sheet.name,"size_mm":sheet.size_mm,
                "polyline_count":sheet.polylines.len(),"label_count":sheet.labels.len(),"source_query":format!("reference_sheet:{}",sheet.id)}));
        }
        return Ok(super::read::page_window(
            rows,
            document.reference_sheets.len(),
            request.offset,
            request.limit,
        ));
    }
    let id = request
        .query
        .strip_prefix("reference_sheet:")
        .ok_or("Unknown workspace observation query")?;
    let sheet = document
        .reference_sheets
        .iter()
        .find(|s| s.id == id)
        .ok_or("Reference sheet does not exist")?;
    // Stream the native source through a cancellable digest writer: never allocate
    // a second complete copy of a large sheet just to compute its identity.
    struct Writer<'a> {
        hash: Sha256,
        cancel: &'a AtomicBool,
    }
    impl std::io::Write for Writer<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.cancel.load(Ordering::Acquire) {
                return Err(std::io::Error::other("cancelled"));
            }
            self.hash.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = Writer {
        hash: Sha256::new(),
        cancel,
    };
    serde_json::to_writer(&mut writer, sheet)
        .map_err(|_| "Reference source digest failed or was cancelled")?;
    let digest = format!("{:x}", writer.hash.finalize());
    let total = sheet
        .polylines
        .iter()
        .map(|p| p.points.len() + 1)
        .sum::<usize>()
        + sheet.labels.len();
    let rows = sheet.polylines.iter().enumerate().flat_map(|(index,line)| {
        std::iter::once(json!({"kind":"polyline","index":index,"point_count":line.points.len(),"color":line.color,"width_mm":line.width_mm}))
            .chain(line.points.iter().enumerate().map(move |(point,position)|json!({"kind":"point","polyline_index":index,"index":point,"position_mm":position})))
    }).chain(sheet.labels.iter().enumerate().map(|(index,label)| json!({"kind":"label","index":index,"source":label})));
    let mut output = Vec::new();
    let mut bytes = 2048;
    for row in rows.skip(request.offset).take(request.limit) {
        check(cancel)?;
        bytes += serde_json::to_vec(&row)
            .map_err(|_| "Could not encode reference source")?
            .len();
        if bytes > 46 * 1024 {
            break;
        }
        output.push(row);
    }
    let mut result = super::read::page_window(output, total, request.offset, request.limit);
    result["sheet"] =
        json!({"id":sheet.id,"owner_id":sheet.owner_id,"name":sheet.name,"size_mm":sheet.size_mm});
    result["source_sha256"] = json!(digest);
    result["scope"] = json!("Non-processing reference source, sheet-local f64 mm. Concatenate ordered pages only with identical source_sha256. Polyline headers precede their indexed points; labels retain exact text/style. No machining artwork or document mutation.");
    check(cancel)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(document: &Document, query: &str, offset: usize, limit: usize) -> Value {
        super::super::read::capture(
            document,
            &SceneRead {
                family: crate::assistant::chat::ReadFamily::Workspace,
                query: query.into(),
                target: None,
                offset,
                limit,
            },
            &crate::symbols::SymbolCatalog::builtins(),
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    #[test]
    fn native_signed_point_measurement_is_page_scoped_and_read_only() {
        let document = Document::default();
        let before = document.clone();
        let query = format!(
            "points:{{\"page_id\":{},\"points_mm\":[[10,20],[7,24]]}}",
            document.active_page
        );
        let value = read(&document, &query, 0, 100);
        assert_eq!(value["dx_mm"], -3.);
        assert_eq!(value["dy_mm"], 4.);
        assert_eq!(value["distance_mm"], 5.);
        assert!((value["angle_degrees"].as_f64().unwrap() - 126.86989764584402).abs() < 1e-12);
        assert_eq!(document, before);
        for query in [
            "points:{\"page_id\":999,\"points_mm\":[[0,0],[3,4]]}",
            "points:{\"page_id\":1,\"points_mm\":[[0,0],[1e309,4]]}",
        ] {
            let request = SceneRead {
                family: crate::assistant::chat::ReadFamily::Workspace,
                query: query.into(),
                target: None,
                offset: 0,
                limit: 100,
            };
            assert!(capture(&document, &request, &AtomicBool::new(false)).is_err());
        }
    }
    #[test]
    fn sheet_pages_reconstruct_exact_native_sources_with_current_digest() {
        let mut document = Document::default();
        let sheet = crate::document::ReferenceSheet {
            id: "test-sheet".into(),
            owner_id: "fixture".into(),
            name: "Assembly".into(),
            size_mm: [100., 100.],
            polylines: vec![crate::document::ReferencePolyline {
                points: vec![[1., 2.], [3., 4.], [5., 6.]],
                color: [10, 20, 30],
                width_mm: 0.125,
            }],
            labels: vec![crate::document::ReferenceLabel {
                position: [1., 5.],
                text: "Exact🪵\nLabel".into(),
                height_mm: 2.,
                color: [40, 50, 60],
            }],
        };
        document.reference_sheets.push(sheet.clone());
        document.validate().unwrap();
        let before = document.clone();
        let listing = read(&document, "", 0, 100);
        let header = listing["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["kind"] == "reference_sheet")
            .unwrap();
        assert_eq!(header["id"], sheet.id);
        assert_eq!(header["processing"], false);
        assert_eq!(header["source_query"], "reference_sheet:test-sheet");
        assert_eq!(
            read(&document, "reference_sheets", 0, 1)["items"][0]["id"],
            sheet.id
        );
        let mut rows = Vec::new();
        let mut digest = None;
        for offset in 0..5 {
            let page = read(&document, "reference_sheet:test-sheet", offset, 1);
            if let Some(ref key) = digest {
                assert_eq!(&page["source_sha256"], key)
            } else {
                digest = Some(page["source_sha256"].clone())
            }
            rows.push(page["items"][0].clone());
        }
        assert_eq!(rows[0]["point_count"], 3);
        assert_eq!(rows[0]["width_mm"], sheet.polylines[0].width_mm);
        for index in 0..3 {
            assert_eq!(
                rows[index + 1]["position_mm"],
                json!(sheet.polylines[0].points[index])
            );
        }
        assert_eq!(
            rows[4]["source"],
            serde_json::to_value(&sheet.labels[0]).unwrap()
        );
        assert_eq!(document, before);
        document.reference_sheets[0].labels[0].text.push('!');
        assert_ne!(
            read(&document, "reference_sheet:test-sheet", 0, 1)["source_sha256"],
            digest.unwrap()
        );
    }
    #[test]
    fn absent_profile_defaults_are_explicit_and_cancelled_reads_refuse() {
        let document = Document::default();
        let value = read(&document, "optimization", 0, 100);
        assert_eq!(value["persisted"], false);
        assert_eq!(
            value["settings"],
            serde_json::to_value(crate::path_optimization::OptimizationSettings::default())
                .unwrap()
        );
        let request = SceneRead {
            family: crate::assistant::chat::ReadFamily::Workspace,
            query: "reference_sheets".into(),
            target: None,
            offset: 0,
            limit: 1,
        };
        assert!(capture(&document, &request, &AtomicBool::new(true)).is_err());
    }
}
