//! The shell-text rules: what a Bash command a session wants to run is refused
//! for. See docs/06-safety.md, "4. The guard"; the M39 guard
//! (reference/m39/guard-protected-paths.sh) is the parity baseline.
//!
//! The guard pattern-matches text, so it can be fooled; it is not the last line
//! (the session has no token that can merge, and the rulesets and the gate hold).
//! Where reading the text is uncertain, the rules refuse rather than allow.
//! Most rules (all but 1 and 12) read the command as five texts, and any of them can refuse; each
//! is shown for `git -C "my dir" 2>/dev/null push`: as written; with quotes and backslashes
//! removed (`git -C my dir 2>/dev/null push`); the careful [`Reading`], simplified, without what
//! can stand between a program and its subcommand, each word keeping its quotes and blanks
//! (`git -C "my dir" push`); the same with each word whole (`git -C my_dir push`, the blank
//! inside the word shown as `_`); and the blunt [`Reading`], simplified (`git -C my dir push`).
//! Rule 1, a redirection's target, and the check of a target for a protected path read each
//! reading's targets and each of these texts apart. The careful reading knows quotes, so it keeps
//! a quoted blank inside its word, but it can misjudge where a quote ends and so hide what
//! follows; the blunt one knows none, so it cannot. The insides of expansions are read as
//! commands too. Rule 12 reads the words of the two readings.
//!
//! Known limits. The guard is not the last line (docs/06-safety.md, layer 4): behind it stand the
//! session's token, the rulesets and, planned for 0.3.0's plan 3 (#96), GitHub's block on force
//! pushes to area branches, which have no ruleset yet. A way past the guard is closed when a
//! session could write it in ordinary work, or when the fix is a line or a list; a form that
//! needs a deliberate construction is named here and in docs/06-safety.md, "Accepted limits".
//! The older limits: globs (`rm CLAUDE.*`), a protected path named relative to a folder other
//! than the repository root (the runbook named from inside its own folder), a path reached
//! through `cd` (`cd ~ && rm .claude.json`), variables elsewhere than in a subcommand, aliases
//! defined outside the command, scripts, and GraphQL or API bodies read from a file. The newer,
//! each with a made-up example:
//! 1. arguments made by an expansion or braces (`git push --fo$(true)rce`,
//!    `git push origin HEAD:{main,x}`, `git push $'\x2d-force'`, `git push origin $'ma\x69n'`), and
//!    a protected path made by one (`CL$(true)AUDE.md`);
//! 2. a program's name made by an expansion (`$(which git) push`, `git$x push`, `az$x login`,
//!    `$'\x67it' push`);
//! 3. an unquoted expansion as an option's value that becomes more than one word
//!    (`git -C $(echo . push) --force`);
//! 4. a redirection's quoted target with a blank, before the subcommand, inside a quoted command
//!    (`bash -c "git 2>'a b' push --force"`), and there also the first three forms of 5;
//! 5. some forms after text that misleads the careful reading. That text is ordinary: a commit
//!    message or a here-document with "don't" in it, or with a stray backtick, `$(` or `${`. The
//!    forms after it are not:
//!    - a redirection's quoted target with a blank, before the subcommand
//!      (`git 2>"a b" push --force`);
//!    - an option's value with a blank and then a subcommand that is hidden too
//!      (`git -C "my dir" "push" --force`, `git -C "my dir" 2>/dev/null push --force`);
//!    - a quoted value with a blank between escaped quotes
//!      (`git -c x="a \"b c\" d" push --force`);
//!    - an expansion with blanks in a merge path that holds more than one level of others
//!      (`pulls/$(a $(b $(c) d) e)/merge`), an unpaired bracket (`pulls/$(a 'x) y')/merge`), or,
//!      for `${…}`, any other (`pulls/${a:-${b} c}/merge`);
//!    - only after a stray backtick, `$(` or `${`: an unquoted redirection to an expansion
//!      (`echo x > $(pwd)/CLAUDE.md`, `echo x > $(echo a b)/CLAUDE.md`);
//! 6. an option inside a forbidden entry (`npm --silent publish`);
//! 7. after a stray backtick in a here-document, escaped nested backticks in a redirection's
//!    target, and a `case` pattern's `)` inside `$(…)` in one;
//! 8. an expansion as the subcommand of `git subtree` after its `-P x`, which rule 12 reads as
//!    git's own `-P`, without a value (`git subtree -P x $c origin main`).
//!
//! Over-refused although harmless (docs/06-safety.md, "Accepted over-refusals"): prose or a
//! here-document naming `git`, `gh` or `factoryctl` followed by backticks or a variable; a
//! program's name as another command's argument followed by a variable; `gh … --repo o/<a
//! repository named like a program> … "$f"`; a forbidden command's name inside `<…>` in quotes or
//! alone in backticks; a protected file named inside the expansion of another target.

use super::reading::{INNER, Reading, Token, together};
use crate::config::{BuildConfig, HomeLookup};
use crate::protected::Protected;
use regex::Regex;
use std::path::PathBuf;

/// What may stand before a path named in shell text: start, `/`, whitespace, a
/// quote, `=`, `:`, the end of a `$` expansion (`}`, `)`), or a shell
/// separator, a redirection or a brace expansion. Here and in [`AFTER`], `\x01` is a
/// blank or an operator inside a word, as a [`Reading`] writes it.
const BEFORE: &str = r#"(?:^|[/\s"'=:}){;&|(<>`,\x01])"#;
/// What may follow a path named in shell text: end, `/`, whitespace, a quote, a
/// shell separator, a redirection, or the end of a brace expansion.
const AFTER: &str = r#"(?:$|[/\s"';|&)<>`},\x01])"#;
/// An expansion in a path (`$(…)`, `${…}`, `$[…]` or backticks), its blanks and slashes included:
/// as a [`Reading`] writes it inside a word, and as written, up to its first closing
/// bracket, or with one more pair of round brackets in it (`$(gh pr view $(a) --json b)`).
const EXPANSION: &str = r"\$\x01\S*\x01|\$\([^)]*\)|\$\((?:[^()]|\([^()]*\))*\)|\$\{[^}]*\}|\$\{\S*\}|\$\[[^\]]*\]|\$\[\S*\]|`[^`]*`";
/// [`OPTS`], a macro so that [`GIT`] can hold it too. An option and its value are each a run of
/// quoted text, escaped characters and anything that is not a blank, a quote that nothing closes
/// included.
macro_rules! opts {
    () => {
        r#"(?:\s+-(?:"[^"]*"|'[^']*'|\\.|\S)+(?:\s+(?:"[^"]*"|'[^']*'|\\.|[^\s-])(?:"[^"]*"|'[^']*'|\\.|\S)*)?)*\s+"#
    };
}
/// Options before a subcommand: `-C dir`, `-C "my dir"/a`, `-c k="a b"`, `--no-pager`, `-R o/r`,
/// `--color never`.
const OPTS: &str = opts!();
/// A long option of a git command (`--git-dir`, `--work-tree`).
const GIT_OPT: &str = r"\bgit\b[^;&|\n]*\s--";
/// `git`, then any global options, then the subcommand.
const GIT: &str = concat!(r"\bgit", opts!());
/// [`OPTS`] backwards, character by character.
const OPTS_BACKWARDS: &str = r#"\s+(?:(?:(?:"[^"]*"|'[^']*'|.\\|\S)*(?:"[^"]*"|'[^']*'|.\\|[^\s-])\s+)?(?:"[^"]*"|'[^']*'|.\\|\S)+-\s+)*"#;
/// The git keys that make a command do something other than it says, in three
/// classes, each with its own reason (rule 11). Git section and key names are
/// case-insensitive.
///
/// Aliases, push settings (`push.*`, `remote.<r>.push` and `mirror`) and the
/// keys that read configuration from another file.
const ALIAS_KEYS: &str =
    r"(?i:alias\.|remote\.\S+\.(?:push|mirror)\b|push\.|include\.path\b|includeif\.)";
/// Where a push goes: `url.*`, `remote.<r>.url` and `pushurl`, and the keys that
/// pick the remote or the branch (`remote.pushDefault`, `branch.<b>.pushRemote`,
/// `branch.<b>.remote` and `merge`).
const PUSH_TARGET_KEYS: &str = r"(?i:\burl\.|remote\.\S+\.(?:url|pushurl)\b|remote\.pushdefault\b|branch\.\S+\.(?:pushremote|remote|merge)\b)";
/// `safe.bareRepository` (the server sets it to `explicit`, docs/07): it lets
/// git use another git directory.
const OTHER_DIR_KEYS: &str = r"(?i:safe\.barerepository\b)";
/// The reasons of rule 11's classes.
const ALIAS_REASON: &str = "git aliases and push settings hide what a command does";
const PUSH_TARGET_REASON: &str = "this changes where a push goes";
const OTHER_DIR_REASON: &str = "this points git at another configuration, home or git directory";
/// A program whose subcommand rule 12 has to be able to read. An option in neither list
/// may or may not take the next word as its value.
#[derive(Debug)]
struct Program {
    name: &'static str,
    /// The options before the subcommand whose next word is their value.
    valued: &'static [&'static str],
    /// The options before the subcommand that have no value.
    flags: &'static [&'static str],
    /// The subcommands whose own subcommand has to be readable too.
    groups: &'static [&'static str],
}
/// Checked against git 2.47.3, gh 2.46.0 and this factoryctl.
const PROGRAMS: [Program; 3] = [
    Program {
        name: "git",
        valued: &[
            "-C",
            "-c",
            "--git-dir",
            "--work-tree",
            "--namespace",
            "--config-env",
            "--attr-source",
        ],
        flags: &[
            "-h",
            "--help",
            "-v",
            "--version",
            "--verbose",
            "-p",
            "--paginate",
            "-P",
            "--no-pager",
            "--bare",
            "--exec-path",
            "--html-path",
            "--man-path",
            "--info-path",
            "--no-replace-objects",
            "--no-lazy-fetch",
            "--no-optional-locks",
            "--no-advice",
            "--literal-pathspecs",
            "--glob-pathspecs",
            "--noglob-pathspecs",
            "--icase-pathspecs",
        ],
        groups: &["remote", "subtree"],
    },
    Program {
        name: "gh",
        valued: &[
            "-R",
            "--repo",
            "--hostname",
            "-X",
            "--method",
            "-H",
            "--header",
            "-q",
            "--jq",
            "-t",
            "--template",
            "-b",
            "--body",
            "-F",
            "--body-file",
            "--subject",
            "-A",
            "--author-email",
            "--match-head-commit",
            "-f",
            "--field",
            "--raw-field",
            "--input",
            "--cache",
            "-p",
            "--preview",
        ],
        // Before the subcommand gh skips the word after any option but these, also after
        // a flag of `gh pr merge` or `gh api`.
        flags: &["-h", "--help", "--version"],
        groups: &["pr", "alias"],
    },
    Program {
        name: "factoryctl",
        valued: &["--color"],
        flags: &["-h", "--help", "-V", "--version", "--json"],
        groups: &[],
    },
];
/// The build's session socket and its runtime folder.
pub const RUN_DIR: &str = "/run/factoryctl";

/// The shell-text rules for a set of builds. The protected list, the branches,
/// the forbidden commands and the Claude config paths are compiled into regexes
/// once, here; the rules only match.
#[derive(Debug)]
pub struct ShellRules {
    /// One per distinct protected pattern: its text (for the reason) and its regex.
    mentions: Vec<(String, Regex)>,
    claude_config: Regex,
    /// Git's own files, guard-only (not in the gate's list): a `.git` path
    /// component, the build users' `~/.gitconfig` and `~/.config/git/`.
    git_config: Regex,
    run_dir: Regex,
    writes: Regex,
    merge: Regex,
    tag: Regex,
    /// `git push`, `git send-pack` and `git subtree push`.
    push: Regex,
    /// The last word of each, wherever it is.
    push_word: Regex,
    /// `push` backwards, from its last word on.
    push_backwards: Regex,
    /// `git update-ref`.
    update_ref: Regex,
    /// Rule 11, aliases: `-c alias.…`, `git config … alias.…`, push settings
    /// and includes, and `gh alias set|import`.
    git_aliases: Regex,
    /// Rule 11, where a push goes: `url.*`, a remote's URL, `pushDefault`,
    /// `pushRemote`, and `git remote add|set-url|rename`.
    git_push_target: Regex,
    /// Rule 11, the environment and options that point git at another
    /// configuration, home or git directory, and `safe.bareRepository`.
    git_other_dir: Regex,
    /// A GraphQL call, and the mutations that merge or move refs.
    graphql: Regex,
    graphql_merge: Regex,
    graphql_refs: Regex,
    push_tags: Regex,
    push_force: Regex,
    push_delete: Regex,
    /// `git send-pack --stdin`.
    push_stdin: Regex,
    /// The reason and the regex for each base and integration branch.
    branches: Vec<(String, Regex)>,
    api_refs: Regex,
    /// The method's first letters, or the `$` or backtick of one that cannot be read.
    /// `-i` is the one short option of `gh api` that can have another joined to it (`-iX`).
    api_method: Regex,
    api_field: Regex,
    drive: Regex,
    /// The command and its regex.
    forbid: Vec<(String, Regex)>,
}

fn re(s: &str) -> Result<Regex, String> {
    Regex::new(s).map_err(|e| format!("the guard's shell rule {s:?} does not compile: {e}"))
}

impl ShellRules {
    /// The rules over every build in `builds`. An unparseable protected pattern, a
    /// build user without a home, or no build at all is an error (the guard refuses).
    pub fn for_builds(
        builds: &[&BuildConfig],
        homes: &dyn HomeLookup,
    ) -> Result<ShellRules, String> {
        if builds.is_empty() {
            return Err("no build configuration to check the command against".to_string());
        }
        let mut protected = Vec::new();
        let mut base_branches = Vec::new();
        let mut integration_branches = Vec::new();
        let mut forbid_commands = Vec::new();
        let mut claude_config_paths = Vec::new();
        let mut git_config_paths = Vec::new();
        let mut users = Vec::new();
        for b in builds {
            protected.push(Protected::for_build(b)?);
            push_new(&mut base_branches, &b.base_branch);
            push_new(&mut integration_branches, &b.integration_branch);
            for c in &b.forbid_commands {
                push_new(&mut forbid_commands, c);
            }
            let home = homes.home(&b.build_user).ok_or_else(|| {
                format!(
                    "build {}: the build user {} has no home, so its Claude Code configuration cannot be checked",
                    b.name, b.build_user
                )
            })?;
            for p in [home.join(".claude"), home.join(".claude.json")] {
                if !claude_config_paths.contains(&p) {
                    claude_config_paths.push(p);
                }
            }
            for p in [home.join(".gitconfig"), home.join(".config/git")] {
                if !git_config_paths.contains(&p) {
                    git_config_paths.push(p);
                }
            }
            push_new(&mut users, &b.build_user);
        }
        ShellRules::compile(
            &protected,
            &base_branches,
            &integration_branches,
            &forbid_commands,
            &claude_config_paths,
            &git_config_paths,
            &users,
        )
    }

    /// `Err(reason)` refuses the command; the first rule that refuses gives the reason.
    pub fn check(&self, command: &str) -> Result<(), String> {
        let plain: String = command
            .chars()
            .filter(|c| !matches!(c, '\'' | '"' | '\\'))
            .collect();
        let careful = Reading::careful(command);
        let blunt = Reading::blunt(command);
        let as_written = careful.simplified_texts();
        let whole_words = careful.simplified_whole_word_texts();
        let without_quotes = blunt.simplified_texts();
        // Rule 1 does not match a pattern but reads words, and a stray quote would take it from one
        // text of a reading on into the next.
        let apart = [command, &plain].into_iter().chain(
            [&as_written, &whole_words, &without_quotes]
                .into_iter()
                .flatten()
                .map(String::as_str),
        );
        let joined = [
            together(&as_written),
            together(&whole_words),
            together(&without_quotes),
        ];
        // Each text's pushes are found once, for every rule that reads them (#97).
        let texts: Vec<Text> = [command, &plain]
            .into_iter()
            .chain(joined.iter().map(String::as_str))
            .map(|cmd| Text {
                cmd,
                pushes: self.push_args(cmd),
            })
            .collect();
        let rules: [fn(&ShellRules, &Text) -> Option<String>; 10] = [
            writing_commands,
            merging,
            tags_and_releases,
            force_pushes,
            deleting_branches,
            base_and_integration_branches,
            refs_through_the_api,
            driving_the_build,
            forbidden_commands,
            git_aliases_and_push_settings,
        ];
        match apart
            .into_iter()
            .find_map(|text| redirect_targets(self, text))
            .or_else(|| {
                careful
                    .targets()
                    .chain(blunt.targets())
                    .find_map(|target| protected_target(self, &target))
            })
            .or_else(|| {
                rules
                    .iter()
                    .find_map(|rule| texts.iter().find_map(|text| rule(self, text)))
            })
            .or_else(|| unreadable_subcommand(&careful))
            .or_else(|| unreadable_subcommand(&blunt))
        {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }
}

/// One of the texts the rules read, and the arguments of every `git push` in it
/// ([`ShellRules::push_args`]).
struct Text<'a> {
    cmd: &'a str,
    pushes: Vec<&'a str>,
}

/// A git key of `keys` given with `-c`, `--config-env` or `git config`.
fn git_keys(keys: &str) -> String {
    format!(r"\bgit\b[^;&|\n]*\s(?:-c\s*|--config-env[\s=]+){keys}|{GIT}config\b[^;&|\n]*{keys}")
}

/// A path as a regex matching it literally, its blanks also as a [`Reading`] writes them inside
/// a word.
fn path_pattern(path: &str) -> String {
    regex::escape(path).replace(' ', &format!("[ {INNER}]"))
}

/// Each path as a regex, as [`path_pattern`] makes it.
fn escaped(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    paths
        .iter()
        .map(|p| {
            p.to_str()
                .map(path_pattern)
                .ok_or_else(|| format!("the path {p:?} is not valid UTF-8"))
        })
        .collect()
}

fn push_new(v: &mut Vec<String>, s: &str) {
    if !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

impl ShellRules {
    fn compile(
        protected: &[Protected],
        base_branches: &[String],
        integration_branches: &[String],
        forbid_commands: &[String],
        claude_config_paths: &[PathBuf],
        git_config_paths: &[PathBuf],
        users: &[String],
    ) -> Result<ShellRules, String> {
        // Every protected-path regex comes from the patterns of `Protected`: one list.
        let mut mentions: Vec<(String, Regex)> = Vec::new();
        for p in protected.iter().flat_map(|p| p.patterns.iter()) {
            if mentions.iter().any(|(t, _)| *t == p.text) {
                continue;
            }
            let r = re(&format!("{BEFORE}{}{AFTER}", path_pattern(&p.body)))?;
            mentions.push((p.text.clone(), r));
        }

        // The Claude config: as resolved, as a session would spell its home, and
        // by its last components anywhere (`~//.claude.json`, `$HOME/./.claude`).
        let mut homes = vec![
            r"~".to_string(),
            r"\$HOME".to_string(),
            r"\$\{HOME\}".to_string(),
        ];
        homes.extend(users.iter().map(|u| format!("~{}", regex::escape(u))));
        let homes = homes.join("|");
        let mut alts = escaped(claude_config_paths)?;
        alts.push(format!(r"(?:{homes})/\.claude(?:\.json)?"));
        alts.push(format!(r"{BEFORE}\.claude(?:\.json)?"));
        let claude_config = re(&format!("(?:{}){AFTER}", alts.join("|")))?;

        // Git's own files: a `.git` component anywhere, `.config/git` anywhere,
        // and `.gitconfig` in a build user's home, resolved or spelled, and as a
        // last component anywhere (`~//.gitconfig`, `~/./.gitconfig`).
        let mut alts = escaped(git_config_paths)?;
        alts.push(format!(r"(?:{homes})/\.gitconfig"));
        alts.push(format!(r"{BEFORE}\.gitconfig"));
        alts.push(format!(r"{BEFORE}\.git"));
        alts.push(format!(r"{BEFORE}\.config/git"));
        let git_config = re(&format!("(?:{}){AFTER}", alts.join("|")))?;

        let mut branches = Vec::new();
        for (list, says) in [
            (base_branches, "changes only through the owner's merges"),
            (integration_branches, "moves only through the gate's merges"),
        ] {
            for b in list {
                let r = re(&format!(
                    r#"(?:^|[\s:'"\x01]|heads/){}(?:$|[^\w./-])"#,
                    regex::escape(b)
                ))?;
                branches.push((format!("{b} {says}"), r));
            }
        }

        let mut forbid = Vec::new();
        for c in forbid_commands {
            let r = re(&format!(
                r"(?:^|[\s/;&|()`\x01]){}(?:$|[\s;&|)\x01])",
                regex::escape(c).replace(' ', r"[\s\x01&&[^\n]]+")
            ))?;
            forbid.push((c.clone(), r));
        }

        Ok(ShellRules {
            mentions,
            claude_config,
            git_config,
            run_dir: re(&format!("{}{AFTER}", regex::escape(RUN_DIR)))?,
            writes: re(&format!(
                r"(?s)\b(?:tee|mv|cp|rm|truncate|chmod|patch|touch|ln|install|dd|rsync|unlink|mkdir)\b|\bsed\b.*\s(?:-[A-Za-z0-9]*i|--in-place\b)|\bperl\b.*\s-[A-Za-z0-9]*i|{GIT}(?:add|mv|rm|checkout|restore|apply|am|reset|stash)\b"
            ))?,
            merge: re(&format!(
                r"\bgh{OPTS}pr{OPTS}merge\b|pulls/(?:[^/\s\x01]|{EXPANSION})+/merge\b|repos/(?:[^\s\x01]|{EXPANSION})*/merges\b"
            ))?,
            tag: re(&format!(r"{GIT}tag\b|\bgh{OPTS}release\b"))?,
            push: re(&format!(r"{GIT}(?:push|send-pack|subtree{OPTS}push)\b"))?,
            push_word: re(r"\s(?:push|send-pack)\b")?,
            push_backwards: re(&format!(
                r"^(?:hsup(?:{OPTS_BACKWARDS}eertbus)?|kcap-dnes){OPTS_BACKWARDS}tig\b"
            ))?,
            update_ref: re(&format!(r"{GIT}update-ref\b"))?,
            git_aliases: re(&format!(
                r"{}|\bgh{OPTS}alias{OPTS}(?:set|import)\b",
                git_keys(ALIAS_KEYS)
            ))?,
            git_push_target: re(&format!(
                r"{}|{GIT}remote(?:\s+-\S+)*\s+(?:add|set-url|rename)\b",
                git_keys(PUSH_TARGET_KEYS)
            ))?,
            git_other_dir: re(&format!(
                r"{}|\bGIT_CONFIG_(?:PARAMETERS|COUNT|KEY_|GLOBAL|SYSTEM)|\bGIT_CONFIG\b|\bGIT_(?:DIR|COMMON_DIR|WORK_TREE)\b|{GIT_OPT}(?:git-dir|work-tree)\b|(?:^|[^\w${{])(?:HOME|XDG_CONFIG_HOME)\b",
                git_keys(OTHER_DIR_KEYS)
            ))?,
            graphql: re(&format!(r"(?s)\bgh{OPTS}api\b.*\bgraphql\b"))?,
            graphql_merge: re(r"\b(?:mergePullRequest|enablePullRequestAutoMerge|mergeBranch)\b")?,
            graphql_refs: re(r"\b(?:updateRefs?|createRef|deleteRef)\b")?,
            // git takes a unique prefix of a long option (`--tag`, `--del`, `--mirr`).
            push_tags: re(r"(?:^|\s)(?:--ta[\w-]*|--fol[\w-]*)|refs/tags/")?,
            push_force: re(
                r#"(?:^|\s)(?:--for[\w-]*|-[A-Za-z0-9]*f[A-Za-z0-9]*(?:[^A-Za-z0-9]|$)|['"]?\+\S)"#,
            )?,
            push_delete: re(
                r#"(?:^|\s)(?:--de[\w-]*|-[A-Za-z0-9]*d[A-Za-z0-9]*(?:[^A-Za-z0-9]|$)|--m[\w-]*|--pru[\w-]*|['"]?:\S)"#,
            )?,
            push_stdin: re(r"(?:^|\s)--std[\w-]*")?,
            branches,
            api_refs: re(&format!(
                r"(?s)\bgh{OPTS}api\b.*\bgit/refs\b|\bgit/refs\b.*\bgh{OPTS}api\b"
            ))?,
            api_method: re(r#"(?i)(?:-i*X|--method)\s*=?\s*['"]?([A-Za-z]+|[$`])"#)?,
            api_field: re(r"(?i)\s(?:-i*f|--field|--raw-field|--input)")?,
            drive: re(&format!(
                r#"(?:^|[\s/;&|(`'"])factoryctl{OPTS}(?:run|stop|stage|accept|grant|add|delete|session)\b"#
            ))?,
            forbid,
        })
    }

    /// The pattern text, or the Claude config, that `text` names.
    fn protected_in(&self, text: &str) -> Option<String> {
        if let Some((t, _)) = self.mentions.iter().find(|(_, r)| r.is_match(text)) {
            return Some(t.clone());
        }
        if self.claude_config.is_match(text) {
            return Some("the build user's Claude Code configuration".to_string());
        }
        if self.git_config.is_match(text) {
            return Some("git's configuration, hooks and refs".to_string());
        }
        None
    }

    /// The arguments of every `git push` in `cmd`, each cut at the end of its own command.
    /// They are slices: each can be as long as `cmd`, so copies of them all could use up the
    /// memory before the guard's deadline. Each push's arguments can run to the end of a long
    /// line, which holds the later pushes, so the work would grow with the square of its
    /// length. So a push's slice ends at a later push that it reaches with nothing open: from
    /// there on it reads as that one, whose own slice holds the rest. Every rule asks whether
    /// any push's arguments match, so the answer is the same. A text's are found once
    /// ([`Text`]) (#97).
    ///
    /// An option may take the next word for its value or not, so one `git` can reach several
    /// pushes (`git --no-pager push --force; git push origin x`), and a search from the `git` on
    /// finds only one of them. So each `push` is read backwards to a `git` before it.
    fn push_args<'a>(&'a self, cmd: &'a str) -> Vec<&'a str> {
        if !self.push.is_match(cmd) {
            return Vec::new();
        }
        let backwards: String = cmd.chars().rev().collect();
        let starts: Vec<usize> = self
            .push_word
            .find_iter(cmd)
            .filter(|word| {
                // Backwards, the text before a place is what comes after it.
                backwards
                    .get(cmd.len() - word.end()..)
                    .is_some_and(|before| self.push_backwards.is_match(before))
            })
            .map(|word| word.end())
            .collect();
        (0..starts.len())
            .filter_map(|at| {
                let start = starts.get(at).copied()?;
                let end = match own_command_end(cmd, &starts, at) {
                    Reach::End(end) => end,
                    Reach::Push(later) => starts.get(later).copied()?,
                };
                cmd.get(start..end)
            })
            .collect()
    }
}

/// Where [`own_command_end`] stops.
enum Reach {
    /// The end of the push's command, in the text.
    End(usize),
    /// The start of a later push (its place in the list), with nothing open: from there on it
    /// reads as that one does.
    Push(usize),
}

/// The end of the command that the push at `starts[push]` belongs to: the first `;`, `&&`,
/// `||`, lone `&`, `|` or newline outside quotes and `$(…)` or backtick expansions.
/// The `&` of `>&`, `&>` and `N>&M` and the `|` of `>|` are not ends; a `)` that
/// closes an enclosing subshell is. When the quotes or expansions do not balance,
/// the whole rest is kept (fail closed). It stops early at a later push reached with nothing
/// open.
fn own_command_end(cmd: &str, starts: &[usize], push: usize) -> Reach {
    // Only ASCII characters matter here, and no byte of another character is one.
    let bytes = cmd.as_bytes();
    let from = starts.get(push).copied().unwrap_or(bytes.len());
    // The byte at `k`, read as the push's own text, which starts at `from`.
    let at = |k: usize| (k >= from).then(|| bytes.get(k).copied()).flatten();
    // Open quotes and expansions, innermost last: '\'', '"', '(' or '`'.
    let mut open: Vec<u8> = Vec::new();
    // The next later push.
    let mut later = push + 1;
    let mut k = from;
    while let Some(b) = at(k) {
        while starts.get(later).is_some_and(|&s| s < k) {
            later += 1;
        }
        if open.is_empty() && starts.get(later) == Some(&k) {
            return Reach::Push(later);
        }
        let prev = k.checked_sub(1).and_then(at);
        let next = at(k + 1);
        let ends = match (open.last().copied(), b) {
            (Some(b'\''), b'\'') => {
                open.pop();
                false
            }
            (Some(b'\''), _) => false,
            (_, b'\\') => {
                k += 1;
                false
            }
            (Some(b'"'), b'"') => {
                open.pop();
                false
            }
            (_, b'$') if next == Some(b'(') => {
                open.push(b'(');
                k += 1;
                false
            }
            (Some(b'`'), b'`') => {
                open.pop();
                false
            }
            (_, b'`') => {
                open.push(b'`');
                false
            }
            (Some(b'"'), _) => false,
            (_, b'\'' | b'"') => {
                open.push(b);
                false
            }
            (Some(b'(') | None, b'(') => {
                open.push(b'(');
                false
            }
            (Some(b'('), b')') => {
                open.pop();
                false
            }
            (Some(_), _) => false,
            (None, b';' | b'\n' | b')') => true,
            (None, b'&') => next == Some(b'&') || !(prev == Some(b'>') || next == Some(b'>')),
            (None, b'|') => prev != Some(b'>'),
            (None, _) => false,
        };
        if ends {
            return Reach::End(k);
        }
        k += 1;
    }
    // Balanced or not, what is left is all of the push's command.
    Reach::End(bytes.len())
}

/// Rule 1: a redirection (`>`, `>>`, `>|`, `&>`, `&>>`, `N>`, `N>>`) whose target
/// is a protected path, the Claude config or the runtime folder. The targets are read again with
/// the line continuations removed, which can stand before one and inside it. These end at the first
/// blank or bracket, also of an expansion; [`Reading::targets`] has those whole.
fn redirect_targets(re: &ShellRules, cmd: &str) -> Option<String> {
    let joined = cmd.replace("\\\n", "");
    [cmd, &joined]
        .into_iter()
        .flat_map(targets)
        .find_map(|target| protected_target(re, &target))
}

/// The reason to refuse writing to `target`. It shows the target's first line, at most 100
/// characters of it, and `…` where more follows: a stray quote can make a target of the rest of
/// the command. Where that does not show the protected path, the reason names it.
fn protected_target(re: &ShellRules, target: &str) -> Option<String> {
    let protected = |text: &str| {
        re.protected_in(text)
            .or_else(|| re.run_dir.is_match(text).then(|| RUN_DIR.to_string()))
    };
    let path = protected(target)?;
    let target = target.trim();
    let line = target.lines().next().unwrap_or_default();
    let shown: String = line.chars().take(100).collect();
    let more = if shown.len() < target.len() {
        "…"
    } else {
        ""
    };
    Some(if protected(&shown).is_some() {
        format!("{shown}{more} is a protected path")
    } else {
        format!("{shown}{more} names a protected path: {path}")
    })
}

/// The target words of every file redirection in `cmd`, quotes and escapes removed.
/// `>&N`, `N>&M` and `>&-` duplicate or close a descriptor and have no file target.
fn targets(cmd: &str) -> Vec<String> {
    let c: Vec<char> = cmd.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if c.get(i) != Some(&'>') {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if c.get(j) == Some(&'>') {
            j += 1;
        }
        if c.get(j) == Some(&'|') {
            j += 1;
        }
        let dup = c.get(j) == Some(&'&');
        if dup {
            j += 1;
        }
        while matches!(c.get(j), Some(' ') | Some('\t')) {
            j += 1;
        }
        let (word, end) = read_word(&c, j);
        i = end.max(i + 1);
        let descriptor = word == "-" || word.chars().all(|ch| ch.is_ascii_digit());
        if word.is_empty() || (dup && descriptor) {
            continue;
        }
        out.push(word);
    }
    out
}

/// One shell word from `start`: up to unquoted whitespace or a shell operator.
/// Quotes and backslashes are removed; `$'…'` and `$"…"` count as quotes.
fn read_word(c: &[char], start: usize) -> (String, usize) {
    let mut w = String::new();
    let mut i = start;
    while let Some(&ch) = c.get(i) {
        match ch {
            ' ' | '\t' | '\n' | ';' | '|' | '&' | '<' | '>' | '(' | ')' => break,
            '\\' => {
                if let Some(&n) = c.get(i + 1) {
                    w.push(n);
                }
                i += 2;
            }
            '$' if matches!(c.get(i + 1), Some('\'') | Some('"')) => i += 1,
            '\'' | '"' => {
                i += 1;
                while let Some(&q) = c.get(i) {
                    if q == ch {
                        break;
                    }
                    if q == '\\' && ch == '"' {
                        if let Some(&n) = c.get(i + 1) {
                            w.push(n);
                        }
                        i += 2;
                        continue;
                    }
                    w.push(q);
                    i += 1;
                }
                i += 1;
            }
            _ => {
                w.push(ch);
                i += 1;
            }
        }
    }
    (w, i.min(c.len()))
}

/// Rule 2: the text names a protected path or the Claude config, and has a
/// writing command.
fn writing_commands(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    if !re.writes.is_match(cmd) {
        return None;
    }
    re.protected_in(cmd)
        .map(|t| format!("{t} is a protected path"))
}

/// Rule 3: merging a pull request, the merges API, or a merging GraphQL mutation.
fn merging(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    let graphql = re.graphql.is_match(cmd) && re.graphql_merge.is_match(cmd);
    (re.merge.is_match(cmd) || graphql).then(|| "merging is the driver's job".to_string())
}

/// Rule 4: `git tag`, pushing tags, `git update-ref` on a tag, `gh release`.
fn tags_and_releases(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    let push_tags = text.pushes.iter().any(|a| re.push_tags.is_match(a));
    let update_tag = re.update_ref.is_match(cmd) && cmd.contains("refs/tags/");
    (re.tag.is_match(cmd) || push_tags || update_tag)
        .then(|| "tags and releases are the owner's".to_string())
}

/// Rule 5: a forced push, by flag or by a `+` refspec.
fn force_pushes(re: &ShellRules, text: &Text) -> Option<String> {
    text.pushes
        .iter()
        .any(|a| re.push_force.is_match(a))
        .then(|| "force-pushing rewrites shared history".to_string())
}

/// Rule 6: a push that deletes branches.
fn deleting_branches(re: &ShellRules, text: &Text) -> Option<String> {
    text.pushes
        .iter()
        .any(|a| re.push_delete.is_match(a))
        .then(|| "deleting branches is refused".to_string())
}

/// Rule 7: a push, or `git update-ref`, naming a base or an integration branch, or a push
/// whose branches come from its input, where no rule sees them.
/// `update-ref` is read over the whole text (it can take its refs on `--stdin`).
fn base_and_integration_branches(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    if text.pushes.iter().any(|args| re.push_stdin.is_match(args)) {
        return Some(
            "--stdin hides which branches are pushed: name them in the command".to_string(),
        );
    }
    let update_ref = re.update_ref.is_match(cmd);
    re.branches
        .iter()
        .find(|(_, r)| {
            (update_ref && r.is_match(cmd)) || text.pushes.iter().any(|args| r.is_match(args))
        })
        .map(|(reason, _)| reason.clone())
}

/// Rule 8: `gh api … git/refs` with a method other than GET, one that cannot be read
/// (`-X "$M"`), or a field, or a GraphQL mutation that moves refs.
fn refs_through_the_api(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    let reason = || "branches move through git push and the driver's merges".to_string();
    if re.graphql.is_match(cmd) && re.graphql_refs.is_match(cmd) {
        return Some(reason());
    }
    if !re.api_refs.is_match(cmd) {
        return None;
    }
    let writes = re
        .api_method
        .captures_iter(cmd)
        .filter_map(|c| c.get(1))
        .any(|m| !m.as_str().eq_ignore_ascii_case("GET"))
        || re.api_field.is_match(cmd);
    writes.then(reason)
}

/// Rule 9: the driver's commands, or the session socket's folder.
fn driving_the_build(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    (re.drive.is_match(cmd) || re.run_dir.is_match(cmd))
        .then(|| "driving the build is the owner's".to_string())
}

/// Rule 10: a `[guard] forbid_commands` entry as a command word.
fn forbidden_commands(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    re.forbid
        .iter()
        .find(|(_, r)| r.is_match(cmd))
        .map(|(c, _)| format!("{c} is out of scope for the build"))
}

/// Rule 11: a git alias, a push setting or an include, given with `-c` or
/// `git config`, a `gh` alias (`gh alias set`, `gh alias import`), a remote added,
/// renamed or pointed elsewhere with `git remote`, or git pointed at another
/// configuration or git directory (`GIT_CONFIG_GLOBAL`, `GIT_CONFIG_SYSTEM`,
/// `GIT_CONFIG`, `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_WORK_TREE`, `--git-dir`,
/// `--work-tree`, `HOME` or `XDG_CONFIG_HOME` as a bare word, not `$HOME` or
/// `${HOME}`, since a shell sets a variable in many ways); it would make a
/// later command do something other than it
/// says. Keys that only run programs (`core.pager`, hooks, filters) are not
/// refused: a session can run programs anyway. Each class names itself in the
/// reason; the first class that matches gives it.
fn git_aliases_and_push_settings(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    [
        (&re.git_aliases, ALIAS_REASON),
        (&re.git_push_target, PUSH_TARGET_REASON),
        (&re.git_other_dir, OTHER_DIR_REASON),
    ]
    .iter()
    .find(|(r, _)| r.is_match(cmd))
    .map(|(_, reason)| reason.to_string())
}

/// Rule 12: a `git`, `gh` or `factoryctl` whose subcommand, or that of `gh pr`,
/// `gh alias`, `git remote` or `git subtree`, holds an expansion or a brace list. Such a word can say anything,
/// so no other rule can tell what the command does.
///
/// It reads the words of the careful and the blunt reading. The careful one knows
/// where a quoted option value ends (`git -C "a b" $c`); the blunt one finds a
/// command inside quotes (`bash -c 'git $c'`), and after anything that misleads the
/// careful one. The simplified texts have already lost what this rule looks for.
fn unreadable_subcommand(reading: &Reading) -> Option<String> {
    // One for each program, so that a program's name as an option's value ends no other's.
    let mut waiting: [Option<Subcommand>; PROGRAMS.len()] = Default::default();
    for token in reading.words() {
        let Token::Word {
            text,
            unreadable,
            cut,
        } = token
        else {
            waiting = Default::default();
            continue;
        };
        let unreadable_to =
            |expected: &&Subcommand| cut || expected.reads_unreadable(&text, unreadable);
        if let Some(expected) = waiting.iter().flatten().find(unreadable_to) {
            return Some(format!(
                "the guard cannot read which {} command this is: write the subcommand out as a plain word",
                expected.program.name
            ));
        }
        let mut waited_for = waiting.iter().flatten().peekable();
        let is_value = waited_for.peek().is_some() && waited_for.all(Subcommand::only_a_value);
        for slot in &mut waiting {
            *slot = slot.take().and_then(|expected| expected.after(&text));
        }
        if is_value {
            continue;
        }
        for (program, slot) in PROGRAMS.iter().zip(&mut waiting) {
            if program.is_named_by(&text) {
                let expected = slot.get_or_insert(Subcommand {
                    program,
                    own: None,
                    of_group: None,
                });
                expected.own = Next::or_word(expected.own);
            }
        }
    }
    None
}

/// What the next word after a program can be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// An option or the subcommand.
    Word,
    /// The value of the option before it.
    Value,
    /// Either: the option before it is not a known one.
    Either,
}

impl Next {
    /// What `next` allows, or a word.
    fn or_word(next: Option<Next>) -> Option<Next> {
        match next {
            None | Some(Next::Word) => Some(Next::Word),
            Some(Next::Value | Next::Either) => Some(Next::Either),
        }
    }
}

/// The subcommand that rule 12 waits for after a program. An unknown option leaves two
/// readings of what follows, so the program's own subcommand and its group's can be
/// waited for at once.
#[derive(Debug)]
struct Subcommand {
    program: &'static Program,
    own: Option<Next>,
    of_group: Option<Next>,
}

impl Subcommand {
    /// The next word is an option's value in every reading.
    fn only_a_value(&self) -> bool {
        [self.own, self.of_group]
            .iter()
            .flatten()
            .all(|next| *next == Next::Value)
    }

    /// In some reading, `word` is a subcommand that cannot be read.
    fn reads_unreadable(&self, word: &str, unreadable: bool) -> bool {
        unreadable && !word.starts_with('-') && !self.only_a_value()
    }

    /// What is waited for after `word`, in every reading; `None` when nothing is.
    fn after(self, word: &str) -> Option<Subcommand> {
        let program = self.program;
        let names_group =
            program.groups.contains(&word) && matches!(self.own, Some(Next::Word | Next::Either));
        let own = self.own.and_then(|next| program.after(next, word));
        let mut of_group = self.of_group.and_then(|next| program.after(next, word));
        if names_group {
            of_group = Next::or_word(of_group);
        }
        (own.is_some() || of_group.is_some()).then_some(Subcommand {
            program,
            own,
            of_group,
        })
    }
}

impl Program {
    /// What comes after `word`, which stands where `next` says; `None` after a subcommand.
    fn after(&self, next: Next, word: &str) -> Option<Next> {
        let is_option = word.starts_with('-');
        match next {
            Next::Value => Some(Next::Word),
            Next::Word => is_option.then(|| self.after_option(word)),
            Next::Either if is_option && self.after_option(word) != Next::Word => {
                Some(Next::Either)
            }
            Next::Either => Some(Next::Word),
        }
    }

    /// What comes after `option`.
    fn after_option(&self, option: &str) -> Next {
        // `-XGET`: a short option with its value joined to it.
        let has_its_value = option.contains('=')
            || self
                .valued
                .iter()
                .any(|o| !o.starts_with("--") && option != *o && option.starts_with(o));
        if has_its_value || self.flags.contains(&option) {
            Next::Word
        } else if self.valued.contains(&option) {
            Next::Value
        } else {
            Next::Either
        }
    }

    /// `word` names this program at its end: `git`, `/usr/bin/git` and `x=git`, but not
    /// `x.git`, `git-foo` or the variable `$git`.
    fn is_named_by(&self, word: &str) -> bool {
        word.strip_suffix(self.name).is_some_and(|before| {
            !before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '$'))
        })
    }
}
