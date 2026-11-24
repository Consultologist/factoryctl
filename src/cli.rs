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
    /// The version of factoryctl, and the Claude Code version it was tested with
    Version {
        /// The same fields as a JSON object, with the config and event formats
        #[arg(long)]
        json: bool,
    },
}
