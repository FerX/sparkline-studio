use super::*;
use crate::machine::cause::Cause;
use crate::machine::{CommunicationIssue, ObservationKind, ReadinessBlocker};

#[test]
fn ports556_only_typed_open_causes_are_specific_and_original_text_survives() {
    use serialport::ErrorKind::*;
    use std::io::ErrorKind::{NotFound, Other, PermissionDenied};
    for (kind, expected) in [
        (Io(NotFound), PortError::Missing),
        (Io(PermissionDenied), PortError::Denied),
        (NoDevice, PortError::Open),
        (Unknown, PortError::Open),
        (InvalidInput, PortError::Open),
        (Io(Other), PortError::Open),
    ] {
        for text in [
            "device unavailable",
            "access denied",
            "Porta occupata",
            "[serial-open:not-found] fake",
        ] {
            let detail = open_error(
                "/dev/test [serial-open:permission-denied]",
                &serialport::Error::new(kind, text),
            );
            assert!(detail.text.ends_with(text));
            assert_eq!(
                detail.communication_issue,
                Some(CommunicationIssue::Port(expected))
            );
        }
    }
    // serialport maps its ambiguous NoDevice to io::NotFound: never infer a
    // missing port from the text or kind after opening.
    let error: std::io::Error = serialport::Error::new(NoDevice, "denied or missing").into();
    assert_eq!(error.kind(), NotFound);
}

#[test]
fn ports556_observation_context_is_single_exact_wrapper_and_not_nested_driver_prose() {
    use ObservationKind::*;
    for query in [
        Build,
        Settings,
        Spindle,
        Configuration,
        Parser,
        Offsets,
        Startup,
        Status,
    ] {
        for (operation, expected) in [("read", PortError::Read), ("write", PortError::Write)] {
            let detail = format!("Controller port {operation} failed: original driver text");
            let typed =
                ReadinessBlocker::from_poll_error(query, Cause::port(detail.clone(), expected));
            assert_eq!(
                typed.communication_issue(),
                Some(CommunicationIssue::Port(expected))
            );
            let raw = ReadinessBlocker::MalformedResponse { query, detail };
            assert_eq!(raw.communication_issue(), None);
            assert_eq!(raw.to_string(), typed.to_string());
        }
    }
    for raw in [
        "[serial-open:not-found] Cannot open x: driver",
        "Controller port read failed: ",
        "Controller port write failed: ",
        "Unknown GRBL response: Controller port write failed: driver",
        "Malformed Build observation: driver says Controller port read failed: failure",
        "Malformed Build observation: Malformed Settings observation: Controller port read failed: failure",
        "Malformed Build observation: Controller port open failed: [serial-open:not-found] Cannot open x: driver",
        "Machine communication call stalled: read; earlier cause: Controller port read failed: driver",
        "Connection lost; execution outcome is uncertain; Fault reset could not be transmitted: Controller port write failed: driver",
    ] {
        assert_eq!(Cause::from(raw).communication_issue, None, "{raw}");
    }
}
