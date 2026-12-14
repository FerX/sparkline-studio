//! Conservative port diagnostics; never interprets driver prose or changes I/O.
const MISSING: &str = "[serial-open:not-found] ";
const DENIED: &str = "[serial-open:permission-denied] ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortError {
    Missing,
    Denied,
    Open,
    Read,
    Write,
}

pub(super) fn open_error(port: &str, error: &serialport::Error) -> super::cause::Cause {
    use serialport::ErrorKind;
    use std::io::ErrorKind::{NotFound, PermissionDenied};
    // NoDevice conflates missing, denied and busy on supported platforms.
    let (kind, tag) = match error.kind() {
        ErrorKind::Io(NotFound) => (PortError::Missing, MISSING),
        ErrorKind::Io(PermissionDenied) => (PortError::Denied, DENIED),
        _ => (PortError::Open, ""),
    };
    super::cause::Cause::port(format!("{tag}Cannot open {port}: {error}"), kind)
}

#[cfg(test)]
mod tests;
