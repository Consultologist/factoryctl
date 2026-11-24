mod cli;

use clap::{CommandFactory, Parser};
use cli::{Cli, Command};
use factoryctl::commands::{self, Style};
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
    let cli = Cli::parse();
    let choice = cli.color.into();
    let stdout = Style::for_stdout(choice);
    let stderr = Style::for_stderr(choice);
    let _ = stdout;
    if cli.version {
        println!("{}", commands::version::line());
        return ExitCode::SUCCESS;
    }
    let result: Result<(), String> = match cli.command {
        // Unreachable in practice: a guard command line is handled above, before clap.
        Some(Command::Guard) => return factoryctl::guard::guard_main(),
        Some(Command::Version { json }) => {
            commands::version::run(json, &mut std::io::stdout()).map_err(|e| e.to_string())
        }
        None => {
            let _ = Cli::command().print_help();
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{} {e}", stderr.red("factoryctl: error:"));
            ExitCode::from(1)
        }
    }
}
