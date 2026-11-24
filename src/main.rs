mod cli;

use clap::{CommandFactory, Parser};
use cli::{AcceptMode, Cli, Command, GrantMode, StopMode};
use factoryctl::commands::{self, Env, Style, accept, grant, stop, stop::StopCmd};
use factoryctl::driver::SystemMeta;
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
        Some(Command::Stop { mode }) => {
            let (cmd, build) = match mode {
                StopMode::Session(b) => (StopCmd::Session, b.build),
                StopMode::Area(b) => (StopCmd::Area, b.build),
                StopMode::Clear(b) => (StopCmd::Clear, b.build),
                StopMode::Status(b) => (StopCmd::Status, b.build),
            };
            with_env(&build, |env| {
                stop::run(env, cmd, stdout, &mut std::io::stdout())
            })
        }
        Some(Command::Grant {
            mode: GrantMode::Sessions { build, area, count },
        }) => with_env(&build, |env| {
            grant::sessions(
                env,
                &area,
                count,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            )
        }),
        Some(Command::Accept {
            mode: AcceptMode::Config(b),
        }) => with_env(&b.build, |env| {
            accept::config(env, &mut std::io::stdout(), &mut std::io::stderr())
        }),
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

/// Loads the build and runs `f` with the real system behind it.
fn with_env(build: &str, f: impl FnOnce(&Env) -> Result<(), String>) -> Result<(), String> {
    let (cfg, paths) = commands::load(build)?;
    let meta = SystemMeta;
    let lock_dir = commands::lock_dir_for(&cfg, &meta)?;
    let notifier = commands::notifier_for(&cfg);
    f(&Env {
        cfg: &cfg,
        paths: &paths,
        meta: &meta,
        lock_dir: &lock_dir,
        notifier: notifier.as_ref(),
        now: time::OffsetDateTime::now_utc(),
    })
}
