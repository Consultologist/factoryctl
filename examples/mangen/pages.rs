//! Writes the man pages: shared by `main.rs` and `tests/man.rs`, so the library needs no
//! `clap_mangen`.

use clap_mangen::Man;
use std::io;
use std::path::{Path, PathBuf};

/// Writes `factoryctl.1`, then `factoryctl-<sub>.1` and `factoryctl-<sub>-<mode>.1` for every
/// non-hidden command, and returns the paths. The top page gets `man::extra_sections()`.
pub fn write_pages(dir: &Path) -> io::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut cmd = factoryctl::cli::command()
        .version(env!("CARGO_PKG_VERSION"))
        .propagate_version(true)
        .disable_help_subcommand(true);
    cmd.build();
    let mut written = Vec::new();
    write_tree(&cmd, true, dir, &mut written)?;
    Ok(written)
}

fn write_tree(
    cmd: &clap::Command,
    top: bool,
    dir: &Path,
    written: &mut Vec<PathBuf>,
) -> io::Result<()> {
    let man = Man::new(cmd.clone());
    let path = dir.join(man.get_filename());
    let mut out = Vec::new();
    man.render_title(&mut out)?;
    man.render_name_section(&mut out)?;
    man.render_synopsis_section(&mut out)?;
    man.render_description_section(&mut out)?;
    man.render_options_section(&mut out)?;
    man.render_subcommands_section(&mut out)?;
    if top {
        out.extend_from_slice(factoryctl::man::extra_sections().as_bytes());
    }
    man.render_version_section(&mut out)?;
    std::fs::write(&path, out)?;
    written.push(path);
    for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
        write_tree(sub, false, dir, written)?;
    }
    Ok(())
}
