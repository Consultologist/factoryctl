//! `cargo run --example mangen -- <dir>` writes the man pages into `<dir>`.

mod pages;

fn main() -> std::io::Result<()> {
    let Some(dir) = std::env::args_os().nth(1) else {
        eprintln!("usage: mangen <dir>");
        std::process::exit(2);
    };
    for path in pages::write_pages(std::path::Path::new(&dir))? {
        println!("{}", path.display());
    }
    Ok(())
}
