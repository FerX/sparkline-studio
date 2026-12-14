use super::*;
#[test]
fn artwork_to_observed_head_preserves_selected_anchor_for_all_origins_337() {
    let ctx = egui::Context::default();
    for (corner, target) in [
        (crate::machine::OriginCorner::LowerLeft, [17., 269.]),
        (crate::machine::OriginCorner::LowerRight, [383., 269.]),
        (crate::machine::OriginCorner::UpperLeft, [17., 31.]),
        (crate::machine::OriginCorner::UpperRight, [383., 31.]),
    ] {
        for index in 0..9 {
            let mut app = Studio::initialize(&ctx, false, None);
            app.doc.set_page_size([400., 300.]).unwrap();
            app.doc.pages[0].origin = [850., -350.];
            app.machine_ui.catalog = ProfileCatalog {
                profiles: vec![MachineProfile {
                    id: "toolbar-virtual".into(),
                    name: "Virtual".into(),
                    serial_port: "virtual://grbl".into(),
                    baud: 115200,
                    workspace_mm: [400., 300.],
                    s_max: 1000,
                    version_prefix: "1.1h".into(),
                    coordinate_mode: crate::machine::CoordinateMode::DeclaredBounds,
                    origin: corner,
                    homing: HomingAssumption::Manual,
                    control_lines: Default::default(),
                }],
                active_profile: Some("toolbar-virtual".into()),
                ..Default::default()
            };
            let id = app
                .doc
                .add("A", Geometry::Rectangle, [50., 60.], [20., 30.]);
            app.select_single(Some(id));
            app.place_selection_reference(index, Some(target));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while app.arrangement_job.is_some() {
                app.poll_arrangement(&ctx);
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let point = super::super::numeric_transforms::reference_point(
                app.numeric_selection().unwrap().bounds,
                index,
            );
            assert_eq!(point, [17., 31.]);
            assert!(app.machine_ui.runtime.is_none());
            assert_eq!(app.history.undo.len(), 1);
        }
    }
}
