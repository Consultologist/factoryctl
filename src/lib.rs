//! factoryctl as a library: the binary, the tests and later plans use it.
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

pub mod claude_version;
pub mod cli;
pub mod commands;
pub mod config;
pub mod config_edit;
pub mod doctor;
pub mod driver;
pub mod events;
pub mod fingerprint;
pub mod gate;
pub mod github;
pub mod guard;
pub mod init;
pub mod man;
pub mod notify;
pub mod protected;
pub mod repo_checks;
pub mod runbook;
pub mod service;
pub mod session;
pub mod session_settings;
pub mod setup;
pub mod state;
pub mod tamper;
pub mod units;
pub mod user_manager;
