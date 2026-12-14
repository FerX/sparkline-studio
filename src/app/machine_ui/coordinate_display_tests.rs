use super::*;
use crate::machine::*;

#[test]
fn page_display_rulers_and_inverse_edits_follow_all_four_corners_336() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.set_page_size([400., 300.]).unwrap();
    app.machine_ui.catalog = ProfileCatalog {
        profiles: vec![MachineProfile {
            id: "origin-display".into(),
            name: "Virtual".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115200,
            workspace_mm: [400., 300.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }],
        active_profile: Some("origin-display".into()),
        ..Default::default()
    };
    let original = app.doc.clone();
    let page = app.doc.active_page;
    for (corner, expected) in [
        (OriginCorner::LowerLeft, [17., 269.]),
        (OriginCorner::LowerRight, [383., 269.]),
        (OriginCorner::UpperLeft, [17., 31.]),
        (OriginCorner::UpperRight, [383., 31.]),
    ] {
        app.machine_ui.catalog.profiles[0].origin = corner;
        assert_eq!(app.page_device_point(page, [17., 31.], false), expected);
        assert_eq!(app.page_device_point(page, expected, true), [17., 31.]);
        let changed = app.page_device_point(page, [expected[0] + 5., expected[1] + 7.], true);
        let s = corner.signs();
        assert_eq!(changed, [17. + 5. * s[0], 31. - 7. * s[1]]);
        assert_eq!(app.doc, original);
    }
}
