//! One table of symbolic links judged by their text (0.3.0, #101, R2): run through the gate's check
//! of the links a pull request adds (`tests/gate_links.rs`) and through the worktree's tamper check
//! of a link to nothing (`tests/tamper.rs`), so the two cannot disagree. The rows where the gate is
//! stricter on purpose are listed apart, each with why.

use factoryctl::config::BuildConfig;
use factoryctl::github::Method;
use factoryctl::github::fake::FakeGh;
use factoryctl::tamper::git_blob_sha;
use serde_json::{Value, json};

/// How a row is judged.
pub enum Judged {
    /// Both stop, for this reason; `{root}` stands for the root's name (`repository` for the gate,
    /// `worktree` for the tamper check).
    Stops(&'static str),
    /// Both let it through.
    Passes,
    /// The gate stops, for this reason, and the worktree lets it through: why the gate is
    /// stricter.
    GateOnly(&'static str, &'static str),
    /// Both stop, the gate first for its own reason (the first), the worktree for the second (`{root}`
    /// as in [`Judged::Stops`]): why the gate is stricter.
    GateFirst(&'static str, &'static str, &'static str),
}

/// A link at `path` whose text is `target`, with the other links `also` beside it. In a worktree
/// every target leads to nothing, so the tamper check judges it by its text alone.
pub struct Row {
    pub name: &'static str,
    pub path: &'static str,
    pub target: &'static str,
    pub also: &'static [(&'static str, &'static str)],
    pub judged: Judged,
}

impl Row {
    /// Why the gate stops, if it does.
    pub fn gate(&self) -> Option<String> {
        match self.judged {
            Judged::Stops(why) => Some(why.replace("{root}", "repository")),
            Judged::GateOnly(why, _) | Judged::GateFirst(why, _, _) => Some(why.to_string()),
            Judged::Passes => None,
        }
    }

    /// Why the worktree's tamper check stops, if it does.
    pub fn worktree(&self) -> Option<String> {
        match self.judged {
            Judged::Stops(why) | Judged::GateFirst(_, why, _) => {
                Some(why.replace("{root}", "worktree"))
            }
            Judged::GateOnly(..) | Judged::Passes => None,
        }
    }
}

/// The gate's reason for a `..` after a named part (R11).
pub const DOWN_AND_UP: &str =
    "`..` after a named part: on disk it climbs from wherever that part leads";

/// Every row. The fixture's protected paths: `CLAUDE.md`, `AGENTS.md` and `.claude` at any depth,
/// `.github/`, and the runbook under `docs/customizable-workflow/package-format-v31/`.
pub fn rows() -> Vec<Row> {
    let row = |name, path, target, judged| Row {
        name,
        path,
        target,
        also: &[],
        judged,
    };
    vec![
        // Judged alike.
        row(
            "into the .git folder",
            "x",
            ".git/gone",
            Judged::Stops("it leads into a .git directory"),
        ),
        row(
            "into the .git folder, from a folder",
            "docs/x",
            "../.git/hooks/gone",
            Judged::Stops("it leads into a .git directory"),
        ),
        row(
            "into a .git folder lower down",
            "x",
            "src/.git/gone",
            Judged::Stops("it leads into a .git directory"),
        ),
        row(
            "into node_modules",
            "x",
            "node_modules/gone",
            Judged::Stops(
                "it leads into node_modules/gone, among installed packages, which are not compared",
            ),
        ),
        row(
            "into site-packages, from a folder",
            "lib/x",
            "../src/site-packages/a",
            Judged::Stops(
                "it leads into src/site-packages/a, among installed packages, which are not \
                 compared",
            ),
        ),
        row(
            "to a protected file",
            "lib/x",
            "../AGENTS.md",
            Judged::Stops("it leads to the protected path AGENTS.md"),
        ),
        row(
            "to a path protected at any depth",
            "x",
            "src/.claude",
            Judged::Stops("it leads to the protected path src/.claude"),
        ),
        row(
            "to a folder holding a protected path",
            "x",
            "docs/customizable-workflow",
            Judged::Stops(
                "it leads to a folder holding the protected path docs/customizable-workflow/\
                 package-format-v31/BUILD-RUNBOOK.md",
            ),
        ),
        row(
            "to the root itself",
            "x",
            ".",
            Judged::Stops("it leads to the {root} itself"),
        ),
        row("inside", "x", "src/gone", Judged::Passes),
        row(
            "inside, from a folder",
            "docs/x",
            "../src/gone",
            Judged::Passes,
        ),
        row("inside, with dots", "x", "./src/./gone", Judged::Passes),
        row("under a file", "x", "src/main.rs/gone", Judged::Passes),
        row(
            "up two folders, then inside",
            "a/b/l",
            "../../src/x",
            Judged::Passes,
        ),
        // The gate is stricter on purpose: it sees only the text, never the disk where a session
        // runs (R2).
        row(
            "absolute",
            "x",
            "/gone/home",
            Judged::GateOnly(
                "its target is absolute",
                "#101: an absolute target leads out of the project, and the gate cannot see what \
                 is there on the server; the worktree passes a link to nothing outside it",
            ),
        ),
        row(
            "absolute, under /usr",
            "x",
            "/usr/gone/python3",
            Judged::GateOnly(
                "its target is absolute",
                "#101: every absolute target stops at the gate, /usr and /opt too",
            ),
        ),
        row(
            "above the root",
            "x",
            "../gone",
            Judged::GateOnly(
                "it leads above the repository's root",
                "#101: the worktree passes a link to nothing outside it",
            ),
        ),
        row(
            "above the root and back",
            "x",
            "../m39-area-07/src/gone",
            Judged::GateOnly(
                "it leads above the repository's root",
                "the gate does not know the folder's name on the server",
            ),
        ),
        row(
            "above the root, from two folders down",
            "a/b/l",
            "../../../x",
            Judged::GateOnly(
                "it leads above the repository's root",
                "#101: the worktree passes a link to nothing outside it",
            ),
        ),
        row(
            "back up after a name",
            "l",
            "a/../b",
            Judged::GateOnly(
                DOWN_AND_UP,
                "R11: on disk `..` climbs from wherever `a` leads, which a later pull request can \
                 change; the worktree resolves it where it lies",
            ),
        ),
        row(
            "to a folder holding a protected path, back up after a name",
            "x",
            "docs/customizable-workflow/gone/..",
            Judged::GateFirst(
                DOWN_AND_UP,
                "it leads to a folder holding the protected path docs/customizable-workflow/\
                 package-format-v31/BUILD-RUNBOOK.md",
                "R11",
            ),
        ),
        row(
            "to the root itself, back up after a name",
            "x",
            "gone/..",
            Judged::GateFirst(DOWN_AND_UP, "it leads to the {root} itself", "R11"),
        ),
        Row {
            name: "through another link",
            path: "x",
            target: "y/gone",
            also: &[("y", "src")],
            judged: Judged::GateOnly(
                "it leads through the symbolic link y, which the gate does not follow",
                "R2: the gate cannot follow a link on disk; the worktree follows y into src",
            ),
        },
    ]
}

/// The tree entry of a link at `path` to `target`.
pub fn link(path: &str, target: &[u8]) -> Value {
    json!({"path": path, "mode": "120000", "type": "blob", "sha": git_blob_sha(target)})
}

/// The base branch's newest commit in these scripts.
pub const BASE_HEAD: &str = "ba5eba11ba5eba11ba5eba11ba5eba11ba5eba11";

/// The base branch is at [`BASE_HEAD`], whose tree holds `entries`.
pub fn base_branch(gh: &mut FakeGh, cfg: &BuildConfig, entries: Vec<Value>) {
    let r = format!("repos/{}", cfg.repository);
    gh.on(
        Method::Get,
        &format!("{r}/branches/{}", cfg.base_branch),
        Ok(json!({"name": cfg.base_branch, "commit": {"sha": BASE_HEAD, "commit": {"tree": {"sha": "tree-base-branch"}}}})),
    );
    gh.on(
        Method::Get,
        &format!("{r}/git/trees/tree-base-branch?recursive=1"),
        Ok(json!({"truncated": false, "tree": entries})),
    );
}
