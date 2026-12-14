use sparkline_box_design::*;

#[test]
fn legacy_schema_ten_maps_actual_fields() {
    let payload = r#"{"schema":10,"revision":"d09a07ea464f674fc320a88426c033ee7ddfe691","spec":{"width":180,"depth":120,"height":60,"thickness":3,"lid":true,"compartments":true,"columns":3,"rows":2,"divider_height":45,"removed":[],"partition":null,"wall_layout":null,"wall_links":null,"finger_width":null,"finger_space":null,"joint_clearance":0,"lid_style":"flat","lid_handle":"none","lid_clearance":0.1,"lid_play":0.3,"lid_height":12,"brim_height":3,"handle_height":24,"fitted_handles":true,"handle_width":0,"handle_axis":0,"handle_clearance":0,"fang_size":0,"split":null,"inset_openings":[],"inset_hole_diameter":20,"inset_slot_length":30,"inset_slot_width":10,"inset_slot_inset":15,"assembly_references":false,"reference_height":3,"reference_margin":2}}"#;
    let r = migrate_legacy_json(payload, "op", "doc", 3, 4).unwrap();
    assert_eq!(r.definition.columns, 3);
    assert_eq!(r.definition.lid_style, LidStyle::Flat);
    assert_eq!(r.document_revision, 3)
}

#[test]
fn legacy_migration_refuses_identity_dependent_saved_split() {
    let payload = r#"{"schema":10,"revision":"d09a07ea464f674fc320a88426c033ee7ddfe691","spec":{"width":180,"depth":120,"height":60,"thickness":3,"compartments":false,"columns":1,"rows":1,"divider_height":45,"removed":[],"partition":null,"wall_layout":null,"wall_links":null,"split":{"profile":"direct-v1"}}}"#;
    assert!(matches!(
        migrate_legacy_json(payload, "o", "d", 1, 1),
        Err(BoxError::Unsupported { .. })
    ))
}

#[test]
fn legacy_partition_tree_becomes_editable_wall_layout() {
    let payload = r#"{"schema":10,"revision":"d09a07ea464f674fc320a88426c033ee7ddfe691","spec":{"width":180,"depth":120,"height":60,"thickness":3,"compartments":true,"columns":1,"rows":1,"divider_height":45,"removed":[],"partition":["v",0.5,[],["h",0.5,[],[]]],"wall_layout":null,"wall_links":null}}"#;
    let request = migrate_legacy_json(payload, "partition", "doc", 1, 1).unwrap();
    let layout = request.definition.wall_layout.as_ref().unwrap();

    assert_eq!(layout.xs.len(), 1);
    assert_eq!(layout.ys.len(), 1);
    assert_eq!(
        layout.vertical,
        vec![vec![true, true, true], vec![true, true, true]]
    );
    assert_eq!(
        layout.horizontal,
        vec![vec![true, true], vec![false, true], vec![true, true]]
    );
    assert!((layout.xs[0] - 0.5).abs() < 1e-9);
    assert!((layout.ys[0] - 0.5).abs() < 1e-9);

    let proposal = generate(&request, &CancellationToken::new()).unwrap();
    assert!(proposal.panels.iter().any(|panel| matches!(
        panel.role,
        PanelRole::VerticalDivider | PanelRole::HorizontalDivider
    )));
}

#[test]
fn legacy_wall_links_preserve_semantic_references() {
    let payload = r#"{"schema":10,"revision":"d09a07ea464f674fc320a88426c033ee7ddfe691","spec":{"width":180,"depth":120,"height":60,"thickness":3,"compartments":true,"columns":2,"rows":2,"divider_height":45,"removed":[],"partition":null,"wall_layout":{"xs":[0.5],"ys":[0.5],"v":[[true,true,true],[true,true,true]],"h":[[true,true],[true,true],[true,true]]},"wall_links":{"groups":[[["v",0.5,0,1]],[["h",0.5,0,1]]],"free":[["h",0.5,0,1]]}}}"#;
    let request = migrate_legacy_json(payload, "links", "doc", 1, 1).unwrap();
    let links = request.definition.wall_links.as_ref().unwrap();

    assert_eq!(links.groups.len(), 2);
    assert_eq!(links.groups[0].len(), 1);
    assert_eq!(links.free.len(), 1);
    assert_eq!(links.groups[0][0].axis, Axis::X);
    assert_eq!(links.free[0].axis, Axis::Y);

    let proposal = generate(&request, &CancellationToken::new()).unwrap();
    assert!(!proposal.panels.is_empty());
}
