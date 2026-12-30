use crate::commands::ColorChoice;
use clap::{Parser, Subcommand, ValueEnum};

#[derive(Clone, Copy, ValueEnum)]
pub enum Color {
    Auto,
    Always,
    Never,
}

impl From<Color> for ColorChoice {
    fn from(c: Color) -> ColorChoice {
        match c {
            Color::Auto => ColorChoice::Auto,
            Color::Always => ColorChoice::Always,
            Color::Never => ColorChoice::Never,
        }
    }
}

#[derive(Parser)]
#[command(
    name = "factoryctl",
    about = "Run an unattended agent build on a GitHub repository, area by area, stopping for the owner when the work needs them",
    after_help = "Run by systemd and Claude Code, not by people: `factoryctl session` (the session service's wrapper) and `factoryctl guard` (the Claude Code hook).\n\nWho may run a command is in its own help: `factoryctl <command> --help`.",
    disable_version_flag = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// Colour only when writing to a terminal (auto), always, or never; a non-empty NO_COLOR turns
    /// auto off
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "auto",
        value_name = "WHEN"
    )]
    pub color: Color,
    /// Print the version line, the same as `factoryctl version` (anyone may run it)
    #[arg(short = 'V', long)]
    pub version: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// The Claude Code PreToolUse hook: Claude Code runs it as the build user, not people
    #[command(hide = true)]
    Guard,
    /// Run the build's areas, in this terminal or as a background service; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Run {
        #[command(subcommand)]
        mode: RunMode,
    },
    /// Ask a running driver to stop, at the point the mode names; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Stop {
        #[command(subcommand)]
        mode: StopMode,
    },
    /// Give an area more sessions than max_sessions allows; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Grant {
        #[command(subcommand)]
        mode: GrantMode,
    },
    /// Copy the build user's home template for the owner to edit; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Stage {
        #[command(subcommand)]
        mode: StageMode,
    },
    /// Accept a change the build stopped for, so the next session may use it; run as the driver user (claude-version is off in this release)
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Accept {
        #[command(subcommand)]
        mode: AcceptMode,
    },
    /// Delete old session logs by hand, after listing them and asking; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Delete {
        #[command(subcommand)]
        what: DeleteWhat,
    },
    /// Show the driver's events as text; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Log {
        #[command(subcommand)]
        mode: LogMode,
    },
    /// Follow what the sessions say and do; run as the driver user
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Watch {
        #[command(subcommand)]
        mode: WatchMode,
    },
    /// Print the driver's events as JSON lines, the current run so far and then each new one; run as the driver user
    Events(BuildArg),
    /// List the configured builds and whether each is running; anyone may run it
    List {
        /// Print one JSON object per build
        #[arg(long)]
        json: bool,
    },
    /// Show the driver's state and each area, read from GitHub; run as the driver user (the GitHub part needs only gh)
    Status {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// Print the same data as a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Show the owner's comments on each area's issue and whether a session has read them; run as the driver user (it needs only gh)
    Rulings {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// Show only this area
        area: Option<String>,
    },
    /// Check everything the build depends on; run with sudo for the full check, or as the driver user for its part
    Doctor {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        #[arg(long, hide = true)]
        after_root: bool,
    },
    /// Show what is installed and where: the tools, the config, the managed settings and a build's names; anyone may run it
    Info {
        /// The build, for its checkout, branches, socket and service names
        build: Option<String>,
        /// Print the same facts as a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Print the one-time server setup steps for the admin to run, with a build's values filled in; it runs nothing and anyone may run it
    Setup {
        /// The build; without it the steps print with placeholders
        build: Option<String>,
    },
    /// Print a runbook skeleton for a build, to complete and commit; it runs nothing and anyone may run it
    Runbook {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
    },
    /// Write factoryctl's own files: a build's config, accounts, session units, credential folders and the guard's managed settings; run as root (sudo)
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Init {
        #[command(subcommand)]
        cmd: InitCommand,
    },
    /// Add an area, an area's plan or a protected path to a build's config, after showing the change and asking; run as root
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Add {
        #[command(subcommand)]
        mode: AddMode,
    },
    /// The child `add` starts as the driver user: it holds the run lock and reads GitHub
    #[command(hide = true)]
    AddHelper {
        build: String,
        #[command(subcommand)]
        ask: HelperAsk,
    },
    /// Print factoryctl's version and the Claude Code version it was tested with; anyone may run it
    Version {
        /// Print the same fields as a JSON object, with the config and event formats
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum InitCommand {
    /// Install a build's config; run as root
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Config {
        #[command(subcommand)]
        mode: ConfigMode,
    },
    /// Install the build's session socket and service units; enable the socket afterwards (run as root)
    Units(BuildArg),
    /// Make the accounts the build's config declares and set them up; run as root
    Accounts(BuildArg),
    /// Make the build's credential folders and list the files still missing; it never writes a token (run as root)
    Credentials(BuildArg),
    /// Clone the build's repositories as the build user with their deploy keys, and give the driver user read access; run as root, at a terminal
    Checkouts(BuildArg),
    /// Write the build's own Claude Code managed settings, which its sessions alone see, after showing the change and asking; sessions started afterwards use them (run as root)
    Settings(BuildArg),
    /// Write factoryctl's own settings, /etc/factoryctl/factoryctl.toml, and its journal's, /etc/systemd/journald@factoryctl.conf, asking for each value and showing each file before writing it (run as root, at a terminal)
    Tool,
}

#[derive(Subcommand)]
pub enum ConfigMode {
    /// Install a build's config from a finished file, asking before it replaces one; run as root
    File {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The finished config file to install
        file: std::path::PathBuf,
    },
    /// Ask questions at a terminal, then install the config built from the answers, asking before it replaces one; run as root
    Ask {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
    },
}

#[derive(Subcommand)]
pub enum AddMode {
    /// Add an area at the end of the build's areas, asking first and only while no build runs; it prints what is left to do for the area (run as root)
    Area {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The new area's id
        id: String,
    },
    /// Pin an area's plan, read from the base branch on GitHub, by its SHA-256, or replace the one it has, asking first and only while no build runs (run as root)
    Plan {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The area, one of the build's
        area: String,
        /// The plan's file on the base branch, relative to the repository's root
        path: String,
    },
    /// Add a path sessions may not change, asking first and only while no build runs; it names the matching files that differ between the base and integration branches (run as root)
    Protected {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The path, relative to the repository's root: a file, a folder ending in /, or either at any depth after **/
        pattern: String,
    },
}

/// What `add` asks its helper for.
#[derive(Subcommand)]
pub enum HelperAsk {
    /// Only hold the run lock
    Lock,
    /// Read a plan on the base branch
    Plan { path: String },
    /// Compare the files a pattern matches on the base and integration branches
    Protected { pattern: String },
}

/// The build's name, as in `/etc/factoryctl/builds/<build>.toml`.
#[derive(clap::Args)]
pub struct BuildArg {
    /// The build: its config file's name in /etc/factoryctl/builds, without .toml
    pub build: String,
}

/// `stop session` and `stop area`: the build, and the area to wait for (0.4.0, #114).
#[derive(clap::Args)]
pub struct StopAfterArgs {
    /// The build: its config file's name in /etc/factoryctl/builds, without .toml
    pub build: String,
    /// Wait for this area instead of the running one: `area` stops once it is built, before the next area starts; `session` stops after its next session ends (or a wait in it). Refused for an area not in `ids`, one already built, or one before the area running now
    #[arg(long, value_name = "AREA")]
    pub after: Option<String>,
}

#[derive(Subcommand)]
pub enum StopMode {
    /// Stop when the running session ends, before the next session or gate pass; takes effect at the session's end (run as the driver user; asks first when no driver is running)
    Session(StopAfterArgs),
    /// Stop once the current area is merged or blocks, before the next area starts; takes effect at the area's end (run as the driver user; asks first when no driver is running)
    Area(StopAfterArgs),
    /// End the running session now, then stop, losing only the task in progress; takes effect at once (run as the driver user; asks first when no driver is running)
    Abort(BuildArg),
    /// Withdraw a pending stop; takes effect at once (run as the driver user)
    Clear(BuildArg),
    /// Show the pending stop and whether a driver is running (run as the driver user)
    Status(BuildArg),
}

#[derive(Subcommand)]
pub enum GrantMode {
    /// Give an area more sessions beyond max_sessions; the grant is recorded at once, so run the build again to use it (run as the driver user)
    Sessions {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The area
        area: String,
        /// How many more sessions to give (at least 1)
        #[arg(long)]
        count: u32,
    },
    /// Give an area more hours of waiting on usage limits, outages and sign-in retries beyond limit_wait_hours; recorded at once, so run the build again to use it (run as the driver user)
    Wait {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The area
        area: String,
        /// How many more hours to give (1 to 720)
        #[arg(long)]
        hours: u32,
    },
}

#[derive(Subcommand)]
pub enum StageMode {
    /// Copy the template of the build user's configuration into the state folder's home-next for editing (with no template yet, write the files of the build's config there, with placeholders to fill); nothing is accepted until `accept config` (run as the driver user)
    Config(BuildArg),
}

#[derive(Subcommand)]
pub enum AcceptMode {
    /// Accept a change to the build user's Claude Code or git configuration, the staged copy (home-next) if there is one, else the template as it is; takes effect at the next session (run as the driver user, at a terminal when a staged copy exists)
    Config(BuildArg),
    /// Not available in this release: only the Claude Code versions this factoryctl was tested with run, so it refuses and writes nothing; anyone may run it
    ClaudeVersion(BuildArg),
    /// Accept a change to your comments on an area's issue that someone else made (an edit, a deletion, a replaced issue), which stopped the run; if you did not expect the change, do not accept it: look at what the session did and put the comment right first (run as the driver user, at a terminal, with no driver running)
    Comments {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The area whose issue changed
        area: String,
    },
    /// Accept the plan that replaced an area's approved plan after its sessions began, which stopped the run (stop_on_plan_change = true); it shows both plans' SHA-256, and if you did not replace the plan, do not accept it (run as the driver user, at a terminal, with no driver running)
    Plan {
        /// The build: its config file's name in /etc/factoryctl/builds, without .toml
        build: String,
        /// The area whose plan was replaced
        area: String,
    },
}

#[derive(Subcommand)]
pub enum DeleteWhat {
    /// Delete session logs the build no longer needs: never driver.log, nor the logs of an area in the config that is not built (run as the driver user)
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Logs {
        #[command(subcommand)]
        mode: DeleteLogsMode,
    },
}

#[derive(Subcommand)]
pub enum DeleteLogsMode {
    /// Delete at once the session logs of the areas no longer in the build's config, after listing them and asking (run as the driver user, at a terminal, with no driver running)
    Unlisted(BuildArg),
    /// Delete those, and the session logs the limits in /etc/factoryctl/factoryctl.toml delete now, after listing them and asking; it reads GitHub for which areas are built (run as the driver user, at a terminal, with no driver running)
    Unneeded(BuildArg),
}

#[derive(clap::Args)]
pub struct LogArgs {
    /// The build: its config file's name in /etc/factoryctl/builds, without .toml
    pub build: String,
    /// How many of the last events to print first
    #[arg(long, default_value_t = 20)]
    pub lines: usize,
}

#[derive(Subcommand)]
pub enum LogMode {
    /// Print the last events, then exit (run as the driver user)
    Show(LogArgs),
    /// Print the last events, then each new one until interrupted; the build keeps running (run as the driver user)
    Follow(LogArgs),
}

#[derive(clap::Args)]
pub struct WatchArgs {
    /// The build: its config file's name in /etc/factoryctl/builds, without .toml
    pub build: String,
    /// Follow only this area's session logs
    pub area: Option<String>,
}

#[derive(Subcommand)]
pub enum WatchMode {
    /// Print each assistant message's text and one line per tool call, until interrupted (run as the driver user)
    Text(WatchArgs),
    /// Print the session log's lines as they are, until interrupted (run as the driver user)
    Raw(WatchArgs),
}

#[derive(clap::Args)]
pub struct RunArgs {
    /// The build: its config file's name in /etc/factoryctl/builds, without .toml
    pub build: String,
    /// Start at this area (default: the first area not yet built)
    #[arg(long, value_name = "AREA")]
    pub from: Option<String>,
}

#[derive(Subcommand)]
pub enum RunMode {
    /// Check, then start the driver as the driver user's systemd service and return; the build runs at once (run as the driver user)
    Background(RunArgs),
    /// Check, then run the driver in this terminal, printing its events until it ends; the build runs at once (run as the driver user)
    Foreground(RunArgs),
}

/// The whole command tree, for the man pages and the completions.
pub fn command() -> clap::Command {
    <Cli as clap::CommandFactory>::command()
}

/// The command tree without the hidden commands (`guard` and `add-helper`; `session` has no clap
/// definition at all, it is run by systemd from `main`), for the shell completions: clap_complete
/// writes hidden subcommands too, and the completions must not offer a command that is not run by
/// hand. `clap` has no way to remove a subcommand, so the top command is rebuilt from the visible
/// ones.
pub fn public_command() -> clap::Command {
    let full = command();
    let mut out = clap::Command::new("factoryctl")
        .disable_version_flag(true)
        .args(full.get_arguments().cloned())
        .subcommands(full.get_subcommands().filter(|s| !s.is_hide_set()).cloned());
    if let Some(about) = full.get_about() {
        out = out.about(about.clone());
    }
    out
}
