//! `factoryctl init …`: the subcommands that write a build's files. Root only (R1); every file
//! goes through [`install`].

pub mod accounts;
pub mod ask;
pub mod credentials;
pub mod install;
pub mod journal;
pub mod settings;
pub mod tool;
pub mod units;

use crate::commands::{ColorChoice, Style};
use crate::config;
use install::{Confirm, Installed, Target, install_file, read_input, read_installed};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// What `init` takes from the command line, without clap.
pub enum InitCommand {
    ConfigFile { build: String, file: PathBuf },
    ConfigAsk { build: String },
    Units { build: String },
    Accounts { build: String },
    Credentials { build: String },
    Settings { build: String },
    // `init tool` (0.3.0, #94): the tool's own config and its journal's settings; no build.
    Tool,
}

/// `init config file <build> <file>`: check the file with the loader `run` uses, then install it
/// as `<base>/etc/factoryctl/builds/<build>.toml`. Never reads a credential.
pub fn config_file(
    t: &Target,
    build: &str,
    file: &Path,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    install::refuse_other_builds(t, build, "Nothing was installed.")?;
    let rel = Path::new("etc/factoryctl/builds").join(format!("{build}.toml"));
    let text = read_input(file)?;
    config::parse_build(build, &text, file).map_err(|e| {
        format!("{e}. Correct the file, then run this again; nothing was installed.")
    })?;
    finish_config(t, build, &rel, &text, confirm, out)
}

/// The shared end of `init config …`: note an installed config that does not load, or is of an
/// older format, install the text, and name the next step (R4).
fn finish_config(
    t: &Target,
    build: &str,
    rel: &Path,
    text: &str,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    let note = match read_installed(t, rel)? {
        Some(old) => config::parse_build(build, &old, &t.base.join(rel))
            .err()
            .map(|e| match config::old_format(&old) {
                // The steps to convert it by hand are no help here.
                Some(format) => {
                    format!("The installed config is format {format}; it is replaced by this one.")
                }
                None => {
                    format!("The installed config is not valid ({e}); it is shown below as it is.")
                }
            }),
        None => None,
    };
    let result = install_file(t, rel, text, note.as_deref(), confirm, out)?;
    if result != Installed::Declined {
        writeln!(
            out,
            "Next: factoryctl setup {build} prints the steps that remain; then sudo factoryctl \
             doctor {build} checks them."
        )
        .map_err(|e| format!("Cannot write to the terminal: {e}."))?;
    }
    Ok(result)
}

/// `init config ask <build>`: the questions, the text built from the answers, checked with the
/// loader `run` uses, then installed. `input` answers the questions and the `[y/N]` alike.
pub fn config_ask(
    t: &Target,
    build: &str,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    // Before the first question: the admin is stopped at the mistake, not after answering.
    install::refuse_other_builds(t, build, "Nothing was asked or installed.")?;
    let rel = Path::new("etc/factoryctl/builds").join(format!("{build}.toml"));
    let answers = ask::ask(build, input, out)?;
    let text = ask::render(build, &answers);
    config::parse_build(build, &text, &t.base.join(&rel)).map_err(|e| {
        format!(
            "The answers do not make a valid config: {e}. Run this again; nothing was installed."
        )
    })?;
    finish_config(t, build, &rel, &text, &mut Confirm::Ask(input), out)
}

/// `init credentials <build>`: load the installed config, then [`credentials::init_credentials`].
pub fn init_credentials_installed(
    t: &Target,
    build: &str,
    users: &dyn crate::doctor::sys::Users,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let cfg = install::load_installed_build(t, build)?;
    credentials::init_credentials(t, &cfg, users, confirm, out)
}

/// `init accounts <build>`: load the installed config (no account is read), then
/// [`accounts::init_accounts`] on the real system.
pub fn init_accounts_installed(
    t: &Target,
    build: &str,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<(), String> {
    let cfg = install::load_installed_build(t, build)?;
    // Every other config, for the account rule across configs (E3). None while one build per
    // server holds (`load_installed_build` refused them), but read, so the rule keeps holding
    // when several builds return.
    let dir = t.base.join("etc/factoryctl/builds");
    let others = config::other_configs(&dir, build)
        .map_err(|e| e.to_string())?
        .iter()
        .filter_map(|f| f.file_stem().and_then(|s| s.to_str()).map(str::to_string))
        .map(|name| config::load_build(&dir, &name))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{e}. Nothing was changed."))?;
    accounts::init_accounts(&accounts::SystemAccounts, &cfg, &others, confirm, out)
}

/// What the subcommand writes, named in the refusal for anyone but root (R1).
fn writes(cmd: &InitCommand) -> String {
    match cmd {
        InitCommand::ConfigFile { build, .. } | InitCommand::ConfigAsk { build } => {
            format!("/etc/factoryctl/builds/{build}.toml")
        }
        InitCommand::Accounts { .. } => {
            "the accounts, the factoryctl-drivers group, lingering and /etc/cron.deny and \
             /etc/at.deny"
                .to_string()
        }
        InitCommand::Credentials { build } => {
            format!("{}/{build}", crate::config::CREDENTIALS_ROOT)
        }
        InitCommand::Settings { build } => format!(
            "{}/{build}/{}",
            crate::session_settings::SETTINGS_ROOT,
            crate::session_settings::SETTINGS_FILE
        ),
        InitCommand::Units { build } => format!(
            "/etc/systemd/system/{} and {}",
            crate::doctor::probe::socket_unit(build),
            crate::doctor::probe::service_unit(build)
        ),
        InitCommand::Tool => tool::writes(),
    }
}

/// Questions are asked only when the admin can see them and answer: standard input and standard
/// output both terminals. With either redirected the command behaves as without a terminal.
pub fn can_ask(stdin_is_terminal: bool, stdout_is_terminal: bool) -> bool {
    stdin_is_terminal && stdout_is_terminal
}

/// The entry point of `factoryctl init …`. The build name is checked first (it reads nothing),
/// then R1: only root.
pub fn init_main(cmd: InitCommand, choice: ColorChoice) -> ExitCode {
    let red = Style::for_stderr(choice);
    let fail = |msg: String| {
        eprintln!("{} {msg}", red.red("factoryctl: error:"));
        ExitCode::from(1)
    };
    let build = match &cmd {
        InitCommand::ConfigFile { build, .. }
        | InitCommand::ConfigAsk { build }
        | InitCommand::Units { build }
        | InitCommand::Accounts { build }
        | InitCommand::Credentials { build }
        | InitCommand::Settings { build } => Some(build.clone()),
        InitCommand::Tool => None,
    };
    if let Some(build) = build
        && !config::valid_name(&build)
    {
        return fail(config::ConfigError::BadName { name: build }.to_string());
    }
    if matches!(cmd, InitCommand::Tool) {
        let stdin = std::io::stdin();
        let is_terminal = can_ask(stdin.is_terminal(), std::io::stdout().is_terminal());
        if let Err(e) = tool::may_run(nix::unistd::getuid().is_root(), is_terminal) {
            return fail(e);
        }
        let t = Target {
            base: Path::new("/"),
            owner: 0,
        };
        let runner = crate::doctor::sys::SystemRunner {
            timeout: crate::doctor::sys::CHILD_TIMEOUT,
        };
        return match tool::init_tool(&t, &runner, &mut stdin.lock(), &mut std::io::stdout()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        };
    }
    if !nix::unistd::getuid().is_root() {
        return fail(format!(
            "init writes {}, which is root's: run it with sudo.",
            writes(&cmd)
        ));
    }
    let t = Target {
        base: Path::new("/"),
        owner: 0,
    };
    let stdin = std::io::stdin();
    // Ask only when the admin can see the questions: standard input and output both terminals.
    let is_terminal = can_ask(stdin.is_terminal(), std::io::stdout().is_terminal());
    let mut input = stdin.lock();
    let result = match cmd {
        InitCommand::ConfigFile { build, file } => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            config_file(&t, &build, &file, &mut confirm, &mut std::io::stdout())
        }
        InitCommand::ConfigAsk { build } => {
            if !is_terminal {
                return fail(
                    "init config ask needs a terminal (standard input and output both); use init config \
                     file for scripts."
                        .into(),
                );
            }
            config_ask(&t, &build, &mut input, &mut std::io::stdout())
        }
        InitCommand::Credentials { build } => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            return match init_credentials_installed(
                &t,
                &build,
                &crate::doctor::sys::SystemUsers,
                &mut confirm,
                &mut std::io::stdout(),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        InitCommand::Accounts { build } => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            return match init_accounts_installed(&t, &build, &mut confirm, &mut std::io::stdout()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        InitCommand::Settings { build } => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            return match settings::init_settings(&t, &build, &mut confirm, &mut std::io::stdout()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        InitCommand::Units { build } => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            return match units::init_units_installed(
                &t,
                &crate::doctor::sys::SystemUsers,
                &build,
                &mut confirm,
                &mut std::io::stdout(),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        // Handled above, before the root check every build's command shares.
        InitCommand::Tool => return ExitCode::from(1),
    };
    match result {
        Ok(Installed::Declined) => ExitCode::from(1),
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::can_ask;

    #[test]
    fn ask_only_when_both_are_terminals() {
        assert!(can_ask(true, true));
        assert!(!can_ask(true, false));
        assert!(!can_ask(false, true));
        assert!(!can_ask(false, false));
    }
}
