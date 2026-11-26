//! `factoryctl init …`: the subcommands that write a build's files. Root only (R1); every file
//! goes through [`install`].

pub mod install;

use crate::commands::{ColorChoice, Style};
use crate::config::{self, HomeLookup};
use install::{Confirm, Installed, Target, install_file, read_input, read_installed};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// What `init` takes from the command line, without clap.
pub enum InitCommand {
    ConfigFile { build: String, file: PathBuf },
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
    let note = match read_installed(t, &rel)? {
        Some(old) => config::parse_build(build, &old, &t.base.join(&rel), homes)
            .err()
            .map(|e| {
                format!("The installed config is not valid ({e}); it is shown below as it is.")
            }),
        None => None,
    };
    let result = install_file(t, &rel, &text, note.as_deref(), confirm, out)?;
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

/// The entry point of `factoryctl init …`. The build name is checked first (it reads nothing),
/// then R1: only root.
pub fn init_main(cmd: InitCommand, choice: ColorChoice) -> ExitCode {
    let red = Style::for_stderr(choice);
    let fail = |msg: String| {
        eprintln!("{} {msg}", red.red("factoryctl: error:"));
        ExitCode::from(1)
    };
    let InitCommand::ConfigFile { build, file } = cmd;
    if !config::valid_name(&build) {
        return fail(
            config::ConfigError::BadName {
                name: build.clone(),
            }
            .to_string(),
        );
    }
    if !nix::unistd::getuid().is_root() {
        return fail(format!(
            "init writes /etc/factoryctl/builds/{build}.toml, which is root's: run it with sudo."
        ));
    }
    let t = Target {
        base: Path::new("/"),
        owner: 0,
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut confirm = if stdin.is_terminal() {
        Confirm::Ask(&mut input)
    } else {
        Confirm::NoTerminal
    };
    match config_file(
        &t,
        &config::SystemHomes,
        &build,
        &file,
        &mut confirm,
        &mut std::io::stdout(),
    ) {
        Ok(Installed::Declined) => ExitCode::from(1),
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}
