//! SIGTERM and SIGINT, caught by the driver's handler: alone in this test binary, since the
//! flag it sets is the process's.

use factoryctl::driver::signals::{self, Watch};
use factoryctl::session::Interrupt;
use factoryctl::state::StatePaths;
use nix::sys::signal::{Signal, raise};

mod common;

#[test]
fn signals_are_caught_and_watched() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = common::fixture_build(tmp.path());
    let paths = StatePaths::for_build(&cfg);
    paths.ensure().unwrap();
    let watch = Watch::new(&paths);
    assert!(!signals::received());
    assert_eq!(watch.check(), None);

    signals::install().unwrap();
    // Caught: the process lives on, and the watch reports it.
    raise(Signal::SIGTERM).unwrap();
    assert!(signals::received());
    assert_eq!(watch.check(), Some(Interrupt::Signal));
    raise(Signal::SIGINT).unwrap();
    assert_eq!(watch.check(), Some(Interrupt::Signal));
}
