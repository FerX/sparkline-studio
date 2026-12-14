use super::*;
use crate::assistant::application::query::ArtworkQuery;
use crate::assistant::ObjectKind;
use crate::document::Geometry;

/// Two Jobs: Job A with Pages 1 and 2, Job B with one Page; mixed kinds.
fn fixture() -> (Document, u64, u64, u64, u64) {
    let mut document = Document::default();
    let job_a = document.jobs[0].id;
    let page_1 = document.active_page;
    for n in 0..9 {
        document.add(
            &format!("Cerchio {n}"),
            if n % 3 == 0 {
                Geometry::Ellipse
            } else {
                Geometry::Rectangle
            },
            [n as f64 * 10., 5.],
            [2. + n as f64, 2. + n as f64],
        );
    }
    let page_2 = document
        .add_page(job_a, "Second", [300., 200.], [400., 0.])
        .unwrap();
    document.set_active_page(page_2).unwrap();
    for n in 0..4 {
        document.add(
            &format!("Retro {n}"),
            Geometry::Rectangle,
            [1., 1.],
            [3., 3.],
        );
    }
    let job_b = document.add_job("Job B").unwrap();
    for n in 0..5 {
        document.add(&format!("Altro {n}"), Geometry::Ellipse, [2., 2.], [4., 4.]);
    }
    document.set_active_page(page_1).unwrap();
    (document, job_a, job_b, page_1, page_2)
}

fn read(
    family: ReadFamily,
    target: Option<ArtworkQuery>,
    offset: usize,
    limit: usize,
) -> SceneRead {
    SceneRead {
        family,
        target,
        query: String::new(),
        offset,
        limit,
    }
}

fn run(document: &Document, request: SceneRead) -> Result<Value, String> {
    capture(
        ReadSnapshot {
            document,
            revision: 7,
            selected: &[3, 2],
        },
        &request,
        &AtomicBool::new(false),
    )
}

#[test]
fn index_counts_every_page_unplaced_and_layer_without_artwork_rows() {
    let (document, job_a, job_b, page_1, page_2) = fixture();
    let index = run(&document, read(ReadFamily::DocumentIndex, None, 0, 1)).unwrap();
    assert_eq!(index["revision"], 7);
    assert_eq!(index["object_count"], 18);
    assert_eq!(index["active_page_id"], page_1);
    assert_eq!(index["selection"]["object_ids"], json!([3, 2]));
    let jobs = index["jobs"].as_array().unwrap();
    let a = jobs.iter().find(|j| j["id"] == job_a).unwrap();
    let counts: Vec<_> = a["pages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            (
                p["id"].as_u64().unwrap(),
                p["object_count"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(counts, vec![(page_1, 9), (page_2, 4)]);
    let b = jobs.iter().find(|j| j["id"] == job_b).unwrap();
    assert_eq!(b["pages"][0]["object_count"], 5);
    assert_eq!(b["layers"][0]["object_count"], 5);
    assert_eq!(index["jobs_truncated"], false);
    assert!(index.get("objects").is_none());
    assert!(index.to_string().len() < 4096);
}

#[test]
fn summary_aggregates_a_page_and_a_job_with_honest_bounds() {
    let (document, job_a, _, page_1, _) = fixture();
    let page = run(
        &document,
        read(
            ReadFamily::Summary,
            Some(ArtworkQuery {
                location: Some(page_1.into()),
                ..Default::default()
            }),
            0,
            1,
        ),
    )
    .unwrap();
    assert_eq!(page["object_count"], 9);
    assert_eq!(page["by_kind"], json!({"ellipse":3,"rectangle":6}));
    assert_eq!(page["by_source_kind"], json!({"geometry":9}));
    let bounds: Vec<f64> = serde_json::from_value(page["bounds_mm"].clone()).unwrap();
    for (got, want) in bounds.iter().zip([0.0, 5.0, 90.0, 15.0]) {
        assert!((got - want).abs() < 1e-9, "{bounds:?}");
    }
    assert_eq!(page["largest_by_bounds_area"][0]["name"], "Cerchio 8");
    assert_eq!(page["largest_by_bounds_area"].as_array().unwrap().len(), 5);

    let job = run(
        &document,
        read(
            ReadFamily::Summary,
            Some(ArtworkQuery {
                job_id: Some(job_a),
                kind: Some(ObjectKind::Rectangle),
                ..Default::default()
            }),
            0,
            1,
        ),
    )
    .unwrap();
    assert_eq!(job["object_count"], 10);
    assert_eq!(job["by_owner"].as_array().unwrap().len(), 2);
    // Different owners have different frames: no combined rectangle is invented.
    assert_eq!(job["bounds_mm"], Value::Null);
    assert!(run(&document, read(ReadFamily::Summary, None, 1, 1)).is_err());
}

#[test]
fn object_list_filters_by_job_and_kind_and_pages_short_rows() {
    let (document, job_a, job_b, _, page_2) = fixture();
    let ellipses = ArtworkQuery {
        job_id: Some(job_a),
        kind: Some(ObjectKind::Ellipse),
        ..Default::default()
    };
    let first = run(
        &document,
        read(ReadFamily::ObjectList, Some(ellipses.clone()), 0, 2),
    )
    .unwrap();
    assert_eq!(first["total"], 3);
    assert_eq!(first["next_offset"], 2);
    let row = &first["items"][0];
    assert_eq!(row["kind"], "ellipse");
    assert_eq!(row["job_id"], job_a);
    assert!(row.get("placement_mapping").is_none());
    assert!(row.to_string().len() < 260);
    let rest = run(
        &document,
        read(ReadFamily::ObjectList, Some(ellipses), 2, 2),
    )
    .unwrap();
    assert_eq!(rest["items"].as_array().unwrap().len(), 1);
    assert_eq!(rest["next_offset"], Value::Null);

    let other = run(
        &document,
        read(
            ReadFamily::ObjectList,
            Some(ArtworkQuery {
                job_id: Some(job_b),
                ..Default::default()
            }),
            0,
            100,
        ),
    )
    .unwrap();
    assert_eq!(other["total"], 5);
    let second_page = run(
        &document,
        read(
            ReadFamily::ObjectList,
            Some(ArtworkQuery {
                location: Some(page_2.into()),
                name_contains: Some("retro".into()),
                ..Default::default()
            }),
            0,
            100,
        ),
    )
    .unwrap();
    assert_eq!(second_page["total"], 4);
}

#[test]
fn compact_reads_reject_unknown_identities_and_misplaced_filters() {
    let (document, ..) = fixture();
    for target in [
        ArtworkQuery {
            job_id: Some(999),
            ..Default::default()
        },
        ArtworkQuery {
            layer_id: Some(999),
            ..Default::default()
        },
        ArtworkQuery {
            object_ids: vec![999],
            ..Default::default()
        },
        ArtworkQuery {
            group_id: Some(1),
            ..Default::default()
        },
    ] {
        assert!(run(&document, read(ReadFamily::ObjectList, Some(target), 0, 10)).is_err());
    }
    assert!(run(
        &document,
        read(
            ReadFamily::DocumentIndex,
            Some(ArtworkQuery::default()),
            0,
            1
        )
    )
    .is_err());
    let mut with_query = read(ReadFamily::ObjectList, None, 0, 10);
    with_query.query = "kind:ellipse".into();
    assert!(run(&document, with_query).is_err());
    let cancelled = AtomicBool::new(true);
    assert!(capture(
        ReadSnapshot {
            document: &document,
            revision: 1,
            selected: &[],
        },
        &read(ReadFamily::DocumentIndex, None, 0, 1),
        &cancelled,
    )
    .is_err());
}

#[test]
fn artwork_details_accept_the_new_job_and_kind_predicates() {
    let (document, job_a, ..) = fixture();
    let result = crate::assistant::application::query::capture(
        &document,
        &read(
            ReadFamily::Artwork,
            Some(ArtworkQuery {
                job_id: Some(job_a),
                kind: Some(ObjectKind::Ellipse),
                ..Default::default()
            }),
            0,
            100,
        ),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(result["total"], 3);
    assert!(result["items"][0].get("placement_mapping").is_some());
}
