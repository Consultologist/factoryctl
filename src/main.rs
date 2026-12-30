#![deny(unsafe_code)]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::unreachable,
    clippy::unimplemented,
    clippy::todo
)]
use clap::{CommandFactory, Parser};
use factoryctl::cli::{
    AcceptMode, AddMode, Cli, Command, ConfigMode, DeleteLogsMode, DeleteWhat, GrantMode,
    HelperAsk, InitCommand, LogMode, RunMode, StageMode, StopMode, WatchMode,
};
use factoryctl::commands::{
    self, Env, Style, accept, add, add_helper, grant, list, log, rulings, run, stage, status, stop,
    stop::StopCmd, watch,
};
use factoryctl::doctor::sys::BoundedGh;
use factoryctl::driver::SystemMeta;
use factoryctl::gate::run::SystemClock;
use std::io::IsTerminal;
use std::process::ExitCode;

fn main() -> ExitCode {
    // The guard's command line never reaches clap: clap's --help and --version exit 0, which
    // Claude Code takes as an allow, and a panic while parsing would exit 101 (also an allow).
    // Its one argument is its build, as the managed hook names it (0.4.0, choice 1).
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "guard") {
        return factoryctl::guard::guard_entry(&args.collect::<Vec<_>>());
    }
    // Nor does the session service's: its root step's exit 0 lets the session start, and its
    // first line must be a control line, so `--help` or a parse error must never answer it. This
    // is the only way in: clap has no `session`, so a command line that reaches clap with it
    // (`factoryctl --color never session …`) is a usage error, exit 2.
    let mut args = std::env::args_os().skip(1);
    if args.next().is_some_and(|a| a == "session") {
        return session_main(args.collect());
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
        // Unreachable in practice: a guard command line is handled above, before clap. Refused:
        // no build was named.
        Some(Command::Guard) => return factoryctl::guard::guard_entry(&[]),
        Some(Command::Add { mode }) => {
            let cmd = match mode {
                AddMode::Area { build, id } => add::AddCommand::Area { build, id },
                AddMode::Plan { build, area, path } => add::AddCommand::Plan { build, area, path },
                AddMode::Protected { build, pattern } => {
                    add::AddCommand::Protected { build, pattern }
                }
            };
            return add::add_main(cmd, choice);
        }
        Some(Command::AddHelper { build, ask }) => {
            let ask = match ask {
                HelperAsk::Lock => add_helper::Ask::Lock,
                HelperAsk::Plan { path } => add_helper::Ask::Plan { path },
                HelperAsk::Protected { pattern } => add_helper::Ask::Protected { pattern },
            };
            return add_helper::helper_main(&build, &ask);
        }
        Some(Command::Version { json }) => {
            commands::version::run(json, &mut std::io::stdout()).map_err(|e| e.to_string())
        }
        Some(Command::Info { build, json }) => {
            let runner = factoryctl::doctor::sys::SystemRunner {
                timeout: factoryctl::doctor::sys::CHILD_TIMEOUT,
            };
            let sys = factoryctl::doctor::sys::Sys {
                root: std::path::Path::new("/"),
                owner: 0,
                users: &factoryctl::doctor::sys::SystemUsers,
                runner: &runner,
                env: &commands::run::real_env,
                now: time::OffsetDateTime::now_utc(),
                uid: nix::unistd::getuid().as_raw(),
            };
            commands::info::run(&sys, build.as_deref(), json, &mut std::io::stdout())
        }
        Some(Command::Setup { build }) => return factoryctl::setup::setup_main(build),
        Some(Command::Runbook { build }) => return factoryctl::runbook::runbook_main(build),
        Some(Command::Doctor { build, after_root }) => {
            return factoryctl::doctor::doctor_main(&build, after_root, choice);
        }
        Some(Command::Init {
            cmd:
                InitCommand::Config {
                    mode: ConfigMode::File { build, file },
                },
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::ConfigFile { build, file },
                choice,
            );
        }
        Some(Command::Init {
            cmd:
                InitCommand::Config {
                    mode: ConfigMode::Ask { build },
                },
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::ConfigAsk { build },
                choice,
            );
        }
        Some(Command::Init {
            cmd: InitCommand::Units(a),
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::Units { build: a.build },
                choice,
            );
        }
        Some(Command::Init {
            cmd: InitCommand::Accounts(a),
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::Accounts { build: a.build },
                choice,
            );
        }
        Some(Command::Init {
            cmd: InitCommand::Credentials(a),
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::Credentials { build: a.build },
                choice,
            );
        }
        Some(Command::Init {
            cmd: InitCommand::Checkouts(a),
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::Checkouts { build: a.build },
                choice,
            );
        }
        Some(Command::Init {
            cmd: InitCommand::Settings(a),
        }) => {
            return factoryctl::init::init_main(
                factoryctl::init::InitCommand::Settings { build: a.build },
                choice,
            );
        }
        Some(Command::Init {
            cmd: InitCommand::Tool,
        }) => {
            return factoryctl::init::init_main(factoryctl::init::InitCommand::Tool, choice);
        }
        Some(Command::Run { mode }) => {
            // The driver's own exit codes (3, 4, 5) and the usage error (2) are not 1.
            let code = match mode {
                RunMode::Foreground(a) => run::foreground(&a.build, a.from.as_deref()),
                RunMode::Background(a) => run::background(&a.build, a.from.as_deref()),
            };
            return ExitCode::from(code);
        }
        Some(Command::Stop { mode }) => {
            let (cmd, build, after) = match mode {
                StopMode::Session(b) => (StopCmd::Session, b.build, b.after),
                StopMode::Area(b) => (StopCmd::Area, b.build, b.after),
                StopMode::Abort(b) => (StopCmd::Abort, b.build, None),
                StopMode::Clear(b) => (StopCmd::Clear, b.build, None),
                StopMode::Status(b) => (StopCmd::Status, b.build, None),
            };
            with_env(&build, |env| {
                let stdin = std::io::stdin();
                let mut input = stdin.lock();
                let confirm = if stdin.is_terminal() {
                    accept::Confirm::Ask(&mut input)
                } else {
                    accept::Confirm::NoTerminal
                };
                stop::run(
                    env,
                    &BoundedGh::new(),
                    cmd,
                    after.as_deref(),
                    confirm,
                    stdout,
                    &mut std::io::stdout(),
                )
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
        Some(Command::Grant {
            mode: GrantMode::Wait { build, area, hours },
        }) => with_env(&build, |env| {
            grant::wait(
                env,
                &area,
                hours,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            )
        }),
        Some(Command::Stage {
            mode: StageMode::Config(b),
        }) => with_env(&b.build, |env| {
            stage::config(
                env,
                &env.cfg.template_dir(),
                &factoryctl::github::meta::fetch_meta,
                &mut std::io::stdout(),
            )
        }),
        Some(Command::Accept {
            mode: AcceptMode::ClaudeVersion(b),
        }) => commands::accept_version::run(&b.build),
        Some(Command::Accept {
            mode: AcceptMode::Comments { build, area },
        }) => with_env(&build, |env| {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let confirm = if stdin.is_terminal() {
                accept::Confirm::Ask(&mut input)
            } else {
                accept::Confirm::NoTerminal
            };
            commands::accept_comments::run(
                env,
                &BoundedGh::new(),
                &area,
                confirm,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            )
        }),
        Some(Command::Accept {
            mode: AcceptMode::Plan { build, area },
        }) => with_env(&build, |env| {
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let confirm = if stdin.is_terminal() {
                accept::Confirm::Ask(&mut input)
            } else {
                accept::Confirm::NoTerminal
            };
            commands::accept_plan::run(
                env,
                &BoundedGh::new(),
                &area,
                confirm,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            )
        }),
        Some(Command::Accept {
            mode: AcceptMode::Config(b),
        }) => with_env(&b.build, |env| {
            let template = env.cfg.template_dir();
            let staging = accept::Staging {
                template: &template,
                above_stop: std::path::Path::new("/"),
                staged_owner: nix::unistd::geteuid().as_raw(),
            };
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            let confirm = if stdin.is_terminal() {
                accept::Confirm::Ask(&mut input)
            } else {
                accept::Confirm::NoTerminal
            };
            accept::config(
                env,
                &staging,
                confirm,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            )
        }),
        Some(Command::Delete {
            what: DeleteWhat::Logs { mode },
        }) => {
            let (which, build) = match mode {
                DeleteLogsMode::Unlisted(b) => (commands::delete::Which::Unlisted, b.build),
                DeleteLogsMode::Unneeded(b) => (commands::delete::Which::Unneeded, b.build),
            };
            with_env(&build, |env| {
                let stdin = std::io::stdin();
                let mut input = stdin.lock();
                let confirm = if stdin.is_terminal() {
                    accept::Confirm::Ask(&mut input)
                } else {
                    accept::Confirm::NoTerminal
                };
                commands::delete::logs(
                    env,
                    &BoundedGh::new(),
                    std::path::Path::new(factoryctl::config::tool::TOOL_CONFIG),
                    0,
                    which,
                    confirm,
                    &mut std::io::stdout(),
                    &mut std::io::stderr(),
                )
            })
        }
        Some(Command::Log { mode }) => {
            let (follow, args) = match mode {
                LogMode::Show(a) => (false, a),
                LogMode::Follow(a) => (true, a),
            };
            commands::load(&args.build).and_then(|(_, paths)| {
                let never = || false;
                let follow = follow.then_some((
                    &SystemClock as &dyn factoryctl::gate::run::Clock,
                    &never as &dyn Fn() -> bool,
                ));
                log::run(
                    &paths,
                    &commands::current_user(),
                    args.lines,
                    follow,
                    &mut std::io::stdout(),
                    &mut std::io::stderr(),
                )
            })
        }
        Some(Command::Watch { mode }) => {
            let (mode, args) = match mode {
                WatchMode::Text(a) => (watch::WatchMode::Text, a),
                WatchMode::Raw(a) => (watch::WatchMode::Raw, a),
            };
            commands::load(&args.build).and_then(|(_, paths)| {
                watch::run(
                    &paths,
                    &commands::current_user(),
                    mode,
                    std::io::stdout().is_terminal(),
                    args.area.as_deref(),
                    &SystemClock,
                    &|| false,
                    &mut std::io::stdout(),
                    &mut std::io::stderr(),
                )
            })
        }
        Some(Command::Events(b)) => commands::load(&b.build).and_then(|(_, paths)| {
            log::events(
                &paths,
                &commands::current_user(),
                &SystemClock,
                &|| false,
                &mut std::io::stdout(),
                &mut std::io::stderr(),
            )
        }),
        Some(Command::List { json }) => list::run(
            std::path::Path::new(factoryctl::guard::CONFIG_DIR),
            &|cfg| commands::lock_dir_for(cfg, &SystemMeta),
            factoryctl::state::lock::ServerLockAt::installed(),
            &commands::current_user(),
            json,
            stdout,
            &mut std::io::stdout(),
        ),
        Some(Command::Status { build, json }) => with_env(&build, |env| {
            status::run(
                env,
                &BoundedGh::new(),
                &commands::current_user(),
                json,
                stdout,
                &mut std::io::stdout(),
            )
        }),
        Some(Command::Rulings { build, area }) => {
            commands::load(&build).and_then(|(cfg, paths)| {
                // A missing driver user is shown as "cannot tell", not as an error of the command.
                let running = commands::lock_dir_for(&cfg, &SystemMeta).and_then(|dir| {
                    Env {
                        cfg: &cfg,
                        paths: &paths,
                        meta: &SystemMeta,
                        lock_dir: &dir,
                        notifier: &factoryctl::notify::NoNotify,
                        now: time::OffsetDateTime::now_utc(),
                        server_lock: factoryctl::state::lock::ServerLockAt::installed(),
                    }
                    .driver_running()
                });
                rulings::run(
                    &cfg,
                    &paths,
                    &BoundedGh::new(),
                    running,
                    &commands::current_user(),
                    area.as_deref(),
                    &mut std::io::stdout(),
                )
            })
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
        server_lock: factoryctl::state::lock::ServerLockAt::installed(),
    })
}

/// `factoryctl session …`, run by systemd, never parsed by clap: with no argument it is the
/// session wrapper; `--fingerprint` alone is the root step; `--report-exit` alone is the final
/// exit line; anything else is refused with a control line and exit 3, so no session starts.
fn session_main(args: Vec<std::ffi::OsString>) -> ExitCode {
    use std::io::Write;
    if args.is_empty() {
        return factoryctl::service::wrapper::wrapper_main();
    }
    if args.len() == 1 && args[0] == "--fingerprint" {
        return factoryctl::service::root_step::root_main();
    }
    if args.len() == 1 && args[0] == "--report-exit" {
        return factoryctl::service::exit_line::report_exit_main();
    }
    let line = factoryctl::service::control_line(
        "refused ",
        b"factoryctl session takes no argument, --fingerprint alone or --report-exit alone",
    );
    let _ = std::io::stdout().write_all(line.as_bytes());
    ExitCode::from(3)
}
