use sparkline_box_design::{
    generate, migrate_legacy_json, svg::proposal_svg, CancellationToken, GenerateRequest,
};
use std::{
    env, fs,
    io::{self, Read},
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let args: Vec<_> = env::args().collect();
    let req: GenerateRequest = if args.iter().any(|arg| arg == "--legacy") {
        migrate_legacy_json(&input, "cli", "legacy", 0, 0)?
    } else {
        serde_json::from_str(&input)?
    };
    let result = generate(&req, &CancellationToken::new())?;
    if let Some(i) = args.iter().position(|a| a == "--svg") {
        let path = args.get(i + 1).ok_or("--svg requires a path")?;
        fs::write(path, proposal_svg(&result))?
    }
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
