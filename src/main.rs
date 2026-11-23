mod cli;

use clap::Parser;
use cli::{Cli, Command};
use std::process::ExitCode;

fn main() -> ExitCode {
    // The guard's command line never reaches clap: clap's --help and --version exit 0, which
    // Claude Code takes as an allow, and a panic while parsing would exit 101 (also an allow).
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "guard") {
        return match args.next() {
            None => factoryctl::guard::guard_main(),
            Some(_) => factoryctl::guard::refuse_arguments(),
        };
    }
    match Cli::parse().command {
        // Unreachable in practice: a guard command line is handled above, before clap.
        Command::Guard => factoryctl::guard::guard_main(),
        Command::Version => {
            println!("factoryctl {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
    }
}
