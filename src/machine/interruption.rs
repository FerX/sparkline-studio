//! Presentation evidence only. Reset and recovery decisions remain in the actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopAttempt {
    Pending,
    NotRequired,
    Transmitted,
    Unconfirmed,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interruption557_bounded_unicode_cause_and_identity_prevent_secondary_replacement() {
        let mut first = Interruption::new(&"α".repeat(3000));
        assert!(first.cause.chars().count() <= 2048);
        assert!(first.cause.ends_with("[truncated]"));
        let mut same = first.clone();
        same.stop = StopAttempt::Transmitted;
        first.update_stop(&same);
        assert_eq!(first.stop, StopAttempt::Transmitted);
        same.stop = StopAttempt::Pending;
        first.update_stop(&same);
        assert_eq!(first.stop, StopAttempt::Transmitted);
        let mut next = Interruption::new(&first.cause);
        next.stop = StopAttempt::Unconfirmed;
        first.update_stop(&next);
        assert_eq!(first.stop, StopAttempt::Transmitted);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interruption {
    pub(crate) id: u64,
    pub cause: String,
    /// Controller code read from the record that produced `cause`, if any.
    pub code: Option<super::ControllerCode>,
    pub(crate) communication_issue: Option<super::cause::CommunicationIssue>,
    pub stop: StopAttempt,
}
impl Interruption {
    pub(crate) fn new(cause: &(impl super::cause::StatusText + ?Sized)) -> Self {
        let code = cause.code();
        let communication_issue = cause.communication_issue();
        let cause = cause.text();
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        const LIMIT: usize = 2048;
        let mut cause = cause.chars().take(LIMIT + 1).collect::<String>();
        if cause.chars().count() > LIMIT {
            cause = cause.chars().take(LIMIT - 14).collect();
            cause.push_str("… [truncated]");
        }
        Self {
            id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            cause,
            code,
            communication_issue,
            stop: StopAttempt::Pending,
        }
    }

    pub(crate) fn update_stop(&mut self, next: &Self) {
        if self.id == next.id && self.stop == StopAttempt::Pending {
            self.stop = next.stop;
        }
    }
}
