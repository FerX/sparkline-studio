use sparkline_box_design::*;

const LEGACY: &str = r#"{"schema":10,"revision":"d09a07ea464f674fc320a88426c033ee7ddfe691","spec":{"width":180,"depth":120,"height":60,"thickness":3,"lid":false,"compartments":true,"columns":2,"rows":1,"divider_height":45,"removed":[],"partition":null,"wall_layout":null,"wall_links":null}}"#;

#[test]
fn host_adapter_flattens_complete_atomic_publication() {
    let prepared = BoxHostAdapter::default()
        .prepare_legacy_json(
            LEGACY,
            "adapter",
            "document",
            7,
            9,
            &CancellationToken::new(),
        )
        .unwrap();

    assert!(PublicationGuard {
        document_id: "document",
        document_revision: 7,
        generation: 9,
    }
    .accepts(&prepared.proposal));
    assert!(prepared
        .items
        .iter()
        .any(|item| item.role == ProcessingRole::Cut));
    assert!(prepared.items.iter().all(|item| prepared
        .proposal
        .panels
        .iter()
        .any(|panel| panel.id == item.panel_id && panel.source_id == item.source_id)));
}

#[test]
fn host_adapter_cancellation_publishes_nothing() {
    let token = CancellationToken::new();
    token.cancel();
    assert_eq!(
        BoxHostAdapter::default()
            .prepare_legacy_json(LEGACY, "adapter", "document", 7, 9, &token)
            .unwrap_err(),
        BoxError::Cancelled
    );
}
