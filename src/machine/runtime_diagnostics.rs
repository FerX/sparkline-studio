//! Passive initial-offset diagnostics. This actor deliberately has no write path.
use super::*;

pub(super) fn run_offset_diagnostics<T: MachineTransport>(
    mut transport: T,
    commands: mpsc::Receiver<Command>,
    events: status_events::Sender,
    controls: WorkerControls,
    blocker: ReadinessBlocker,
) {
    let message = blocker.to_string();
    let mut status = RuntimeStatus {
        state: RuntimeState::Diagnostics,
        progress: empty_progress(),
        console_records: vec![message.clone()],
        message,
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        observation: None,
        readiness_blockers: vec![blocker],
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    };
    let _ = events.send(status.clone());
    let mut bytes = [0_u8; 512];
    let message = loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            return;
        }
        match commands.recv_timeout(Duration::from_millis(20)) {
            Ok(Command::Disconnect) => {
                controls.communication.confirm_disconnect();
                break "Disconnected from controller diagnostics".into();
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            // Consume every other queued command without any device write.
            _ => {}
        }
        match transport.read_with_cause(&mut bytes) {
            Ok(TransportPoll::Read(count)) if count <= bytes.len() => {}
            Ok(TransportPoll::NoData) => {}
            Ok(TransportPoll::Disconnected | TransportPoll::Read(_)) => {
                break Cause::communication(
                    "Controller connection lost during diagnostics".into(),
                    super::super::CommunicationIssue::LinkLost,
                )
            }
            Err(mut cause) => {
                cause.text = format!(
                    "Controller connection lost during diagnostics: {}",
                    cause.text
                );
                break cause;
            }
        }
    };
    drop(transport);
    status.state = RuntimeState::Disconnected;
    status.communication_issue = message.communication_issue;
    status.message = message.text;
    let _ = events.send(status);
}
