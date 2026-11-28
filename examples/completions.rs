use clap_complete::Shell;
use std::path::PathBuf;

fn main() -> std::io::Result<()> {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: completions <dir>");
        std::process::exit(2);
    };
    std::fs::create_dir_all(&dir)?;
    for (shell, name) in [
        (Shell::Bash, "factoryctl.bash"),
        (Shell::Zsh, "_factoryctl"),
        (Shell::Fish, "factoryctl.fish"),
    ] {
        let mut file = std::fs::File::create(dir.join(name))?;
        clap_complete::generate(
            shell,
            &mut factoryctl::cli::public_command(),
            "factoryctl",
            &mut file,
        );
    }
    Ok(())
}
