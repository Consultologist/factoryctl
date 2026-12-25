//! SIGTERM and SIGINT, and the driver's watch (docs/04, `stop abort`).
//!
//! The handler only stores to a static flag (async-signal-safe). It is installed without
//! `SA_RESTART`, so a blocking read on the session socket returns `EINTR` and the driver looks at
//! its watch at once; the socket's read timeout bounds the wait otherwise.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

use crate::session::Interrupt;
use crate::state::{StatePaths, Stop, StopMode, read_stop};

static RECEIVED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: nix::libc::c_int) {
    RECEIVED.store(true, Ordering::SeqCst);
}

/// Installs the handler for SIGTERM and SIGINT: from then on they end the run through the
/// watch instead of killing the driver.
pub fn install() -> Result<(), String> {
    let action = SigAction::new(
        SigHandler::Handler(on_signal),
        SaFlags::empty(),
        SigSet::empty(),
    );
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        #[allow(unsafe_code)]
        unsafe { sigaction(signal, &action) }
            .map_err(|e| format!("cannot install the {signal} handler: {e}"))?;
    }
    Ok(())
}

/// Whether SIGTERM or SIGINT has been received since [`install`].
pub fn received() -> bool {
    RECEIVED.load(Ordering::SeqCst)
}

/// The driver's watch over `paths`' stop file and the signals: `Some(Signal)` once a signal
/// was received, else `Some(Abort)` while the stop file says `abort`, else `None`. A stop file
/// that cannot be read is no interrupt for that call; the problem is printed once while it lasts
/// (the loop's next read of the stop file stops the run for the owner, as it always does).
pub struct Watch<'a> {
    paths: &'a StatePaths,
    warned: Cell<bool>,
}

impl<'a> Watch<'a> {
    pub fn new(paths: &'a StatePaths) -> Self {
        Watch {
            paths,
            warned: Cell::new(false),
        }
    }

    pub fn check(&self) -> Option<Interrupt> {
        if received() {
            return Some(Interrupt::Signal);
        }
        let read = read_stop(self.paths);
        if read.is_ok() {
            // Printed again if it fails again later.
            self.warned.set(false);
        }
        match read {
            Ok(Some(Stop {
                mode: StopMode::Abort,
                ..
            })) => Some(Interrupt::Abort),
            Ok(_) => None,
            Err(e) => {
                if !self.warned.replace(true) {
                    eprintln!("factoryctl: watching the stop file: {e}");
                }
                None
            }
        }
    }
}
