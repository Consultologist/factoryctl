//! `factoryctl doctor <build>`: checks everything the build depends on. Fully as root; the
//! driver user's half alone as the driver user; anyone else is told how to run it.

pub mod report;
pub mod sys;

use crate::commands::{self, ColorChoice, Style};
use report::Report;
use std::process::ExitCode;
use sys::{SystemUsers, Users};

pub fn doctor_main(build: &str, after_root: bool, choice: ColorChoice) -> ExitCode {
    let cfg = match commands::load(build) {
        Ok((cfg, _)) => cfg,
        Err(e) => {
            eprintln!(
                "{} {e}",
                Style::for_stderr(choice).red("factoryctl: error:")
            );
            return ExitCode::from(1);
        }
    };
    let driver = &cfg.driver_user;
    let uid = nix::unistd::getuid().as_raw();
    let driver_uid = SystemUsers.user(driver).map(|u| u.uid);
    let mut stdout = std::io::stdout();
    let mut report = Report::new(&mut stdout, Style::for_stdout(choice));
    if uid == 0 {
        // The root half and the child that runs the driver half come in a later task.
    } else if driver_uid == Some(uid) {
        // The driver half's sections are called here, in order, by later tasks.
        if !after_root {
            report.finish_reminder(build);
        }
    } else {
        eprintln!(
            "{} doctor runs as the driver user {driver} (sudo -u {driver} factoryctl doctor \
             {build}), or fully as root (sudo factoryctl doctor {build}).",
            Style::for_stderr(choice).red("factoryctl: error:")
        );
        return ExitCode::from(1);
    }
    if report.failed() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
