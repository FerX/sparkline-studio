use sparkline_nesting::{
    verify_outcome, CancellationToken, NestRequest, NestService, NestingControl, ProgressEvent,
    VerifyEnvelope,
};
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

const HARD_INPUT_LIMIT: u64 = 64 * 1024 * 1024;

fn read(path: Option<&String>) -> Result<String, String> {
    let value = match path {
        Some(p) => {
            let metadata = fs::metadata(p).map_err(|e| e.to_string())?;
            if metadata.len() > HARD_INPUT_LIMIT {
                return Err("input exceeds the 64 MiB CLI admission limit".into());
            }
            fs::read_to_string(p).map_err(|e| e.to_string())?
        }
        None => {
            let mut s = String::new();
            io::stdin()
                .take(HARD_INPUT_LIMIT + 1)
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            s
        }
    };
    if value.len() as u64 > HARD_INPUT_LIMIT {
        Err("input exceeds the 64 MiB CLI admission limit".into())
    } else {
        Ok(value)
    }
}
fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("solve");
    let result = (|| -> Result<(), String> {
        match command {
            "solve" => {
                let request: NestRequest =
                    serde_json::from_str(&read(args.get(1))?).map_err(|e| e.to_string())?;
                let progress =
                    |event: ProgressEvent| eprintln!("{}", serde_json::to_string(&event).unwrap());
                let outcome = NestService
                    .solve(&request, &CancellationToken::default(), Some(&progress))
                    .map_err(|e| e.to_string())?;
                println!(
                    "{}",
                    serde_json::to_string_pretty(&outcome).map_err(|e| e.to_string())?
                );
                Ok(())
            }
            "portfolio" => {
                let request: NestRequest =
                    serde_json::from_str(&read(args.get(1))?).map_err(|e| e.to_string())?;
                let progress =
                    |event: ProgressEvent| eprintln!("{}", serde_json::to_string(&event).unwrap());
                let outcome = NestService
                    .solve_portfolio(&request, &NestingControl::default(), Some(&progress))
                    .map_err(|e| e.to_string())?;
                println!("{}", serde_json::to_string_pretty(&outcome).unwrap());
                Ok(())
            }
            "verify" => {
                let envelope: VerifyEnvelope =
                    serde_json::from_str(&read(args.get(1))?).map_err(|e| e.to_string())?;
                let receipt = verify_outcome(&envelope.request, &envelope.outcome)
                    .map_err(|e| e.to_string())?;
                println!("{}", serde_json::to_string_pretty(&receipt).unwrap());
                Ok(())
            }
            _ => Err(
                "usage: sparkline-nesting [solve|portfolio|verify] [json-file]; omit file for stdin".into(),
            ),
        }
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
