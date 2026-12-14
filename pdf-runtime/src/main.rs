//! One-shot PDF interpretation process. The host owns cancellation and document adoption.
mod boundary;
mod extract;
mod preflight;
mod protocol;
#[cfg(test)]
mod tests;
use base64::{Engine, engine::general_purpose::STANDARD};
use protocol::*;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
fn emit(output: &mut impl Write, frame: &Frame) -> Result<(), String> {
    struct Bounded(Vec<u8>);
    impl Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if self.0.len().saturating_add(bytes.len()) > MAX_FRAME {
                return Err(io::Error::other("PDF response frame exceeds 512 MiB"));
            }
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut encoded = Bounded(Vec::new());
    serde_json::to_writer(&mut encoded, frame).map_err(|e| e.to_string())?;
    output.write_all(&encoded.0).map_err(|e| e.to_string())?;
    output
        .write_all(b"\n")
        .and_then(|()| output.flush())
        .map_err(|e| e.to_string())
}
fn run() -> Result<(), String> {
    let mut line = Vec::new();
    io::stdin()
        .take((MAX_INPUT * 4 / 3 + 4096) as u64)
        .read_to_end(&mut line)
        .map_err(|e| e.to_string())?;
    if line.len() > MAX_INPUT * 4 / 3 + 1024 {
        return Err("PDF worker request exceeds the input limit".into());
    }
    let request: Request =
        serde_json::from_slice(&line).map_err(|_| "Invalid PDF worker request")?;
    if request.version != VERSION {
        return Err("Unsupported PDF worker protocol".into());
    }
    let bytes = STANDARD
        .decode(request.pdf_base64)
        .map_err(|_| "Invalid PDF base64 input")?;
    if bytes.is_empty() || bytes.len() > MAX_INPUT {
        return Err("PDF input must be between 1 byte and 64 MiB".into());
    }
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let mut output = io::BufWriter::new(io::stdout().lock());
    let (pages, decoded_pixels) = extract::document_with_usage(bytes, |completed, total| {
        emit(
            &mut output,
            &Frame::Progress {
                version: VERSION,
                completed,
                total,
            },
        )
    })?;
    emit(
        &mut output,
        &Frame::Report {
            version: VERSION,
            source_sha256: hash,
            decoded_pixels,
            pages,
        },
    )
}
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("{IDENTITY}");
        return;
    }
    let result = std::panic::catch_unwind(run)
        .unwrap_or_else(|_| Err("PDF worker failed; no partial result adopted".into()));
    if let Err(message) = result {
        let _ = emit(
            &mut io::stdout().lock(),
            &Frame::Error {
                version: VERSION,
                message,
            },
        );
        std::process::exit(1);
    }
}
