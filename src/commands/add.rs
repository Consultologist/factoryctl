//! `factoryctl add area`, `add plan` and `add protected`: root's edits of a build's installed
//! config. Each changes one entry and no other byte, shows the change and asks, and writes only
//! while no build runs: [`add_helper`](super::add_helper) holds the run lock from before the
//! config is read until the file is written. Whatever is unclear ends with the file as it was.

use super::add_helper::{self, Answer, Ask, Held, Names};
use super::{ColorChoice, Style, plain};
use crate::config::{self, ApprovedPlan, Author, BuildConfig, Plans};
use crate::config_edit::{append_area, append_protected, set_plan};
use crate::doctor::probe::{SYSTEMCTL, not_run};
use crate::doctor::sys::{CHILD_TIMEOUT, Ran, Runner, SystemRunner, SystemUsers};
use crate::fingerprint::sha256_hex;
use crate::init::can_ask;
use crate::init::install::{
    Confirm, Edited, Installed, Target, config_rel, install_edit, load_installed_build,
    load_installed_text,
};
use crate::protected::{FIXED, Pattern, Protected};
use crate::service::{escape_controls, home::check_tool};
use crate::session::{MAX_BODY, room_for_rulings};
use crate::setup::shell::{add_line, shell_quote};
use std::cell::Cell;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

/// Ends the refusals worded here, from the helper's on: the config is as it was. Those of the name,
/// of root and of a terminal that fails do not end with it, and `init`'s checks have their own words.
const NOTHING: &str = "Nothing was changed.";

/// The most differing files `add protected` names; the rest are counted.
const DIFFER_SHOWN: usize = 50;

/// With fewer bytes than this left for the area's unread rulings, `add plan` says how many.
const ROOM_WARNED: usize = 32768;

/// What `add` takes from the command line, without clap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddCommand {
    Area {
        build: String,
        id: String,
    },
    Plan {
        build: String,
        area: String,
        path: String,
    },
    Protected {
        build: String,
        pattern: String,
    },
}

impl AddCommand {
    fn name(&self) -> &'static str {
        match self {
            AddCommand::Area { .. } => "add area",
            AddCommand::Plan { .. } => "add plan",
            AddCommand::Protected { .. } => "add protected",
        }
    }

    fn build(&self) -> &str {
        match self {
            AddCommand::Area { build, .. }
            | AddCommand::Plan { build, .. }
            | AddCommand::Protected { build, .. } => build,
        }
    }

    /// The command to copy into a shell.
    fn line(&self) -> String {
        let values: &[&str] = match self {
            AddCommand::Area { id, .. } => &[id],
            AddCommand::Plan { area, path, .. } => &[area, path],
            AddCommand::Protected { pattern, .. } => &[pattern],
        };
        add_line(self.name(), self.build(), values)
    }

    /// What the helper reads from GitHub for it.
    fn ask(&self) -> Ask {
        match self {
            AddCommand::Area { .. } => Ask::Lock,
            AddCommand::Plan { path, .. } => Ask::Plan { path: path.clone() },
            AddCommand::Protected { pattern, .. } => Ask::Protected {
                pattern: pattern.clone(),
            },
        }
    }
}

/// What the commands need of the system, so tests use stand-ins.
pub struct System<'a> {
    /// `/` and root in production.
    pub target: Target<'a>,
    /// Starts the helper: [`add_helper::start`].
    pub start: &'a dyn Fn(&BuildConfig, &Ask) -> Result<Held, String>,
    /// Runs `systemctl`.
    pub runner: &'a dyn Runner,
}

/// Refuses a name that is no build's, then anyone but root, before anything is read.
pub fn may_run(cmd: &AddCommand, uid: u32) -> Result<(), String> {
    if !config::valid_name(cmd.build()) {
        return Err(config::ConfigError::BadName {
            name: cmd.build().to_string(),
        }
        .to_string());
    }
    if uid != 0 {
        return Err(format!(
            "{} must be run as root: {}",
            cmd.name(),
            cmd.line()
        ));
    }
    Ok(())
}

/// The output. Once `replacing` is set, just before the file is replaced, a write that fails is
/// dropped: it must not make a change that was made read as a refusal.
struct Output<'a> {
    to: &'a mut dyn Write,
    replacing: &'a Cell<bool>,
}

impl Write for Output<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.to.write(buf) {
            Err(e) if e.kind() != io::ErrorKind::Interrupted && self.replacing.get() => {
                Ok(buf.len())
            }
            done => done,
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.to.flush() {
            Err(_) if self.replacing.get() => Ok(()),
            done => done,
        }
    }
}

/// A refusal by the helper, saying once that nothing was changed.
fn by_helper(why: String) -> String {
    let why = why.trim_end_matches('.');
    let why = why
        .strip_suffix(NOTHING.trim_end_matches('.'))
        .unwrap_or(why);
    format!("{}. {NOTHING}", why.trim_end_matches(['.', ' ']))
}

/// The command, once [`may_run`] allowed it. The helper, and so the run lock, is held from before
/// the config is read for the edit to the end, and dropped on every way out.
pub fn run(
    cmd: &AddCommand,
    sys: &System,
    confirm: &mut Confirm,
    out: &mut dyn Write,
) -> Result<Installed, String> {
    let (t, build) = (&sys.target, cmd.build());
    // Read without the lock: only to start the helper.
    let before = load_installed_build(t, build)?;
    let held = (sys.start)(&before, &cmd.ask()).map_err(by_helper)?;
    no_live_session(sys.runner, build)?;
    let (old, cfg) = load_installed_text(t, build)?;
    same_source(&before, &cfg)?;

    let edit = edit(cmd, &old, &cfg, &held.answer)?;
    let rel = config_rel(build);
    config::parse_build(build, &edit.text, &t.base.join(&rel))
        .map_err(|e| format!("The change would make the config invalid: {e}. {NOTHING}"))?;
    let replacing = Cell::new(false);
    let out = &mut Output {
        to: out,
        replacing: &replacing,
    };
    for line in &edit.shown {
        say(out, line)?;
    }
    let edited = Edited {
        old: &old,
        still: &|| {
            held.still_held()?;
            replacing.set(true);
            Ok(())
        },
    };
    let result = install_edit(t, &rel, &edit.text, &edited, confirm, out)?;
    if result == Installed::Written {
        for line in next(cmd, &cfg) {
            say(out, &line)?;
        }
    }
    Ok(result)
}

/// Writes one line, any control character in it escaped.
fn say(out: &mut dyn Write, line: &str) -> Result<(), String> {
    writeln!(out, "{}", escape_controls(line))
        .map_err(|e| format!("Cannot write to the terminal: {e}."))
}

/// Refuses while a session unit of the build is live, or when `systemctl` cannot say. A driver is
/// told by the run lock; this finds a session that outlived its driver.
fn no_live_session(runner: &dyn Runner, build: &str) -> Result<(), String> {
    let units = format!("factoryctl-session-{build}@*.service");
    let argv = [
        SYSTEMCTL,
        "list-units",
        "--state=active,activating,deactivating,reloading",
        "--no-legend",
        "--plain",
        &units,
    ];
    let cannot = |why: &str| {
        format!(
            "Whether a session of build {build} runs cannot be told: {}. {NOTHING}",
            escape_controls(why.trim())
        )
    };
    let ran = runner.run(&argv).map_err(|e| cannot(&e))?;
    if ran.code != Some(0) {
        let code = ran
            .code
            .map_or("was killed".to_string(), |c| format!("exited {c}"));
        return Err(cannot(&format!(
            "systemctl list-units {code}: {}",
            ran.stderr.trim()
        )));
    }
    let Some(unit) = ran.stdout.lines().find(|l| !l.trim().is_empty()) else {
        return Ok(());
    };
    let unit = unit.split_whitespace().next().unwrap_or_default();
    Err(format!(
        "A session of build {build} runs, or doctor's check of one ({}), and a config changes only \
         while no build runs: wait for it to end, then try again. {NOTHING}",
        escape_controls(unit)
    ))
}

/// What the helper was started from, and read GitHub by, is what the config still says.
fn same_source(before: &BuildConfig, now: &BuildConfig) -> Result<(), String> {
    for (key, a, b) in [
        ("accounts.driver", &before.driver_user, &now.driver_user),
        ("build.repository", &before.repository, &now.repository),
        ("build.base_branch", &before.base_branch, &now.base_branch),
        (
            "the integration branch",
            &before.integration_branch,
            &now.integration_branch,
        ),
    ] {
        if a != b {
            return Err(format!(
                "The config changed while this started ({key} was {a}, now {b}): run this again. \
                 {NOTHING}"
            ));
        }
    }
    Ok(())
}

/// The new text, and what is said above the diff.
struct Edit {
    text: String,
    shown: Vec<String>,
}

fn edit(cmd: &AddCommand, old: &str, cfg: &BuildConfig, answer: &Answer) -> Result<Edit, String> {
    let refused = |why: String| format!("{why}. {NOTHING}");
    match (cmd, answer) {
        (AddCommand::Area { id, .. }, Answer::Locked) => Ok(Edit {
            text: append_area(old, id).map_err(refused)?,
            shown: Vec::new(),
        }),
        (AddCommand::Plan { area, path, .. }, Answer::Plan { commit, text }) => {
            edit_plan(old, cfg, area, path, commit, text).map_err(refused)
        }
        (
            AddCommand::Protected { pattern, .. },
            Answer::Protected {
                differ,
                not_compared,
                names,
            },
        ) => edit_protected(old, cfg, pattern, differ, not_compared.as_deref(), *names)
            .map_err(refused),
        _ => Err(refused(
            "The helper answered another question than the one asked".to_string(),
        )),
    }
}

/// The plan's entry. The hash is worked out here, from the text the helper read: the pin is the
/// content, so the same file with the same content keeps its entry, whatever the newest commit is.
/// A plan the driver could not send is refused, and one that leaves little for rulings says so (#91).
fn edit_plan(
    old: &str,
    cfg: &BuildConfig,
    area: &str,
    path: &str,
    commit: &str,
    plan: &str,
) -> Result<Edit, String> {
    let Plans::ByOwner { approved, .. } = &cfg.areas.plans else {
        return Err(
            "areas.plans_by is \"session\": each area's session writes its own plan, so the \
             config holds none"
                .to_string(),
        );
    };
    if !cfg.areas.ids.iter().any(|i| i == area) {
        return Err(format!(
            "\"{area}\" is not one of areas.ids. Add the area first: sudo factoryctl add area {} \
             {}",
            cfg.name,
            shell_quote(area)
        ));
    }
    let base = &cfg.base_branch;
    let room = room_for_rulings(&cfg.name, area, path, plan).map_err(|too_long| {
        format!("{path} on {base} cannot be sent to a session: {too_long}. Make the plan shorter")
    })?;
    let room = (room < ROOM_WARNED).then(|| {
        format!(
            "This plan leaves {room} of the {MAX_BODY} bytes a session request takes for the \
             area's unread rulings. If they need more, the run stops for you."
        )
    });
    let new = ApprovedPlan {
        path: path.to_string(),
        sha256: sha256_hex(plan.as_bytes()),
        commit: Some(commit.to_string()),
    };
    let was = approved.get(area);
    if was.is_some_and(|was| was.path == new.path && was.sha256 == new.sha256) {
        let mut shown = vec![format!(
            "{path} on {base} is the plan area {area} already has (SHA-256 {}).",
            new.sha256
        )];
        shown.extend(room);
        return Ok(Edit {
            text: old.to_string(),
            shown,
        });
    }
    let (text, _) = set_plan(old, area, &new)?;
    let mut shown = vec![match was {
        Some(_) => format!("Area {area}'s plan is replaced:"),
        None => format!("Area {area}'s plan:"),
    }];
    if let Some(was) = was {
        shown.push(format!("  old: {}, SHA-256 {}", was.path, was.sha256));
    }
    shown.push(format!("  new: {path}, SHA-256 {}", new.sha256));
    shown.extend(room);
    Ok(Edit { text, shown })
}

/// The pattern's entry, unless the build already protects everything it matches, or it names a
/// folder without the `/` that would make it protect what is in it.
fn edit_protected(
    old: &str,
    cfg: &BuildConfig,
    pattern: &str,
    differ: &[String],
    not_compared: Option<&str>,
    names: Names,
) -> Result<Edit, String> {
    let parsed = Pattern::parse(pattern)?;
    // A folder written without its `/` names a file of that name only, so what would protect the
    // folder is the pattern with its `/` (#90).
    let folder = names == Names::Folder && !parsed.dir;
    let asked = if folder {
        Pattern::parse(&format!("{pattern}/"))?
    } else {
        parsed.clone()
    };
    if let Some(by) = Protected::for_build(cfg)?.covering(&asked) {
        let plan_of = match &cfg.areas.plans {
            Plans::ByOwner { approved, .. } => {
                approved.iter().find(|(_, plan)| plan.path == by.text)
            }
            Plans::BySession => None,
        };
        let whose = if FIXED.contains(&by.text.as_str()) {
            "the fixed set every build has".to_string()
        } else if by.text == cfg.runbook {
            "the build's runbook".to_string()
        } else if let Some((area, _)) = plan_of {
            format!("area {area}'s approved plan")
        } else {
            "[protected] extra".to_string()
        };
        // Whether it is a folder was not read, and a pattern without its `/` covers no folder.
        let unsure = if names == Names::Unread && !parsed.dir && !by.dir {
            " if it is a file; whether it is a folder could not be checked, and a folder is \
             protected only when it is written with a / at its end"
        } else {
            ""
        };
        return Err(format!(
            "\"{pattern}\" is already protected by \"{}\" ({whose}){unsure}",
            by.text
        ));
    }
    if folder {
        let folder = AddCommand::Protected {
            build: cfg.name.clone(),
            pattern: format!("{pattern}/"),
        };
        return Err(format!(
            "\"{pattern}\" is a folder: write \"{pattern}/\". Run: {}",
            folder.line()
        ));
    }
    let (base, integration) = (&cfg.base_branch, &cfg.integration_branch);
    let mut shown = Vec::new();
    if let Some(why) = not_compared {
        shown.push(format!(
            "{base} and {integration} could not be compared: {why}. This is information only."
        ));
        if names == Names::Unread {
            shown.push(format!(
                "Whether \"{pattern}\" names a folder, or matches any file, could not be checked \
                 either: a folder is protected only when it is written with a / at its end."
            ));
        }
    } else if names == Names::Nothing {
        // A folder that comes later is protected only by a pattern with its `/` (#90).
        let later = if parsed.dir {
            "It protects the folder if it comes later.".to_string()
        } else {
            format!(
                "It protects a file of that name if one comes later; a folder must be written \
                 with a / at its end ({pattern}/)."
            )
        };
        shown.push(format!(
            "\"{pattern}\" matches no file on {base} or on {integration} (or {integration} does not \
             exist yet): check its spelling. {later}"
        ));
    } else if differ.is_empty() {
        shown.push(format!(
            "No file it matches differs between {base} and {integration} (or {integration} does \
             not exist yet)."
        ));
    } else {
        shown.push(format!(
            "Files it matches that differ between {base} and {integration}:"
        ));
        shown.extend(differ.iter().take(DIFFER_SHOWN).map(|f| format!("  {f}")));
        if let Some(more) = differ.len().checked_sub(DIFFER_SHOWN).filter(|n| *n > 0) {
            shown.push(format!("  and {more} more"));
        }
        shown.push(format!(
            "This is expected for a path frozen on {integration}; otherwise bring the branches \
             into line first."
        ));
    }
    Ok(Edit {
        text: append_protected(old, pattern)?,
        shown,
    })
}

/// What is left to do by hand once the file is written.
fn next(cmd: &AddCommand, cfg: &BuildConfig) -> Vec<String> {
    let (build, base) = (&cfg.name, &cfg.base_branch);
    match cmd {
        AddCommand::Area { id, .. } => {
            let mut lines = vec![format!("Next, for area {id}:")];
            if cfg.areas.issues_by == Author::Owner {
                lines.push(format!(
                    "  - file its issue in {}, titled \"{} <subject>\", with the label {}",
                    cfg.repository,
                    cfg.areas.issue_title_prefix.replace("{area}", id),
                    cfg.labels.area
                ));
            }
            if matches!(cfg.areas.plans, Plans::ByOwner { .. }) {
                lines.push(format!(
                    "  - merge its plan into {base}, then: sudo factoryctl add plan {build} {id} \
                     <path>"
                ));
            }
            lines.push(format!(
                "  - add its entry to the runbook, {}, on {base}",
                cfg.runbook
            ));
            lines
        }
        AddCommand::Plan { area, .. } => vec![format!(
            "Next: if area {area}'s plan changes on {base}, run this again, so that the config \
             holds its new hash."
        )],
        AddCommand::Protected { pattern, .. } => vec![format!(
            "From now on sessions may not change what \"{pattern}\" matches: change it on {base} \
             yourself."
        )],
    }
}

/// [`SystemRunner`], for a program that is root's all the way up and no script: root runs no
/// other.
struct CheckedRunner(SystemRunner);

impl Runner for CheckedRunner {
    fn run(&self, argv: &[&str]) -> Result<Ran, String> {
        let program = argv.first().copied().unwrap_or_default();
        check_tool(Path::new(program)).map_err(|why| not_run(program, &why))?;
        self.0.run(argv)
    }
}

/// The entry point of `factoryctl add …`.
pub fn add_main(cmd: AddCommand, choice: ColorChoice) -> ExitCode {
    let red = Style::for_stderr(choice);
    let fail = |msg: String| {
        eprintln!("{} {}", red.red("factoryctl: error:"), plain(&msg));
        ExitCode::from(1)
    };
    if let Err(e) = may_run(&cmd, nix::unistd::getuid().as_raw()) {
        return fail(e);
    }
    let sys = System {
        target: Target {
            base: Path::new("/"),
            owner: 0,
        },
        start: &|cfg, ask| add_helper::start(cfg, ask, &SystemUsers),
        runner: &CheckedRunner(SystemRunner {
            timeout: CHILD_TIMEOUT,
        }),
    };
    let stdin = std::io::stdin();
    let is_terminal = can_ask(stdin.is_terminal(), std::io::stdout().is_terminal());
    let mut input = stdin.lock();
    let mut confirm = if is_terminal {
        Confirm::Ask(&mut input)
    } else {
        Confirm::NoTerminal
    };
    match run(&cmd, &sys, &mut confirm, &mut std::io::stdout()) {
        Ok(Installed::Declined) => ExitCode::from(1),
        Ok(Installed::Written | Installed::Unchanged) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}
