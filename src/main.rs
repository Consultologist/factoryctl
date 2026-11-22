mod cli;

use clap::Parser;
use cli::{Cli, Command};
use std::process::ExitCode;

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Guard => {
            // Stub until the guard exists: refuse everything.
            let reason = "the guard is not implemented yet";
            println!(
                "{{\"hookSpecificOutput\":{{\"hookEventName\":\"PreToolUse\",\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"{reason}\"}}}}"
            );
            eprintln!("Refused by factoryctl guard: {reason}");
            ExitCode::from(2)
        }
        Command::Version => {
            println!("factoryctl {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
    }
}
