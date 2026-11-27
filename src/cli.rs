use clap::{Parser, Subcommand, ValueEnum};
use factoryctl::commands::ColorChoice;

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
    disable_version_flag = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// Colour only when writing to a terminal (auto), always, or never; a non-empty NO_COLOR
    /// turns auto off
    #[arg(
        long,
        global = true,
        value_enum,
        default_value = "auto",
        value_name = "WHEN"
    )]
    pub color: Color,
    /// Print the version line (the same as `factoryctl version`)
    #[arg(short = 'V', long)]
    pub version: bool,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// The Claude Code PreToolUse hook (run by Claude Code, not people)
    #[command(hide = true)]
    Guard,
    /// Run the build's areas: in this terminal, or as a background service
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Run {
        #[command(subcommand)]
        mode: RunMode,
    },
    /// Ask a running driver to stop, at a point the mode names
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Stop {
        #[command(subcommand)]
        mode: StopMode,
    },
    /// Give an area more sessions
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Grant {
        #[command(subcommand)]
        mode: GrantMode,
    },
    /// Copy a build's template, for the owner to edit and accept
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Stage {
        #[command(subcommand)]
        mode: StageMode,
    },
    /// Accept a change the build stopped for
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Accept {
        #[command(subcommand)]
        mode: AcceptMode,
    },
    /// Show the driver's events as text
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Log {
        #[command(subcommand)]
        mode: LogMode,
    },
    /// Follow what the sessions say and do
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Watch {
        #[command(subcommand)]
        mode: WatchMode,
    },
    /// The driver's events as JSON lines: the current run so far, then each new one
    Events(BuildArg),
    /// The configured builds, and whether each is running
    List {
        /// One object per build
        #[arg(long)]
        json: bool,
    },
    /// The driver's state and each area, read from GitHub
    Status {
        /// The build
        build: String,
        /// The same data as a JSON object
        #[arg(long)]
        json: bool,
    },
    /// The owner's comments on each area's issue, and whether a session has read them
    Rulings {
        /// The build
        build: String,
        /// Only this area
        area: Option<String>,
    },
    /// Check everything the build depends on: fully with sudo, the driver user's part without
    Doctor {
        /// The build
        build: String,
        #[arg(long, hide = true)]
        after_root: bool,
    },
    /// What is installed and where: the tools, the config, the managed settings, a build's names
    Info {
        /// The build, for its checkout, branches, socket and service names
        build: Option<String>,
        /// The same facts as a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Print the one-time setup steps, with a build's values filled in; runs nothing
    Setup {
        /// The build; without it the steps print with placeholders
        build: Option<String>,
    },
    /// Print a runbook skeleton for a build, to complete and commit; runs nothing
    Runbook {
        /// The build
        build: String,
    },
    /// Write factoryctl's own files: a build's config, session units, credential folders, and the
    /// guard's managed settings (root only)
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Init {
        #[command(subcommand)]
        cmd: InitCommand,
    },
    /// The version of factoryctl, and the Claude Code version it was tested with
    Version {
        /// The same fields as a JSON object, with the config and event formats
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
pub enum InitCommand {
    /// Install a build's config
    #[command(subcommand_required = true, arg_required_else_help = true)]
    Config {
        #[command(subcommand)]
        mode: ConfigMode,
    },
    /// Install a build's session socket and service
    Units(BuildArg),
    /// Make the accounts the build's config declares, and set them up
    Accounts(BuildArg),
    /// Make a build's credentials folders (never writes a token)
    Credentials(BuildArg),
    /// Write the guard's entries into Claude Code's managed settings
    Settings,
}

#[derive(Subcommand)]
pub enum ConfigMode {
    /// Install a build's config from a finished file
    File {
        /// The build
        build: String,
        /// The finished config file
        file: std::path::PathBuf,
    },
    /// Answer questions, and install the config built from the answers (needs a terminal)
    Ask {
        /// The build
        build: String,
    },
}

/// The build's name, as in `/etc/factoryctl/builds/<build>.toml`.
#[derive(clap::Args)]
pub struct BuildArg {
    /// The build
    pub build: String,
}

#[derive(Subcommand)]
pub enum StopMode {
    /// Stop when the running session ends: before the next session or gate pass
    Session(BuildArg),
    /// Stop once the current area is merged (or blocks), before the next area starts
    Area(BuildArg),
    /// End the running session now, then stop: only the task in progress is lost
    Abort(BuildArg),
    /// Withdraw a pending stop
    Clear(BuildArg),
    /// Show the pending stop and whether a driver is running
    Status(BuildArg),
}

#[derive(Subcommand)]
pub enum GrantMode {
    /// Give an area more sessions beyond max_sessions
    Sessions {
        /// The build
        build: String,
        /// The area
        area: String,
        /// How many more sessions (at least 1)
        #[arg(long)]
        count: u32,
    },
}

#[derive(Subcommand)]
pub enum StageMode {
    /// Copy the template of the build user's configuration into the state folder's home-next
    Config(BuildArg),
}

#[derive(Subcommand)]
pub enum AcceptMode {
    /// Accept a change to the build user's Claude Code or git configuration, at the next session:
    /// the staged copy (home-next) if there is one, else the template as it is
    Config(BuildArg),
    /// Accept the installed Claude Code, when it is newer than the version this factoryctl was
    /// tested with, for the build (root only)
    ClaudeVersion(BuildArg),
}

#[derive(clap::Args)]
pub struct LogArgs {
    /// The build
    pub build: String,
    /// How many of the last events to start with
    #[arg(long, default_value_t = 20)]
    pub lines: usize,
}

#[derive(Subcommand)]
pub enum LogMode {
    /// The last events, then exit
    Show(LogArgs),
    /// The last events, then each new one, until interrupted
    Follow(LogArgs),
}

#[derive(clap::Args)]
pub struct WatchArgs {
    /// The build
    pub build: String,
    /// Only this area's session logs
    pub area: Option<String>,
}

#[derive(Subcommand)]
pub enum WatchMode {
    /// Each assistant message's text, and one line per tool call
    Text(WatchArgs),
    /// The session log's lines as they are
    Raw(WatchArgs),
}

#[derive(clap::Args)]
pub struct RunArgs {
    /// The build
    pub build: String,
    /// Start at this area (default: the first not yet built)
    #[arg(long, value_name = "AREA")]
    pub from: Option<String>,
}

#[derive(Subcommand)]
pub enum RunMode {
    /// Check, then start the driver as the driver user's systemd service and return
    Background(RunArgs),
    /// Run the driver in this terminal, printing its events, until it ends
    Foreground(RunArgs),
}
