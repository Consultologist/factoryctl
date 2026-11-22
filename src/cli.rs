use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "factoryctl", disable_version_flag = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// The Claude Code PreToolUse hook (run by Claude Code, not people)
    Guard,
    /// The version
    Version,
}
