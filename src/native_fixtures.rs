//! Deterministic native project fixtures for geometry parity verification.
//!
//! This module deliberately builds real [`Document`] values and persists them
//! through [`crate::project_storage`]. It is not a second project serializer.

use crate::document::{ArtworkProcessingPolicy, Document, LayerMode, Object};
use crate::geometry::{Geometry, Op};
use crate::placement::AffinePlacement;
use crate::project_storage;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

const PAGE_SIZE: [f64; 2] = [240.0, 180.0];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeFixtureReceipt {
    pub directory: PathBuf,
    pub project_files: Vec<PathBuf>,
    pub oracle_path: PathBuf,
}

#[derive(Serialize)]
struct FixtureOracle {
    schema: &'static str,
    page_size_mm: [f64; 2],
    projects: Vec<ProjectOracle>,
}

#[derive(Serialize)]
struct ProjectOracle {
    file: &'static str,
    cases: Vec<CaseOracle>,
    sources: Vec<SourceOracle>,
}

#[derive(Serialize)]
struct CaseOracle {
    id: &'static str,
    purpose: &'static str,
    object_ids: Vec<u64>,
    group_ids: Vec<u64>,
    expectation: serde_json::Value,
}

#[derive(Serialize)]
struct SourceOracle {
    id: u64,
    name: String,
    sha256: String,
}

struct FixtureProject {
    file: &'static str,
    document: Document,
    cases: Vec<CaseOracle>,
}

/// Writes a complete, finite geometry-parity fixture set into a new directory.
///
/// The destination itself must not exist. This is intentionally stricter than
/// ordinary Save: fixture generation never merges with or replaces operator
/// data. A failed generation leaves its new directory available for diagnosis;
/// rerunning therefore requires another new destination.
pub fn write(output_directory: &Path) -> Result<NativeFixtureReceipt, String> {
    fs::create_dir(output_directory).map_err(|error| {
        format!(
            "Native fixture directory must be new ({}): {error}",
            output_directory.display()
        )
    })?;

    write_created_directory(output_directory)
}

fn write_created_directory(output_directory: &Path) -> Result<NativeFixtureReceipt, String> {
    let projects = fixture_projects()?;
    let cancel = AtomicBool::new(false);
    let mut project_files = Vec::with_capacity(projects.len());
    let mut project_oracles = Vec::with_capacity(projects.len());

    for fixture in projects {
        fixture.document.validate()?;
        let sources = fixture
            .document
            .objects
            .iter()
            .map(source_oracle)
            .collect::<Result<Vec<_>, _>>()?;
        let path = output_directory.join(fixture.file);
        let receipt = project_storage::save(&fixture.document, &path, None, &cancel)?;
        if receipt.document != fixture.document {
            return Err(format!(
                "Verified fixture {} differs from its native source document",
                fixture.file
            ));
        }
        project_files.push(path);
        project_oracles.push(ProjectOracle {
            file: fixture.file,
            cases: fixture.cases,
            sources,
        });
    }

    let oracle_path = output_directory.join("geometry-oracle.json");
    let oracle = FixtureOracle {
        schema: "sparkline-native-geometry-oracle-v1",
        page_size_mm: PAGE_SIZE,
        projects: project_oracles,
    };
    let mut bytes = serde_json::to_vec_pretty(&oracle).map_err(|error| error.to_string())?;
    bytes.push(b'\n');
    fs::write(&oracle_path, bytes).map_err(|error| error.to_string())?;

    Ok(NativeFixtureReceipt {
        directory: output_directory.to_path_buf(),
        project_files,
        oracle_path,
    })
}

fn source_oracle(object: &Object) -> Result<SourceOracle, String> {
    let bytes = serde_json::to_vec(object).map_err(|error| error.to_string())?;
    Ok(SourceOracle {
        id: object.id,
        name: object.name.clone(),
        sha256: format!("{:x}", Sha256::digest(bytes)),
    })
}

fn fixture_projects() -> Result<Vec<FixtureProject>, String> {
    Ok(vec![
        arrangement_fixture()?,
        offset_fixture()?,
        boolean_fixture()?,
    ])
}

fn base_document(name: &str) -> Result<Document, String> {
    let mut document = Document::default();
    document.name = name.into();
    document.set_page_size(PAGE_SIZE)?;
    Ok(document)
}

fn arrangement_fixture() -> Result<FixtureProject, String> {
    let mut document = base_document("Native parity - arrangement")?;
    let page = document.active_page;
    let a_rect = document.add(
        "A grouped rectangle",
        Geometry::Rectangle,
        [10., 10.],
        [28., 18.],
    );
    let a_curve = document.add("A grouped cubic", cubic(), [42., 10.], [34., 20.]);
    let a_ellipse = document.add(
        "A ungrouped ellipse",
        Geometry::Ellipse,
        [82., 10.],
        [24., 18.],
    );
    let a_group = document.create_group(page, "A mixed group", &[a_rect, a_curve])?;

    let b_left = document.add(
        "B grouped left",
        Geometry::Rectangle,
        [10., 42.],
        [18., 14.],
    );
    let b_right = document.add(
        "B grouped right",
        Geometry::Rectangle,
        [31., 42.],
        [18., 14.],
    );
    let b_free = document.add("B ungrouped", Geometry::Rectangle, [52., 42.], [18., 14.]);
    let b_group = document.create_group(page, "B partial group", &[b_left, b_right])?;

    let c_left = document.add("C left unit", Geometry::Rectangle, [10., 70.], [14., 12.]);
    let c_middle = document.add(
        "C middle primary",
        Geometry::Rectangle,
        [38., 70.],
        [14., 12.],
    );
    let c_right = document.add("C right unit", Geometry::Rectangle, [66., 70.], [14., 12.]);

    let d = document.add("D affine cubic", cubic(), [15., 105.], [42., 24.]);
    document
        .objects
        .iter_mut()
        .find(|object| object.id == d)
        .expect("new object exists")
        .placement = AffinePlacement::new([0.906_307_787, 0.422_618_262, 0.18, 1.0, 14., -9.])?;

    let e_first = document.add(
        "E lifecycle first",
        Geometry::Rectangle,
        [120., 40.],
        [20., 16.],
    );
    let e_second = document.add(
        "E lifecycle second",
        Geometry::Ellipse,
        [145., 40.],
        [20., 16.],
    );
    let e_group = document.create_group(page, "E lifecycle group", &[e_first, e_second])?;
    document.validate()?;

    Ok(FixtureProject {
        file: "tg03-arrangement-current.spark",
        document,
        cases: vec![
            case(
                "A",
                "Grouped rectangle and cubic with an ungrouped ellipse",
                vec![a_rect, a_curve, a_ellipse],
                vec![a_group],
                serde_json::json!({"group_members": [a_rect, a_curve], "ungrouped": a_ellipse}),
            ),
            case(
                "B",
                "Partial grouped selection",
                vec![b_left, b_right, b_free],
                vec![b_group],
                serde_json::json!({"group_members": [b_left, b_right], "ungrouped": b_free}),
            ),
            case(
                "C",
                "Spatial ordering independent from identifiers",
                vec![c_left, c_middle, c_right],
                vec![],
                serde_json::json!({"left_to_right": [c_left, c_middle, c_right], "primary": c_middle}),
            ),
            case(
                "D",
                "Cubic source under rotation and shear",
                vec![d],
                vec![],
                serde_json::json!({"placement": [0.906307787, 0.422618262, 0.18, 1.0, 14.0, -9.0]}),
            ),
            case(
                "E",
                "Group lifecycle source scene",
                vec![e_first, e_second],
                vec![e_group],
                serde_json::json!({"initial_group_members": [e_first, e_second]}),
            ),
        ],
    })
}

fn offset_fixture() -> Result<FixtureProject, String> {
    let mut document = base_document("Native parity - paths and policies")?;
    let blue_layer =
        document.add_layer("Blue Line", [22, 121, 160], LayerMode::Line, 1_000., 20.)?;
    let red_layer = document.add_layer("Red Fill", [196, 46, 54], LayerMode::Fill, 900., 22.)?;
    let f = document.add(
        "F rectangle with hole",
        compound_rectangle_with_hole(),
        [10., 10.],
        [40., 30.],
    );
    let g = document.add("G open LQC", open_lqc(), [15., 70.], [50., 12.]);
    let h_lines = document.add("H line series", line_series(), [80., 10.], [45., 28.]);
    let h_square = document.add(
        "H ten millimetre square",
        Geometry::Rectangle,
        [80., 50.],
        [10., 10.],
    );
    let h_cross = document.add(
        "H self intersecting open",
        open_cross(),
        [100., 48.],
        [24., 18.],
    );

    let blue = document.add(
        "I blue line source",
        Geometry::Rectangle,
        [10., 105.],
        [24., 18.],
    );
    document.assign_layer(&[blue], blue_layer)?;
    document.set_processing_policy(&[blue], ArtworkProcessingPolicy::Any)?;
    let red = document.add(
        "I red fill line-only unassigned",
        Geometry::Ellipse,
        [42., 105.],
        [24., 18.],
    );
    document.assign_layer(&[red], red_layer)?;
    document.unassign_processing(&[red])?;
    document.set_processing_policy(&[red], ArtworkProcessingPolicy::LineOnly)?;
    let red_object = object_mut(&mut document, red);
    red_object.color = [196, 46, 54];
    red_object.fill = Some([196, 46, 54]);

    let j = document.add(
        "J linked recovery cubic source",
        cubic(),
        [85., 100.],
        [42., 26.],
    );
    document.validate()?;

    Ok(FixtureProject {
        file: "tg06-paths-current.spark",
        document,
        cases: vec![
            case(
                "F",
                "Compound contour with one hole",
                vec![f],
                vec![],
                serde_json::json!({"outer_mm": [40.0, 30.0], "hole_mm": [12.0, 8.0], "signed_area_mm2": 1104.0}),
            ),
            case(
                "G",
                "Open line-quadratic-cubic path",
                vec![g],
                vec![],
                serde_json::json!({"start_mm": [15.0, 70.0], "end_mm": [65.0, 82.0], "segments": ["line", "quadratic", "cubic"]}),
            ),
            case(
                "H",
                "Line series, collapsing square and self-intersecting open path",
                vec![h_lines, h_square, h_cross],
                vec![],
                serde_json::json!({"square_area_mm2": 100.0, "degenerate_after_inset_mm": 5.0, "self_intersection_expected": true}),
            ),
            case(
                "I",
                "Assigned Any line source and unassigned LineOnly red source",
                vec![blue, red],
                vec![],
                serde_json::json!({"assigned": blue, "unassigned": red, "policies": {blue.to_string(): "any", red.to_string(): "line_only"}}),
            ),
            case(
                "J",
                "Stable cubic input for linked-result recovery",
                vec![j],
                vec![],
                serde_json::json!({"source_only": true}),
            ),
        ],
    })
}

fn boolean_fixture() -> Result<FixtureProject, String> {
    let mut document = base_document("Native parity - boolean and refusal")?;
    let blue_layer =
        document.add_layer("Blue Line", [22, 121, 160], LayerMode::Line, 1_000., 20.)?;
    let fill_layer = document.add_layer("Red Fill", [196, 46, 54], LayerMode::Fill, 900., 22.)?;
    let k_a = document.add("K overlap A", Geometry::Rectangle, [10., 110.], [20., 20.]);
    let k_b = document.add("K overlap B", Geometry::Rectangle, [20., 110.], [20., 20.]);

    let l_cutter = document.add(
        "L cutter lower id",
        Geometry::Rectangle,
        [65., 115.],
        [10., 10.],
    );
    let l_base = document.add(
        "L explicit base higher id",
        Geometry::Rectangle,
        [55., 105.],
        [30., 30.],
    );

    let m_subject = document.add(
        "M compound subject",
        compound_with_hole_and_island(),
        [100., 15.],
        [48., 44.],
    );
    let m_cross = document.add(
        "M crossing rectangle",
        Geometry::Rectangle,
        [120., 4.],
        [18., 66.],
    );

    let n_any = document.add("N policy Any", Geometry::Rectangle, [10., 20.], [14., 12.]);
    document.assign_layer(&[n_any], blue_layer)?;
    let n_line = document.add(
        "N policy LineOnly",
        Geometry::Rectangle,
        [30., 20.],
        [14., 12.],
    );
    document.assign_layer(&[n_line], blue_layer)?;
    document.set_processing_policy(&[n_line], ArtworkProcessingPolicy::LineOnly)?;
    let n_fill = document.add(
        "N policy FillOnly",
        Geometry::Ellipse,
        [50., 20.],
        [14., 12.],
    );
    document.unassign_processing(&[n_fill])?;
    document.set_processing_policy(&[n_fill], ArtworkProcessingPolicy::FillOnly)?;
    document.assign_layer(&[n_fill], fill_layer)?;
    let n_reference = document.add(
        "N policy ReferenceOnly",
        Geometry::Rectangle,
        [70., 20.],
        [14., 12.],
    );
    document.set_processing_policy(&[n_reference], ArtworkProcessingPolicy::ReferenceOnly)?;

    let o_touch_a = document.add(
        "O edge touch A",
        Geometry::Rectangle,
        [10., 60.],
        [20., 20.],
    );
    let o_touch_b = document.add(
        "O edge touch B",
        Geometry::Rectangle,
        [30., 60.],
        [20., 20.],
    );
    let o_coincident = document.add(
        "O coincident with touch A",
        Geometry::Rectangle,
        [10., 60.],
        [20., 20.],
    );
    let o_zero = document.add(
        "O zero area closed contour",
        zero_area_closed(),
        [60., 62.],
        [24., 16.],
    );
    document.validate()?;

    Ok(FixtureProject {
        file: "tg07-boolean-current.spark",
        document,
        cases: vec![
            case(
                "K",
                "Two overlapping rectangles",
                vec![k_a, k_b],
                vec![],
                serde_json::json!({"union_area_mm2": 600.0, "intersection_area_mm2": 200.0}),
            ),
            case(
                "L",
                "Explicit base is independent from identifier ordering",
                vec![l_cutter, l_base],
                vec![],
                serde_json::json!({"base": l_base, "cutter": l_cutter, "difference_area_mm2": 800.0, "cutter_id_is_lower": true}),
            ),
            case(
                "M",
                "Compound outer-hole-island subject crossed by a rectangle",
                vec![m_subject, m_cross],
                vec![],
                serde_json::json!({"component_winding": ["outer", "hole", "island"], "subject_signed_area_mm2": 1436.16}),
            ),
            case(
                "N",
                "All processing policies with compatible assignment states",
                vec![n_any, n_line, n_fill, n_reference],
                vec![],
                serde_json::json!({"policies": {n_any.to_string(): "any", n_line.to_string(): "line_only", n_fill.to_string(): "fill_only", n_reference.to_string(): "reference_only"}}),
            ),
            case(
                "O",
                "Edge touching, coincident and zero-area refusal inputs",
                vec![o_touch_a, o_touch_b, o_coincident, o_zero],
                vec![],
                serde_json::json!({"edge_touch_pair": [o_touch_a, o_touch_b], "coincident_pair": [o_touch_a, o_coincident], "must_reject": [o_zero]}),
            ),
        ],
    })
}

fn case(
    id: &'static str,
    purpose: &'static str,
    object_ids: Vec<u64>,
    group_ids: Vec<u64>,
    expectation: serde_json::Value,
) -> CaseOracle {
    CaseOracle {
        id,
        purpose,
        object_ids,
        group_ids,
        expectation,
    }
}

fn object_mut(document: &mut Document, id: u64) -> &mut Object {
    document
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .expect("fixture object exists")
}

fn cubic() -> Geometry {
    Geometry::Curve {
        points: [[0., 0.5], [0.2, -0.2], [0.75, 1.25], [1., 0.5]],
    }
}

fn compound_rectangle_with_hole() -> Geometry {
    Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::L([1., 0.]),
            Op::L([1., 1.]),
            Op::L([0., 1.]),
            Op::Z,
            Op::M([0.35, 11. / 30.]),
            Op::L([0.35, 19. / 30.]),
            Op::L([0.65, 19. / 30.]),
            Op::L([0.65, 11. / 30.]),
            Op::Z,
        ],
    }
}

fn compound_with_hole_and_island() -> Geometry {
    Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::L([1., 0.]),
            Op::L([1., 1.]),
            Op::L([0., 1.]),
            Op::Z,
            Op::M([0.2, 0.2]),
            Op::L([0.2, 0.8]),
            Op::L([0.8, 0.8]),
            Op::L([0.8, 0.2]),
            Op::Z,
            Op::M([0.4, 0.4]),
            Op::L([0.6, 0.4]),
            Op::L([0.6, 0.6]),
            Op::L([0.4, 0.6]),
            Op::Z,
        ],
    }
}

fn open_lqc() -> Geometry {
    Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::L([0.2, 0.25]),
            Op::Q([0.42, -0.1], [0.65, 0.5]),
            Op::C([0.76, 0.9], [0.9, 1.1], [1., 1.]),
        ],
    }
}

fn line_series() -> Geometry {
    Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::L([1., 0.]),
            Op::M([0., 0.33]),
            Op::L([0.75, 0.33]),
            Op::M([0., 0.66]),
            Op::L([0.5, 0.66]),
            Op::M([0., 1.]),
            Op::L([0.25, 1.]),
        ],
    }
}

fn open_cross() -> Geometry {
    Geometry::Path {
        ops: vec![
            Op::M([0., 0.]),
            Op::L([1., 1.]),
            Op::L([0., 1.]),
            Op::L([1., 0.]),
        ],
    }
}

fn zero_area_closed() -> Geometry {
    Geometry::Path {
        ops: vec![Op::M([0., 0.5]), Op::L([0.5, 0.5]), Op::L([1., 0.5]), Op::Z],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{PathEl, Shape};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn native_fixtures_preserve_geometry_groups_policies_and_roundtrip() {
        let root = tempfile::tempdir().unwrap();
        let output = root.path().join("native-fixtures");
        let receipt = write(&output).unwrap();
        assert_eq!(receipt.project_files.len(), 3);
        assert!(receipt.oracle_path.is_file());
        assert!(write(&output).is_err(), "existing output must be refused");

        let cancel = AtomicBool::new(false);
        let arrangement =
            project_storage::load(&output.join("tg03-arrangement-current.spark"), &cancel)
                .unwrap()
                .document;
        arrangement.validate().unwrap();
        assert_eq!(arrangement.groups.len(), 3);
        assert_eq!(arrangement.groups[0].member_ids, vec![1, 2]);
        assert!(!arrangement.groups[0].member_ids.contains(&3));

        let paths = project_storage::load(&output.join("tg06-paths-current.spark"), &cancel)
            .unwrap()
            .document;
        paths.validate().unwrap();
        let compound = paths.objects.iter().find(|object| object.id == 1).unwrap();
        assert!((compound.path().area() - 1104.).abs() <= 1e-9);
        let open = paths.objects.iter().find(|object| object.id == 2).unwrap();
        let open_path = open.path();
        let elements = open_path.elements();
        assert!(matches!(elements[1], PathEl::LineTo(_)));
        assert!(matches!(elements[2], PathEl::QuadTo(_, _)));
        assert!(matches!(elements[3], PathEl::CurveTo(_, _, _)));
        assert_eq!(elements[0], PathEl::MoveTo((15., 70.).into()));
        assert!(
            matches!(elements[3], PathEl::CurveTo(_, _, point) if point == kurbo::Point::new(65., 82.))
        );
        let red = paths
            .objects
            .iter()
            .find(|object| object.name == "I red fill line-only unassigned")
            .unwrap();
        assert_eq!(red.processing_policy, ArtworkProcessingPolicy::LineOnly);
        assert!(!red.processing_assigned);
        assert_eq!(paths.layer(red.layer_id).unwrap().name, "Red Fill");

        let boolean = project_storage::load(&output.join("tg07-boolean-current.spark"), &cancel)
            .unwrap()
            .document;
        boolean.validate().unwrap();
        let policies = boolean
            .objects
            .iter()
            .filter(|object| object.name.starts_with("N policy"))
            .map(|object| object.processing_policy)
            .collect::<Vec<_>>();
        assert_eq!(
            policies,
            vec![
                ArtworkProcessingPolicy::Any,
                ArtworkProcessingPolicy::LineOnly,
                ArtworkProcessingPolicy::FillOnly,
                ArtworkProcessingPolicy::ReferenceOnly,
            ]
        );
        let zero = boolean
            .objects
            .iter()
            .find(|object| object.name == "O zero area closed contour")
            .unwrap();
        assert_eq!(zero.path().area(), 0.0);
        let compound_subject = boolean
            .objects
            .iter()
            .find(|object| object.name == "M compound subject")
            .unwrap();
        assert!((compound_subject.path().area() - 1_436.16).abs() <= 1e-9);

        let oracle: serde_json::Value =
            serde_json::from_slice(&fs::read(&receipt.oracle_path).unwrap()).unwrap();
        let projects = oracle["projects"].as_array().unwrap();
        assert_eq!(
            projects
                .iter()
                .map(|project| project["cases"].as_array().unwrap().len())
                .sum::<usize>(),
            15
        );
        assert!(projects.iter().all(|project| project["sources"]
            .as_array()
            .unwrap()
            .iter()
            .all(|source| source["sha256"].as_str().unwrap().len() == 64)));

        let expected = fixture_projects().unwrap();
        for fixture in expected {
            let loaded = project_storage::load(&output.join(fixture.file), &cancel)
                .unwrap()
                .document;
            assert_eq!(loaded, fixture.document);
        }
    }
}
