//! The POSIX message queue probe of the container test (`run.sh`, row X4), installed root-owned
//! at `/usr/local/bin/mq-probe`. `mq-probe create <name>` makes a queue and leaves it;
//! `mq-probe exists <name>` opens it without creating it. Each prints one word: `created`,
//! `exists`, `absent` (ENOENT), or `error <errno>`; exit 0 either way.

use nix::mqueue::{MQ_OFlag, MqAttr, mq_close, mq_open};
use nix::sys::stat::Mode;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (Some(what), Some(name)) = (args.first(), args.get(1)) else {
        println!("usage: mq-probe create|exists <name>");
        std::process::exit(2);
    };
    let (flags, ok) = match what.as_str() {
        "create" => (MQ_OFlag::O_CREAT | MQ_OFlag::O_EXCL | MQ_OFlag::O_RDWR, "created"),
        "exists" => (MQ_OFlag::O_RDONLY, "exists"),
        _ => {
            println!("usage: mq-probe create|exists <name>");
            std::process::exit(2);
        }
    };
    // An attribute set, always: without one nix calls mq_open(3) with no mode and no
    // attributes, which O_CREAT then reads as garbage (EINVAL).
    let attr = MqAttr::new(0, 4, 64, 0);
    match mq_open(
        name.as_str(),
        flags,
        Mode::from_bits_truncate(0o600),
        Some(&attr),
    ) {
        Ok(q) => {
            let _ = mq_close(q);
            println!("{ok}");
        }
        Err(nix::errno::Errno::ENOENT) => println!("absent"),
        Err(e) => println!("error {e}"),
    }
}
