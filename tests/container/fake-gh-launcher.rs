//! The container test's /usr/bin/gh: a compiled program (a session's tool check refuses a
//! script) that runs GitHub's stand-in script with its own arguments.
use std::os::unix::process::CommandExt;

fn main() {
    let err = std::process::Command::new("/bin/sh")
        .arg("/usr/local/lib/fake-gh/gh.sh")
        .args(std::env::args_os().skip(1))
        .exec();
    eprintln!("fake gh: cannot run the stand-in: {err}");
    std::process::exit(127);
}
