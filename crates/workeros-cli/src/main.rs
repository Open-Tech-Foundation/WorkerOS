//! `workeros`: runs ARM64 programs on the WorkerOS kernel, without a browser.

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--version"] => {
            println!("workeros {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["run", _program, ..] => {
            eprintln!("workeros: running programs is not implemented yet (SPEC.md, milestone M1)");
            ExitCode::FAILURE
        }
        _ => {
            eprintln!("usage: workeros run <program> [args]...\n       workeros --version");
            ExitCode::from(2)
        }
    }
}
