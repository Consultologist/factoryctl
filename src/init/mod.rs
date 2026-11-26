//! `factoryctl init …`: the subcommands that write a build's files. Root only (R1); every file
//! goes through [`install`].

pub mod ask;
pub mod credentials;
pub mod install;
pub mod settings;
pub mod units;

use crate::commands::{ColorChoice, Style};
use crate::config::{self, HomeLookup};
use install::{Confirm, Installed, Target, install_file, read_input, read_installed};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// What `init` takes from the command line, without clap.
pub enum InitCommand {
    ConfigFile { build: String, file: PathBuf },
    ConfigAsk { build: String },
    Units { build: String },
    Credentials { build: String },
    Settings,
}

/// `init config file <build> <file>`: check the file with the loader `run` uses, then install it
/// as `<base>/etc/factoryctl/builds/<build>.toml`. Never reads a credential.
pub fn config_file(
    t: &Target,
    homes: &dyn HomeLookup,
    build: &str,
    file: &Path,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    if !config::valid_name(build) {
        return Err(config::ConfigError::BadName {
            name: build.to_string(),
        }
        .to_string());
    }
    let rel = Path::new("etc/factoryctl/builds").join(format!("{build}.toml"));
    let text = read_input(file)?;
    config::parse_build(build, &text, file, homes).map_err(|e| {
        format!("{e}. Correct the file, then run this again; nothing was installed.")
    })?;
    finish_config(t, homes, build, &rel, &text, confirm, out)
}

/// The shared end of `init config …`: note an installed config that does not load, install the
/// text, and name the next step (R4).
fn finish_config(
    t: &Target,
    homes: &dyn HomeLookup,
    build: &str,
    rel: &Path,
    text: &str,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    let note = match read_installed(t, rel)? {
        Some(old) => config::parse_build(build, &old, &t.base.join(rel), homes)
            .err()
            .map(|e| {
                format!("The installed config is not valid ({e}); it is shown below as it is.")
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
    homes: &dyn HomeLookup,
    build: &str,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    if !config::valid_name(build) {
        return Err(config::ConfigError::BadName {
            name: build.to_string(),
        }
        .to_string());
    }
    let rel = Path::new("etc/factoryctl/builds").join(format!("{build}.toml"));
    let answers = ask::ask(build, homes, input, out)?;
    let text = ask::render(build, &answers);
    config::parse_build(build, &text, &t.base.join(&rel), homes).map_err(|e| {
        format!(
            "The answers do not make a valid config: {e}. Run this again; nothing was installed."
        )
    })?;
    finish_config(t, homes, build, &rel, &text, &mut Confirm::Ask(input), out)
}

/// `init credentials <build>`: load the installed config, then [`credentials::init_credentials`].
pub fn init_credentials_installed(
    t: &Target,
    homes: &dyn HomeLookup,
    build: &str,
    out: &mut dyn Write,
) -> Result<(), String> {
    let dir = t.base.join("etc/factoryctl/builds");
    let cfg = config::load_build(&dir, build, homes).map_err(|e| {
        format!(
            "Cannot load the config of {build}: {e}. Install it first: sudo factoryctl init \
             config file|ask {build}."
        )
    })?;
    credentials::init_credentials(t, &cfg, out)
}

/// What the subcommand writes, named in the refusal for anyone but root (R1).
fn writes(cmd: &InitCommand) -> String {
    match cmd {
        InitCommand::ConfigFile { build, .. } | InitCommand::ConfigAsk { build } => {
            format!("/etc/factoryctl/builds/{build}.toml")
        }
        InitCommand::Credentials { build } => {
            format!("{}/{build}", crate::config::CREDENTIALS_ROOT)
        }
        InitCommand::Settings => crate::doctor::probe::MANAGED_SETTINGS.to_string(),
        InitCommand::Units { build } => format!(
            "/etc/systemd/system/{} and {}",
            crate::doctor::probe::socket_unit(build),
            crate::doctor::probe::service_unit(build)
        ),
    }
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
        | InitCommand::Credentials { build } => Some(build.clone()),
        InitCommand::Settings => None,
    };
    if let Some(build) = build
        && !config::valid_name(&build)
    {
        return fail(config::ConfigError::BadName { name: build }.to_string());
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
    let is_terminal = stdin.is_terminal();
    let mut input = stdin.lock();
    let result = match cmd {
        InitCommand::ConfigFile { build, file } => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            config_file(
                &t,
                &config::SystemHomes,
                &build,
                &file,
                &mut confirm,
                &mut std::io::stdout(),
            )
        }
        InitCommand::ConfigAsk { build } => {
            if !is_terminal {
                return fail(
                    "init config ask needs a terminal; use init config file for scripts.".into(),
                );
            }
            config_ask(
                &t,
                &config::SystemHomes,
                &build,
                &mut input,
                &mut std::io::stdout(),
            )
        }
        InitCommand::Credentials { build } => {
            return match init_credentials_installed(
                &t,
                &config::SystemHomes,
                &build,
                &mut std::io::stdout(),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        InitCommand::Settings => {
            let mut confirm = if is_terminal {
                Confirm::Ask(&mut input)
            } else {
                Confirm::NoTerminal
            };
            return match settings::init_settings(
                &t,
                &t.base.join("etc/factoryctl/builds"),
                &config::SystemHomes,
                &mut confirm,
                &mut std::io::stdout(),
            ) {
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
                &config::SystemHomes,
                &crate::doctor::sys::SystemUsers,
                &build,
                &mut confirm,
                &mut std::io::stdout(),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
    };
    match result {
        Ok(Installed::Declined) => ExitCode::from(1),
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}
