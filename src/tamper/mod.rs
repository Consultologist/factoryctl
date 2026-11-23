//! The tamper check (docs/06-safety.md, layer 6): a checkout's protected files against GitHub.

mod tree;

pub use tree::{Entry, branch_tree};
