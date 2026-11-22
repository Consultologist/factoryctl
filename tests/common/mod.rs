#![allow(dead_code)]

use factoryctl::config::{BuildConfig, HomeLookup, load_build};
use std::fs;
use std::path::{Path, PathBuf};

/// Homes under a temporary folder: `<tmp>/home/<user>`.
pub struct TestHomes(pub PathBuf);

impl HomeLookup for TestHomes {
    fn home(&self, user: &str) -> Option<PathBuf> {
        match user {
            "builder" | "driver" => Some(self.0.join("home").join(user)),
            _ => None,
        }
    }
}

pub const FIXTURE: &str = include_str!("../fixtures/m39.toml");

/// The M39 fixture, loaded with the homes under `tmp` (nothing is created).
pub fn fixture_build(tmp: &Path) -> BuildConfig {
    let dir = tmp.join("etc");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("m39.toml"), FIXTURE).unwrap();
    load_build(&dir, "m39", &TestHomes(tmp.to_path_buf())).unwrap()
}
