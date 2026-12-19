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
//! defined outside the command, and scripts. (A GraphQL query or an API body from a file is
//! refused since 0.3.0, by the allow list for `gh`.) The newer, each with a made-up example:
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
//!    git's own `-P`, without a value (`git subtree -P x $c origin main`);
//! 9. a program's own code (`python3 -c "open('CLAUDE.md','w')"`, Python from a here-document,
//!    `node -e`), common in ordinary work (#97, the owner, 2026-12-18);
//! 10. a push whose arguments hold a bare variable (`git push origin $b`), about 2 in 100 real
//!     pushes (#97);
//! 11. `gh` arguments made by an expansion that becomes options (`a='-X DELETE'; gh api $a/…`,
//!     `gh pr edit 1 $flags`), and inside a quoted command an option's value with a blank before
//!     the group (`bash -c 'gh -H "a b" frob …'`);
//! 12. a program that reads its own environment, and `env` or `printenv` with no name, which can
//!     use or show the session's token without naming it;
//! 13. a command string given to a shell or runner in a form the guard does not model: clustered
//!     options (`su -lc`, `script -qc`, `env -iS`, fish's `-C`), a `<<` inside quotes, a comment
//!     or after an escape, a `$(…)` inside an unquoted here-document's body, a program name made by
//!     an expansion (`${SHELL} -c`). It can reach GitHub outside the gh allow list, as `python -c`
//!     can; the bound is the token's permissions, the rulesets and the gate (the owner,
//!     2026-12-18, Option C).
//!
//! The allow list for `gh` (#97): a session may run only the gh commands in [`GH_ALLOWED`], `gh
//! api` reads, and the writes in [`GH_API_WRITES`]; see [`gh_api`] and docs/06-safety.md.
//!
//! Over-refused although harmless (docs/06-safety.md, "Accepted over-refusals"): prose or a
//! here-document naming `git`, `gh` or `factoryctl` followed by backticks or a variable, or `gh`
//! followed by a word that is not an allowed gh command (`let gh = …`); a
//! program's name as another command's argument followed by a variable; `gh … --repo o/<a
//! repository named like a program> … "$f"`; a forbidden command's name inside `<…>` in quotes or
//! alone in backticks; a protected file named inside the expansion of another target.

use super::reading::{INNER, Reading, Token, together};
use crate::config::{BuildConfig, HomeLookup};
use crate::protected::Protected;
use regex::Regex;
use std::path::PathBuf;

/// The options of `xargs` (GNU findutils) and `parallel` (GNU parallel) whose value is the next
/// word when it is not joined.
const RUNNER_VALUED: [&str; 24] = [
    "-I",
    "-n",
    "-L",
    "-P",
    "-s",
    "-d",
    "-E",
    "-a",
    "--arg-file",
    "--delimiter",
    "--max-args",
    "--max-lines",
    "--max-procs",
    "--max-chars",
    "--eof",
    "-j",
    "--jobs",
    "-S",
    "--sshlogin",
    "-N",
    "--colsep",
    "-C",
    "--joblog",
    "--tmpdir",
];
/// Their options that take no value.
const RUNNER_FLAGS: [&str; 14] = [
    "-0",
    "--null",
    "-r",
    "--no-run-if-empty",
    "-t",
    "--verbose",
    "-p",
    "--interactive",
    "-x",
    "--exit",
    "-k",
    "--keep-order",
    "--will-cite",
    "--bar",
];
/// The programs `xargs`, `parallel` and `find -exec` may run (#97): they only read.
const RUNNER_ALLOWED: [&str; 21] = [
    "grep",
    "egrep",
    "fgrep",
    "cat",
    "wc",
    "head",
    "tail",
    "ls",
    "stat",
    "file",
    "sha1sum",
    "sha256sum",
    "md5sum",
    "du",
    "basename",
    "dirname",
    "echo",
    "printf",
    "jq",
    "true",
    "test",
];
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
/// Rule 2's writers that take an option to write (#97): `sort -o`, `curl -o`/`-O`, `awk -i
/// inplace`, `prettier --write`, `eslint --fix`, `dotnet format`, `find … -delete` (and find's
/// `-fprint`, `-fprint0`, `-fprintf` and `-fls`, which write the file they name), `tar -x`
/// (also `tar xf`). A long option counts from its shortest unambiguous prefix, as GNU getopt
/// reads it (sort `--o`, curl `--out`, gawk `--i`, tar `--ext` and `--ge`), and ends at a blank,
/// `=` or any shell terminator ([`OPTION_END`]).
const OTHER_WRITERS: &str = concat!(
    r#"\bsort\b[^;&|\n]*\s(?:-[A-Za-z0-9]*o|--o(?:u(?:t(?:p(?:u(?:t)?)?)?)?)?(?:$|[\s=\x01;&|()<>`"']))"#,
    r#"|\bcurl\b[^;&|\n]*\s(?:-[A-Za-z0-9]*[oO]|--out(?:p(?:u(?:t(?:-(?:d(?:i(?:r)?)?)?)?)?)?)?(?:$|[\s=\x01;&|()<>`"'])|--remote-name)"#,
    r#"|\bg?awk\b[^;&|\n]*\s(?:-i\s*|--i(?:n(?:c(?:l(?:u(?:d(?:e)?)?)?)?)?)?[\s=]+)inplace\b"#,
    r#"|\bprettier\b[^;&|\n]*\s(?:--write|-[A-Za-z]*w)(?:$|[\s=\x01;&|()<>`"'])"#,
    r#"|\beslint\b[^;&|\n]*\s--fix(?:$|[\s=\x01;&|()<>`"'])"#,
    r"|\bdotnet",
    opts!(),
    r"format\b",
    r"|\bfind\b[^;&|\n]*\s-(?:delete|fprint0?|fprintf|fls)\b",
    r#"|\btar\b[^;&|\n]*\s(?:-[A-Za-z0-9]*x|--ext(?:r(?:a(?:c(?:t)?)?)?)?(?:$|[\s=\x01;&|()<>`"'])|--ge(?:t)?(?:$|[\s=\x01;&|()<>`"']))|\btar\s+[A-Za-z]*x[A-Za-z]*(?:$|\s)"#,
);
/// What ends a writer's option: the end, a blank, `=`, or any shell terminator.
const OPTION_END: &str = r#"(?:$|[\s=\x01;&|()<>`"'])"#;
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
    GH,
    Program {
        name: "factoryctl",
        valued: &["--color"],
        flags: &["-h", "--help", "-V", "--version", "--json"],
        groups: &[],
    },
];
/// `gh`, for rule 12 and the allow list.
const GH: Program = Program {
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
};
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
    /// `git tag`.
    tag: Regex,
    /// `gh release`, and what follows one that only reads (`view`, `list`).
    release: Regex,
    release_read: Regex,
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
    /// `GH_TOKEN` and `GITHUB_TOKEN` as words, and `${!prefix*}`, which lists the names.
    token: Regex,
    token_names: Regex,
    /// What may stand before a `watch` that is gh's own: `gh` and `run` as the first two words of
    /// one simple command, with only blanks or backslash-newlines between them (#97, round 4).
    gh_run: Regex,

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
        self.check_at(command, 0)
    }

    /// [`ShellRules::check`] of a command that `depth` others hold (a here-document's body, a
    /// shell's `-c` argument, `eval`'s words). Past [`MAX_DEPTH`] it refuses (#97, R26d).
    fn check_at(&self, command: &str, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!(
                "commands nested more than {MAX_DEPTH} deep (here-documents, bash -c, eval) are \
                 refused"
            ));
        }
        if unreadable_ansi_c(command) {
            return Err(
                "a $'…' with a \\u or \\U escape that is no character (a surrogate, or past \
                 U+10FFFF) cannot be read: write the word plainly"
                    .to_string(),
            );
        }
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
        let rules: [fn(&ShellRules, &Text) -> Option<String>; 11] = [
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
            the_tokens_names,
        ];
        match self
            .fed_to_a_shell(command, depth)
            .or_else(|| self.inner_commands(command, depth))
            .or_else(|| {
                apart
                    .into_iter()
                    .find_map(|text| redirect_targets(self, text))
            })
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
            .or_else(|| runners_command(&careful))
            .or_else(|| runners_command(&blunt))
            .or_else(|| gh_allow_list(&careful, Parse::Strict))
            .or_else(|| gh_allow_list(&blunt, Parse::Lenient))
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

/// Programs known not to run what their input holds as shell commands. A here-string or a
/// here-document given to any other program, or to a `{ … }` group or a subshell, is read as
/// a command (#97). Python, Node, Ruby and Perl run their own code, a named limit. Not `done` (a
/// loop's body can run a shell), `sed` (its `e` command) or `awk` (`system`).
const NOT_SHELLS: [&str; 40] = [
    "cat",
    "tee",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "wc",
    "head",
    "tail",
    "jq",
    "yq",
    "sort",
    "uniq",
    "tr",
    "cut",
    "base64",
    "xxd",
    "od",
    "diff",
    "cmp",
    "less",
    "more",
    "read",
    "mapfile",
    "readarray",
    "echo",
    "printf",
    "python",
    "python3",
    "node",
    "ruby",
    "perl",
    "git",
    "gh",
    "column",
    "nl",
    "tac",
    "sha256sum",
    "md5sum",
    "patch",
];

/// The program of the command around a here-string or here-document: the first word, quotes
/// and backslashes removed, that is not an assignment, from `before` then `after`. A `{`, `(` or
/// a redirection comes back as itself, which is no known program.
fn program_of(before: &[char], after: &[char]) -> String {
    for part in [before, after] {
        let mut k = 0;
        while k < part.len() {
            let (word, end) = read_word(part, k);
            k = end.max(k + 1);
            let assignment = word.split_once('=').is_some_and(|(name, _)| {
                !name.is_empty()
                    && name
                        .chars()
                        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                    && !name.starts_with(|ch: char| ch.is_ascii_digit())
            });
            if word.is_empty() || assignment {
                continue;
            }
            return word.rsplit('/').next().unwrap_or_default().to_string();
        }
    }
    String::new()
}

/// A word as written holds a `$` or a backtick outside single quotes, so the shell expands it.
fn expands(raw: &str) -> bool {
    let mut single = false;
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' => single = !single,
            '\\' if !single => {
                chars.next();
            }
            '$' | '`' if !single => return true,
            _ => {}
        }
    }
    false
}

/// How deep commands may nest in others (#97, R26d).
const MAX_DEPTH: usize = 16;

impl ShellRules {
    /// What `bash -c`, `sh -c`, `dash -c`, `zsh -c` or `ksh -c` runs, and `eval`'s words, read as
    /// a command by every rule (#97, R26a). The words are read from the command as written, with
    /// the guard's own quote reading ([`read_word`]), so the argument keeps its inner quotes. One
    /// that holds an expansion outside single quotes cannot be read and is refused.
    fn inner_commands(&self, cmd: &str, depth: usize) -> Option<String> {
        let unreadable = || {
            "the guard cannot read the command a shell's -c or eval runs: write it out".to_string()
        };
        let c: Vec<char> = cmd.chars().collect();
        // Each simple command's words: (without quotes, as written).
        let mut commands: Vec<Vec<(String, String)>> = vec![Vec::new()];
        let mut k = 0;
        while k < c.len() {
            match c.get(k) {
                Some(' ' | '\t') => k += 1,
                Some(';' | '&' | '|' | '\n' | '(' | ')' | '`' | '<' | '>') => {
                    commands.push(Vec::new());
                    k += 1;
                }
                _ => {
                    let (word, end) = read_word(&c, k);
                    let raw: String = c.get(k..end).unwrap_or_default().iter().collect();
                    if let Some(command) = commands.last_mut() {
                        command.push((word, raw));
                    }
                    k = end.max(k + 1);
                }
            }
        }
        for words in &commands {
            let mut rest = words.iter();
            while let Some((word, _)) = rest.next() {
                let name = word.rsplit('/').next().unwrap_or_default();
                if name == "eval" {
                    let args: Vec<&(String, String)> = rest.by_ref().collect();
                    if args.iter().any(|(_, raw)| expands(raw)) {
                        return Some(unreadable());
                    }
                    let inner: Vec<&str> = args.iter().map(|(w, _)| w.as_str()).collect();
                    if let Err(reason) = self.check_at(&inner.join(" "), depth + 1) {
                        return Some(reason);
                    }
                    break;
                }
            }
        }
        self.command_strings(cmd, depth)
    }
}

/// The here-documents a line opens, in order, as [`ShellRules::fed_to_a_shell`] finds them: each
/// marker, whether it is `<<-`, and whether it is quoted. Here-strings are left out.
fn here_documents(line: &[char]) -> Vec<(String, bool, bool)> {
    let mut found = Vec::new();
    let mut i = 0;
    while i < line.len() {
        let operator = line.get(i) == Some(&'<')
            && line.get(i + 1) == Some(&'<')
            && (i == 0 || line.get(i - 1) != Some(&'<'));
        if !operator {
            i += 1;
            continue;
        }
        let string = line.get(i + 2) == Some(&'<');
        let mut j = i + if string { 3 } else { 2 };
        let dash = !string && line.get(j) == Some(&'-');
        if dash {
            j += 1;
        }
        while matches!(line.get(j), Some(' ' | '\t')) {
            j += 1;
        }
        let (word, end) = read_word(line, j);
        i = end.max(i + 2);
        if string || word.is_empty() {
            continue;
        }
        let raw: String = line.get(j..end).unwrap_or_default().iter().collect();
        found.push((word, dash, raw.contains(['\'', '"', '\\'])));
    }
    found
}

/// `cmd` with each backslash-newline removed where the shell joins lines: outside single quotes,
/// and in the body of a here-document whose marker is not quoted. A quoted marker's body is kept
/// as written (#97, S26, round 4). Bodies are placed as [`ShellRules::fed_to_a_shell`] places them.
fn joined_continuations(cmd: &str) -> String {
    let c: Vec<char> = cmd.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(c.len());
    let mut single = false;
    let mut line_start = 0;
    let mut i = 0;
    while let Some(&ch) = c.get(i) {
        i += 1;
        match ch {
            '\'' => {
                single = !single;
                out.push(ch);
            }
            '\\' if !single => match c.get(i) {
                Some('\n') => i += 1,
                Some(&next) => {
                    out.push(ch);
                    out.push(next);
                    i += 1;
                }
                None => out.push(ch),
            },
            '\n' => {
                let opened = here_documents(out.get(line_start..).unwrap_or_default());
                out.push(ch);
                for (marker, dash, quoted) in opened {
                    // One body line at a time, joined where the body is not quoted.
                    while i < c.len() {
                        let mut line: Vec<char> = Vec::new();
                        let mut ended = false;
                        while let Some(&b) = c.get(i) {
                            i += 1;
                            if b == '\n' {
                                ended = true;
                                break;
                            }
                            if b == '\\' && !quoted {
                                match c.get(i) {
                                    Some('\n') => {
                                        i += 1;
                                        continue;
                                    }
                                    Some(&next) => {
                                        line.push(b);
                                        line.push(next);
                                        i += 1;
                                        continue;
                                    }
                                    None => {}
                                }
                            }
                            line.push(b);
                        }
                        let bare: String = if dash {
                            line.iter().skip_while(|&&b| b == '\t').collect()
                        } else {
                            line.iter().collect()
                        };
                        out.extend(line);
                        if ended {
                            out.push('\n');
                        }
                        if bare == marker {
                            break;
                        }
                    }
                }
                line_start = out.len();
            }
            _ => out.push(ch),
        }
    }
    out.into_iter().collect()
}

/// The whole input is one simple command whose first word is a known non-shell, with nothing else:
/// no separator, pipe, group, block, subshell, process substitution, backtick or `$(`, escaped
/// or not, on its first line, and after that line only the bodies of that line's here-documents,
/// each ended by its marker (#97, R27a). Anything else reads what a here-string or a
/// here-document holds.
fn whole_is_plain(joined: &str) -> bool {
    let (first, rest) = joined.split_once('\n').unwrap_or((joined, ""));
    if first.contains([';', '&', '|', '(', ')', '`', '{', '}']) {
        return false;
    }
    let chars: Vec<char> = first.chars().collect();
    if !NOT_SHELLS.contains(&program_of(&chars, &[]).as_str()) {
        return false;
    }
    // The markers of the first line's here-documents, in order.
    let mut markers: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i + 1 < chars.len() {
        let here = chars.get(i) == Some(&'<')
            && chars.get(i + 1) == Some(&'<')
            && chars.get(i + 2) != Some(&'<')
            && (i == 0 || chars.get(i - 1) != Some(&'<'));
        if !here {
            i += 1;
            continue;
        }
        let mut j = i + 2;
        let dash = chars.get(j) == Some(&'-');
        if dash {
            j += 1;
        }
        while matches!(chars.get(j), Some(' ' | '\t')) {
            j += 1;
        }
        let (word, end) = read_word(&chars, j);
        if word.is_empty() {
            return false;
        }
        markers.push((word, dash));
        i = end.max(i + 2);
    }
    let mut lines = rest.split('\n');
    for (marker, dash) in &markers {
        let ended = lines.by_ref().any(|line| {
            let line = if *dash {
                line.trim_start_matches('\t')
            } else {
                line
            };
            line == marker
        });
        if !ended {
            return false;
        }
    }
    lines.all(|line| line.trim().is_empty())
}

/// Shells, whose `-c` argument is a command string (R27b).
const SHELLS: [&str; 13] = [
    "bash", "sh", "dash", "zsh", "ksh", "rbash", "ash", "mksh", "yash", "fish", "posh", "csh",
    "tcsh",
];
/// Programs that run a command string of theirs: the shells, and these (R27b).
const STRING_RUNNERS: [&str; 7] = [
    "busybox", "flock", "watch", "su", "runuser", "script", "env",
];

/// What stands between words for [`ShellRules::command_strings`]: blanks, quotes, `=`, and the
/// shell's operators, brackets and backticks.
fn bounds_a_name(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '`' | '$' | '(' | ')' | '\'' | '"' | '=' | ';' | '&' | '|' | '<' | '>' | '{' | '}'
        )
}

/// The words after `from`, without quotes and as written, up to the end of the command.
fn argv(c: &[char], mut k: usize) -> Vec<(String, String)> {
    let mut words = Vec::new();
    loop {
        while matches!(c.get(k), Some(' ' | '\t')) {
            k += 1;
        }
        if matches!(c.get(k), None | Some(';' | '&' | '|' | '\n' | ')' | '`')) {
            return words;
        }
        let (word, end) = read_word(c, k);
        if end <= k {
            return words;
        }
        words.push((word, c.get(k..end).unwrap_or_default().iter().collect()));
        k = end;
    }
}

/// The command string `name` runs with `words`: `Ok(None)` when it runs none, `Err` when one
/// cannot be found or read. A shell's argv is modelled as bash reads it: `-o`, `+o`, `-O`, `+O`,
/// `--rcfile` and `--init-file` take a value, `--` ends the options, and with `-c` (alone or in a
/// cluster, or fish's `--command`) the first word after the options is the command string. An
/// option it does not know is refused.
fn command_string(name: &str, words: &[(String, String)]) -> Result<Option<String>, ()> {
    let value = |raw: &str, text: &str| {
        if expands(raw) {
            Err(())
        } else {
            Ok(Some(text.to_string()))
        }
    };
    if SHELLS.contains(&name) {
        let mut command = false;
        let mut done = false;
        let mut skip = 0;
        for (text, raw) in words {
            if skip > 0 {
                skip -= 1;
                continue;
            }
            let option = !done && (text.starts_with('-') || text.starts_with('+')) && text != "-";
            if !option {
                return if command { value(raw, text) } else { Ok(None) };
            }
            if expands(raw) {
                return Err(());
            }
            if text == "--" {
                done = true;
                continue;
            }
            if let Some(long) = text.strip_prefix("--") {
                let (long, joined) = match long.split_once('=') {
                    Some((long, joined)) => (long, Some(joined)),
                    None => (long, None),
                };
                match long {
                    "rcfile" | "init-file" if joined.is_none() => skip += 1,
                    "rcfile" | "init-file" => {}
                    "command" => match joined {
                        Some(joined) => return value(raw, joined),
                        None => command = true,
                    },
                    "norc" | "noprofile" | "login" | "posix" | "restricted" | "verbose"
                    | "debugger" | "noediting" | "help" | "version" | "no-config" | "private"
                    | "interactive" | "no-execute" => {}
                    _ => return Err(()),
                }
                continue;
            }
            for ch in text.chars().skip(1) {
                match ch {
                    'c' => command = true,
                    'o' | 'O' => skip += 1,
                    ch if ch.is_ascii_alphabetic() => {}
                    _ => return Err(()),
                }
            }
        }
        return if command { Err(()) } else { Ok(None) };
    }
    match name {
        "busybox" => match words.split_first() {
            Some(((applet, _), rest)) => {
                let applet = applet.rsplit('/').next().unwrap_or_default();
                if SHELLS.contains(&applet) {
                    command_string(applet, rest)
                } else {
                    Err(())
                }
            }
            None => Ok(None),
        },
        "watch" => {
            let mut skip = false;
            let mut rest = Vec::new();
            for (text, raw) in words {
                if std::mem::replace(&mut skip, false) {
                    continue;
                }
                if rest.is_empty() && text.starts_with('-') {
                    skip = matches!(text.as_str(), "-n" | "--interval" | "-q" | "--equexit");
                    continue;
                }
                if expands(raw) {
                    return Err(());
                }
                rest.push(text.as_str());
            }
            Ok((!rest.is_empty()).then(|| rest.join(" ")))
        }
        _ => {
            // flock, su, runuser and script take `-c`/`--command`; env takes `-S`.
            let (short, long) = if name == "env" {
                ("-S", "--split-string")
            } else {
                ("-c", "--command")
            };
            let mut it = words.iter();
            while let Some((text, raw)) = it.next() {
                if text == short || text == long {
                    return match it.next() {
                        Some((text, raw)) => value(raw, text),
                        None => Err(()),
                    };
                }
                if let Some(joined) = text.strip_prefix(&format!("{long}=")) {
                    return value(raw, joined);
                }
                if name == "env" && text.len() > 2 && text.starts_with(short) {
                    return value(raw, text.get(2..).unwrap_or_default());
                }
            }
            Ok(None)
        }
    }
}

impl ShellRules {
    /// Every shell and command-string runner named anywhere in the command as written (also
    /// after a backtick, `$(`, `(`, a quote or `=`), and every word of a simple command that is one
    /// as the shell reads it (quotes, backslashes and line continuations removed, `$'…'` decoded,
    /// redirections left out), has its command string read as a command by every rule; one that
    /// cannot be found or read is refused (#97, R27b, round 4).
    fn command_strings(&self, cmd: &str, depth: usize) -> Option<String> {
        let unreadable = |name: &str| {
            format!(
                "the guard cannot read the command {name} runs: write it out, as one plain \
                 argument"
            )
        };
        let mut inners: Vec<String> = Vec::new();
        let runs = |name: &str| SHELLS.contains(&name) || STRING_RUNNERS.contains(&name);
        // The command as written, a name at any word boundary.
        let c: Vec<char> = cmd.chars().collect();
        let mut i = 0;
        while i < c.len() {
            let starts = i == 0 || c.get(i - 1).is_some_and(|&p| bounds_a_name(p));
            if !starts || c.get(i).is_some_and(|&ch| bounds_a_name(ch)) {
                i += 1;
                continue;
            }
            let end = (i..c.len())
                .find(|&k| c.get(k).is_some_and(|&ch| bounds_a_name(ch)))
                .unwrap_or(c.len());
            let token: String = c.get(i..end).unwrap_or_default().iter().collect();
            let at = i;
            i = end;
            let token = token.replace('\\', "");
            let name = token.rsplit('/').next().unwrap_or_default();
            if !runs(name) {
                continue;
            }
            if name == "watch" {
                let before: String = c.get(..at).unwrap_or_default().iter().collect();
                if self.gh_run.is_match(&before) {
                    continue;
                }
            }
            match command_string(name, &argv(&c, end)) {
                Ok(None) => {}
                Ok(Some(inner)) => push_new(&mut inners, &inner),
                Err(()) => return Some(unreadable(name)),
            }
        }
        // Each simple command's words as the shell reads them.
        for words in simple_commands(&joined_continuations(cmd)) {
            for (n, (word, _)) in words.iter().enumerate() {
                let name = word.rsplit('/').next().unwrap_or_default();
                if !runs(name) {
                    continue;
                }
                let first = |k: usize| words.get(k).map(|(w, _)| w.as_str());
                let gh_run = n == 2
                    && name == "watch"
                    && first(0).and_then(|w| w.rsplit('/').next()) == Some("gh")
                    && first(1) == Some("run");
                if gh_run {
                    continue;
                }
                match command_string(name, words.get(n + 1..).unwrap_or_default()) {
                    Ok(None) => {}
                    Ok(Some(inner)) => push_new(&mut inners, &inner),
                    Err(()) => return Some(unreadable(name)),
                }
            }
        }
        inners
            .iter()
            .find_map(|inner| self.check_at(inner, depth + 1).err())
    }
}

/// Each simple command's words in `text`, as the shell reads them ([`read_word_as`], `$'…'`
/// decoded) and as written. A redirection, its file descriptor and its target are left out, so
/// they do not end a command's argv (`bash 2>/dev/null -c …`); a process substitution's `(` starts
/// a command of its own (#97, round 4).
fn simple_commands(text: &str) -> Vec<Vec<(String, String)>> {
    let c: Vec<char> = text.chars().collect();
    let mut commands: Vec<Vec<(String, String)>> = vec![Vec::new()];
    let mut k = 0;
    while k < c.len() {
        match c.get(k) {
            Some(' ' | '\t') => k += 1,
            Some('&') if c.get(k + 1) == Some(&'>') => k += 1,
            Some('<' | '>') => {
                let from = k;
                while matches!(c.get(k), Some('<' | '>' | '&' | '|')) {
                    k += 1;
                }
                let operator: String = c.get(from..k).unwrap_or_default().iter().collect();
                if operator == "<<" && c.get(k) == Some(&'-') {
                    k += 1;
                }
                while matches!(c.get(k), Some(' ' | '\t')) {
                    k += 1;
                }
                if c.get(k) != Some(&'(') {
                    let (_, end) = read_word(&c, k);
                    k = end;
                }
            }
            Some(';' | '&' | '|' | '\n' | '(' | ')' | '`') => {
                commands.push(Vec::new());
                k += 1;
            }
            _ => {
                let (word, end) = read_word_as(&c, k, true);
                let raw: String = c.get(k..end).unwrap_or_default().iter().collect();
                let descriptor = matches!(c.get(end), Some('<' | '>'))
                    && (raw.chars().all(|ch| ch.is_ascii_digit())
                        || raw.starts_with('{') && raw.ends_with('}'));
                if !descriptor && let Some(command) = commands.last_mut() {
                    command.push((word, raw));
                }
                k = end.max(k + 1);
            }
        }
    }
    commands
}

/// A here-document waiting for its body.
struct Waiting {
    marker: String,
    /// `<<-`: the body's lines and the marker's may start with tabs.
    dash: bool,
    /// Its marker is quoted, so its body is not expanded.
    quoted: bool,
    /// Its command is not a known non-shell.
    read: bool,
}

impl ShellRules {
    /// What a command is given on its input, read as a command, as `bash -c` is (#97), unless the
    /// command is in [`NOT_SHELLS`]: a here-string's word, and a here-document's body. One that
    /// holds an expansion where the shell expands it cannot be read and is refused, and so is a
    /// line whose here-documents cannot be followed (a marker that never comes). The bodies of a
    /// line's here-documents follow it in the operators' order.
    fn fed_to_a_shell(&self, cmd: &str, depth: usize) -> Option<String> {
        // Line continuations joined first, as the shell does, before lines are judged or bodies
        // placed (#97, S26).
        let joined = joined_continuations(cmd);
        let plain = whole_is_plain(&joined);
        let c: Vec<char> = joined.chars().collect();
        let text = |from: usize, to: usize| -> String {
            c.get(from..to).unwrap_or_default().iter().collect()
        };
        let unreadable = || {
            "the guard cannot read what this command is given: write it out, or give it a \
             here-document whose marker is quoted"
                .to_string()
        };
        let unfollowed = || {
            "the guard cannot follow this command's here-documents: end each with its marker"
                .to_string()
        };
        let line_end = |from: usize| {
            c.get(from..)
                .unwrap_or_default()
                .iter()
                .position(|&ch| ch == '\n')
                .map_or(c.len(), |p| from + p)
        };
        let mut waiting: Vec<Waiting> = Vec::new();
        let mut i = 0;
        while i < c.len() {
            if c.get(i) == Some(&'\n') {
                // The bodies, in order, after this line.
                let mut k = i + 1;
                for here in waiting.drain(..) {
                    let mut body = String::new();
                    let mut at = k;
                    let mut found = false;
                    while at < c.len() {
                        let to = line_end(at);
                        let line = text(at, to);
                        let bare = if here.dash {
                            line.trim_start_matches('\t')
                        } else {
                            line.as_str()
                        };
                        at = to + 1;
                        if bare == here.marker {
                            found = true;
                            break;
                        }
                        body.push_str(&line);
                        body.push('\n');
                    }
                    if !found {
                        if here.read {
                            return Some(unfollowed());
                        }
                        continue;
                    }
                    k = at;
                    if !here.read {
                        continue;
                    }
                    if !here.quoted && body.contains(['$', '`']) {
                        return Some(unreadable());
                    }
                    if let Err(reason) = self.check_at(&body, depth + 1) {
                        return Some(reason);
                    }
                }
                i = k.max(i + 1);
                continue;
            }
            let operator = c.get(i) == Some(&'<')
                && c.get(i + 1) == Some(&'<')
                && (i == 0 || c.get(i - 1) != Some(&'<'));
            if !operator {
                i += 1;
                continue;
            }
            let string = c.get(i + 2) == Some(&'<');
            let mut j = i + if string { 3 } else { 2 };
            let dash = !string && c.get(j) == Some(&'-');
            if dash {
                j += 1;
            }
            while matches!(c.get(j), Some(' ' | '\t')) {
                j += 1;
            }
            let (word, end) = read_word(&c, j);
            let raw = text(j, end);
            // Read unless the whole input is one plain command led by a known non-shell (R27a).
            let read = !plain;
            i = end.max(i + 2);
            if string {
                if !read {
                    continue;
                }
                if raw.contains(['$', '`']) {
                    return Some(unreadable());
                }
                if let Err(reason) = self.check_at(&word, depth + 1) {
                    return Some(reason);
                }
                continue;
            }
            if word.is_empty() {
                if read {
                    return Some(unfollowed());
                }
                continue;
            }
            waiting.push(Waiting {
                marker: word,
                dash,
                quoted: raw.contains(['\'', '"', '\\']),
                read,
            });
        }
        // A here-document whose line is the last: its body never comes.
        waiting.iter().any(|h| h.read).then(unfollowed)
    }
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
                r"(?s)\b(?:tee|mv|cp|rm|truncate|chmod|patch|touch|ln|install|dd|rsync|unlink|mkdir|wget|shred|rmdir|sponge|unzip|ed|ex)\b|\bsed\b.*\s(?:-[A-Za-z0-9]*i|--i(?:n(?:-(?:p(?:l(?:a(?:c(?:e)?)?)?)?)?)?)?{OPTION_END})|\b(?:perl|ruby)\b.*\s-[A-Za-z0-9]*i|{GIT}(?:add|mv|rm|checkout|restore|apply|am|reset|stash)\b|{OTHER_WRITERS}"
            ))?,
            merge: re(&format!(
                r"\bgh{OPTS}pr{OPTS}merge\b|pulls/(?:[^/\s\x01]|{EXPANSION})+/merge\b|repos/(?:[^\s\x01]|{EXPANSION})*/merges\b"
            ))?,
            tag: re(&format!(r"{GIT}tag\b"))?,
            release: re(&format!(r"\bgh{OPTS}release\b"))?,
            release_read: re(&format!(r"^{OPTS}(?:view|list)\b"))?,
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
            token: re(r"\b(?:GH_TOKEN|GITHUB_TOKEN)\b")?,
            token_names: re(r"\$\{!([A-Za-z_][A-Za-z0-9_]*)[*@]\}")?,
            gh_run: re(
                r#"(?:^|[;&|\n(`{])[ \t]*(?:[^\s;&|()`'"$<>{}=\\]*/)?gh(?:[ \t]|\\\n)+run(?:[ \t]|\\\n)+$"#,
            )?,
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
    /// ([`Text`]) (#97). The work is linear unless a quote or an expansion is still open at the
    /// later pushes (`git push "$(` repeated); then it still grows with the square, and a long
    /// enough line fails closed at the guard's deadline.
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

/// What [`ansi_c`] writes for an escape bash turns into bytes that are no character (a surrogate,
/// or a value past U+10FFFF, from `\u` or `\U`).
const UNREADABLE: char = '\u{FFFD}';

/// Whether a `$'…'` of `command`, wherever it is (inside other quotes too, so it may refuse more
/// than bash would read so), decodes to [`UNREADABLE`]: the guard cannot tell what word bash makes
/// of it, so the command is refused (#97, #111; the security review of the second #111 fix). A
/// literal U+FFFD inside a `$'…'` is refused the same way.
fn unreadable_ansi_c(command: &str) -> bool {
    let c: Vec<char> = command.chars().collect();
    let mut i = 0;
    while i + 1 < c.len() {
        if c.get(i) == Some(&'$') && c.get(i + 1) == Some(&'\'') {
            let mut w = String::new();
            let end = ansi_c(&c, i + 2, &mut w);
            if w.contains(UNREADABLE) {
                return true;
            }
            i = end.max(i + 2);
        } else {
            i += 1;
        }
    }
    false
}

/// The text of a `$'…'` from `from`, just after its opening quote, decoded into `w` as bash
/// decodes it; returns where the word goes on, after the closing quote.
///
/// As bash does, the closing quote is found first: each backslash is skipped with the character
/// after it, up to a quote not so skipped; only that span is decoded, and the word always goes on
/// after that quote, whatever the escapes inside it read (#97, #111; final fix wave, the security
/// review of the first #111 fix). Within the span, as checked with /bin/bash's `printf %s`:
/// - a decoded NUL ends what the part adds; the rest of the span is dropped and the word goes on
///   after the quote (`$'ba\0x'sh` and `$'bash\0x'` both give `bash`; ruling R35);
/// - an octal escape takes up to three digits, kept to 8 bits (`\400` is a NUL, `\542` is `b`);
/// - `\x` takes up to two hex digits, or in `\x{…}` every hex digit up to an optional `}`, kept to
///   8 bits (`\x{62}` is `b`, `\x{0}` and `\x{}` are a NUL);
/// - `\u` and `\U` take up to four and eight hex digits: a value of 0x80000000 or more adds
///   nothing and the part goes on (`$'ba\Uffffffffsh'` is `bash`); a surrogate or a value past
///   U+10FFFF, which bash writes as bytes that are no character, is [`UNREADABLE`], and a command
///   holding one is refused ([`unreadable_ansi_c`]);
/// - `\c` takes the next character as a control character (`\c\\` is one character, 0x1c,
///   both backslashes read; `\c\'` reads one backslash and keeps the quote; `\c?` is DEL); a `\c`
///   at the span's end is kept as written.
fn ansi_c(c: &[char], from: usize, w: &mut String) -> usize {
    // The closing quote, found as bash finds it.
    let mut end = from;
    while let Some(&ch) = c.get(end) {
        match ch {
            '\\' => end += 2,
            '\'' => break,
            _ => end += 1,
        }
    }
    let end = end.min(c.len());
    let span = c.get(from..end).unwrap_or(&[]);
    let after = (end + 1).min(c.len());
    // Up to `most` digits of `radix` from `i`, kept to 8 bits when `byte`, as a character; `None`
    // when there is none.
    let number = |i: &mut usize, radix: u32, most: usize, byte: bool| -> Option<u32> {
        let mut n: u32 = 0;
        let mut read = 0;
        while read < most {
            match span.get(*i).and_then(|d| d.to_digit(radix)) {
                Some(d) => {
                    n = n.wrapping_mul(radix).wrapping_add(d);
                    *i += 1;
                    read += 1;
                }
                None => break,
            }
        }
        (read > 0).then_some(if byte { n & 0xff } else { n })
    };
    let mut i = 0;
    while let Some(&ch) = span.get(i) {
        i += 1;
        let decoded: Option<char> = if ch != '\\' {
            Some(ch)
        } else {
            let Some(&e) = span.get(i) else {
                // A lone backslash at the end (an unclosed part): kept as written.
                w.push(ch);
                break;
            };
            i += 1;
            let d = match e {
                'a' => Some('\u{7}'),
                'b' => Some('\u{8}'),
                'e' | 'E' => Some('\u{1b}'),
                'f' => Some('\u{c}'),
                'n' => Some('\n'),
                'r' => Some('\r'),
                't' => Some('\t'),
                'v' => Some('\u{b}'),
                '\\' | '\'' | '"' | '?' => Some(e),
                '0'..='7' => {
                    i -= 1;
                    number(&mut i, 8, 3, true).and_then(char::from_u32)
                }
                'x' if span.get(i) == Some(&'{') => {
                    i += 1;
                    let n = number(&mut i, 16, usize::MAX, true).unwrap_or(0);
                    if span.get(i) == Some(&'}') {
                        i += 1;
                    }
                    char::from_u32(n)
                }
                'x' => number(&mut i, 16, 2, true).and_then(char::from_u32),
                'u' | 'U' => {
                    let most = if e == 'u' { 4 } else { 8 };
                    match number(&mut i, 16, most, false) {
                        // No digit: kept as written.
                        None => None,
                        // 0x80000000 or more: bash adds nothing, and the part goes on.
                        Some(n) if n >= 0x8000_0000 => continue,
                        // A surrogate, or past U+10FFFF: bash writes bytes that are no
                        // character; the word is marked unreadable, and the command refused.
                        Some(n) => Some(char::from_u32(n).unwrap_or(UNREADABLE)),
                    }
                }
                'c' => match span.get(i).copied() {
                    // At the span's end: kept as written.
                    None => None,
                    Some(x) => {
                        i += 1;
                        // `\c\\` is the control character of a backslash, both backslashes
                        // read (`\c\'` reads one: the quote stays a character).
                        if x == '\\' && span.get(i) == Some(&'\\') {
                            i += 1;
                        }
                        if x == '?' {
                            Some('\u{7f}')
                        } else {
                            char::from_u32(u32::from(x) & 0x1f)
                        }
                    }
                },
                _ => None,
            };
            if d.is_none() {
                w.push(ch);
                w.push(e);
                continue;
            }
            d
        };
        match decoded {
            // A NUL: nothing more of this part; the word goes on after the quote.
            Some('\0') => return after,
            Some(d) => w.push(d),
            None => {}
        }
    }
    after
}

/// One shell word from `start`: up to unquoted whitespace or a shell operator.
/// Quotes and backslashes are removed; `$'…'` and `$"…"` count as quotes.
fn read_word(c: &[char], start: usize) -> (String, usize) {
    read_word_as(c, start, false)
}

/// [`read_word`], with `$'…'`'s escapes decoded as bash does (`\x62`, `\163`, `\u0062`) when
/// `ansi` (#97, round 4).
fn read_word_as(c: &[char], start: usize, ansi: bool) -> (String, usize) {
    let mut w = String::new();
    let mut i = start;
    while let Some(&ch) = c.get(i) {
        match ch {
            ' ' | '\t' | '\n' | ';' | '|' | '&' | '<' | '>' | '(' | ')' => break,
            '$' if ansi && c.get(i + 1) == Some(&'\'') => {
                i = ansi_c(c, i + 2, &mut w);
            }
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

/// Rule 4: `git tag`, pushing tags, `git update-ref` on a tag, `gh release` other than
/// `gh release view` and `gh release list`.
fn tags_and_releases(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    let push_tags = text.pushes.iter().any(|a| re.push_tags.is_match(a));
    let update_tag = re.update_ref.is_match(cmd) && cmd.contains("refs/tags/");
    let release = re.release.find_iter(cmd).any(|found| {
        !cmd.get(found.end()..)
            .is_some_and(|rest| re.release_read.is_match(rest))
    });
    (re.tag.is_match(cmd) || push_tags || update_tag || release)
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

/// Rule 13 (0.3.0, #97): the session's GitHub token named, as a word (`$GH_TOKEN`,
/// `${GITHUB_TOKEN}`, `printenv GH_TOKEN`) or by a prefix that lists it (`${!GH_*}`). GitHub is
/// reached through gh, whose commands the guard reads; a program that reads its own environment
/// is a limit (docs/06-safety.md).
fn the_tokens_names(re: &ShellRules, text: &Text) -> Option<String> {
    let cmd = text.cmd;
    let lists = re.token_names.captures_iter(cmd).any(|c| {
        c.get(1).is_some_and(|prefix| {
            ["GH_TOKEN", "GITHUB_TOKEN"]
                .iter()
                .any(|name| name.starts_with(prefix.as_str()))
        })
    });
    if cmd.contains("RIPGREP_CONFIG_PATH") {
        return Some(
            "RIPGREP_CONFIG_PATH is refused: rg would read options from a file the guard never \
             sees"
                .to_string(),
        );
    }
    (re.token.is_match(cmd) || lists).then(|| {
        "the session's GitHub token is not for commands to name: reach GitHub through gh, whose \
         commands the guard reads"
            .to_string()
    })
}

/// `xargs`, `parallel` and `find -exec`, `-execdir`, `-ok` or `-okdir` may run only the programs
/// in [`RUNNER_ALLOWED`], which only read (#97): what they run takes words from their input or
/// the files found, which the guard never sees. A wrapper (`env`, `timeout`, `sudo`), a
/// placeholder, an expansion, an unknown program, an option the guard cannot read, and
/// `parallel` with no command (it runs its arguments) are refused. `xargs` with no command runs
/// `echo`.
fn runners_command(reading: &Reading) -> Option<String> {
    let refuse = |what: &str| {
        format!(
            "{what} may run only {}: the program it runs takes words the guard never sees",
            RUNNER_ALLOWED.join(", ")
        )
    };
    let allowed = |text: &str, unreadable: bool| {
        !unreadable && RUNNER_ALLOWED.contains(&text.rsplit('/').next().unwrap_or_default())
    };
    let mut words = reading.words().peekable();
    while let Some(token) = words.next() {
        let Token::Word { text, .. } = &token else {
            continue;
        };
        let name = text.rsplit('/').next().unwrap_or_default();
        if name == "find" {
            // Each action's program, and every word of the action up to its `;` or `+`, which
            // ends it: every action of the find is checked (#97, R27d).
            let mut program_next = false;
            let mut in_action = false;
            while let Some(Token::Word {
                text, unreadable, ..
            }) = words.peek()
            {
                let (text, unreadable) = (text.clone(), *unreadable);
                words.next();
                if program_next {
                    if !allowed(&text, unreadable) {
                        return Some(refuse("find -exec"));
                    }
                    program_next = false;
                    in_action = true;
                    continue;
                }
                if in_action {
                    if text == ";" || text == "+" {
                        in_action = false;
                    } else if unreadable {
                        return Some(refuse("find -exec"));
                    }
                    continue;
                }
                if matches!(text.as_str(), "-exec" | "-execdir" | "-ok" | "-okdir") {
                    program_next = true;
                }
            }
            if program_next {
                return Some(refuse("find -exec"));
            }
            continue;
        }
        let parallel = name == "parallel";
        if name != "xargs" && !parallel {
            continue;
        }
        let what = if parallel { "parallel" } else { "xargs" };
        // Its options, then its command: the first word that is no option or option's value.
        let mut value_next = false;
        let mut command = None;
        while let Some(Token::Word {
            text, unreadable, ..
        }) = words.peek()
        {
            let (text, unreadable) = (text.clone(), *unreadable);
            words.next();
            if std::mem::replace(&mut value_next, false) {
                continue;
            }
            if parallel && text.starts_with(":::") {
                break;
            }
            if text.starts_with('-') && text != "-" {
                let joined = text.contains('=')
                    || RUNNER_VALUED
                        .iter()
                        .any(|o| !o.starts_with("--") && text != *o && text.starts_with(o));
                let flag = RUNNER_FLAGS.contains(&text.as_str())
                    || text.starts_with("-i")
                    || text.starts_with("-e");
                if RUNNER_VALUED.contains(&text.as_str()) {
                    value_next = true;
                } else if !joined && !flag {
                    return Some(refuse(what));
                }
                continue;
            }
            command = Some((text, unreadable));
            break;
        }
        match command {
            Some((text, unreadable)) if !allowed(&text, unreadable) => return Some(refuse(what)),
            None if parallel => return Some(refuse(what)),
            _ => {}
        }
        // A word of its reader's that cannot be read may be an option that runs a program (R27e).
        while let Some(Token::Word {
            text, unreadable, ..
        }) = words.peek()
        {
            if parallel && text.starts_with(":::") {
                break;
            }
            if *unreadable {
                return Some(refuse(what));
            }
            words.next();
        }
    }
    None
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

/// The gh commands a session may run (#97; the owner's list of 2026-12-18): each group with its
/// subcommands, and an empty list where any may follow (`search`) or none does (`status`). `gh api`
/// has rules of its own ([`gh_api`]); every other command is refused.
const GH_ALLOWED: [(&str, &[&str]); 13] = [
    (
        "pr",
        &[
            "view", "list", "checks", "diff", "status", "create", "comment", "edit", "ready",
        ],
    ),
    (
        "issue",
        &["view", "list", "status", "create", "comment", "edit"],
    ),
    ("run", &["view", "list", "watch"]),
    ("workflow", &["view", "list"]),
    ("label", &["list", "create"]),
    ("release", &["view", "list"]),
    ("repo", &["view"]),
    ("search", &[]),
    ("status", &[]),
    ("auth", &["status"]),
    ("alias", &["list"]),
    ("version", &[]),
    ("help", &[]),
];
/// The groups in which some subcommand's `-h` is not help but a value's option (`--hostname` in
/// `gh auth`, gh 2.46.0's manual pages).
const GH_H_IS_NOT_HELP: [&str; 3] = ["auth", "config", "repo"];
/// Every group of gh 2.46.0 (its manual pages), with `co`, its own alias of `pr checkout`.
const GH_GROUPS: [&str; 30] = [
    "alias",
    "api",
    "auth",
    "browse",
    "cache",
    "co",
    "codespace",
    "completion",
    "config",
    "extension",
    "gist",
    "gpg-key",
    "help",
    "issue",
    "label",
    "org",
    "pr",
    "project",
    "release",
    "repo",
    "ruleset",
    "run",
    "search",
    "secret",
    "ssh-key",
    "status",
    "variable",
    "version",
    "workflow",
    "attestation",
];
/// Every subcommand of the groups in [`GH_ALLOWED`] that have a list (gh 2.46.0's manual pages).
const GH_SUBCOMMANDS: [(&str, &[&str]); 9] = [
    (
        "pr",
        &[
            "checkout", "checks", "close", "comment", "create", "diff", "edit", "list", "lock",
            "merge", "ready", "reopen", "review", "status", "unlock", "view",
        ],
    ),
    (
        "issue",
        &[
            "close", "comment", "create", "delete", "develop", "edit", "list", "lock", "pin",
            "reopen", "status", "transfer", "unlock", "unpin", "view",
        ],
    ),
    (
        "run",
        &[
            "cancel", "delete", "download", "list", "rerun", "view", "watch",
        ],
    ),
    ("workflow", &["disable", "enable", "list", "run", "view"]),
    ("label", &["clone", "create", "delete", "edit", "list"]),
    (
        "release",
        &[
            "create",
            "delete",
            "delete-asset",
            "download",
            "edit",
            "list",
            "upload",
            "view",
        ],
    ),
    (
        "repo",
        &[
            "archive",
            "clone",
            "create",
            "delete",
            "deploy-key",
            "edit",
            "fork",
            "list",
            "rename",
            "set-default",
            "sync",
            "unarchive",
            "view",
        ],
    ),
    (
        "auth",
        &[
            "login",
            "logout",
            "refresh",
            "setup-git",
            "status",
            "switch",
            "token",
        ],
    ),
    ("alias", &["delete", "import", "list", "set"]),
];

/// How the allow list reads a gh command's words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Parse {
    /// The careful reading's words: each option, value and path as gh gets it.
    Strict,
    /// The blunt reading's: a quoted value is split into words, so the group and the subcommand
    /// are the first words that are one, options are not known by their place, and a write
    /// needs one listed path among its words.
    Lenient,
}
/// The writes `gh api` may make, as a method and a path after `repos/<owner>/<repo>/`, `<n>` a
/// number.
const GH_API_WRITES: [(&str, &str); 8] = [
    ("POST", "issues"),
    ("POST", "issues/<n>/comments"),
    ("POST", "issues/<n>/labels"),
    ("POST", "issues/<n>/sub_issues"),
    ("POST", "labels"),
    ("POST", "pulls"),
    ("PATCH", "issues/<n>"),
    ("PATCH", "pulls/<n>"),
];
/// The options of `gh api` that take a value, long and short (gh 2.46.0's manual page).
/// `-R`/`--repo` is not an option of `gh api`: gh refuses it there with an error, and sends
/// nothing. It is listed so that the guard skips its value as it does before any other
/// subcommand (`gh -R o/r api …`), rather than read that value as the path.
const GH_API_VALUED: [(&str, Option<char>); 11] = [
    ("repo", Some('R')),
    ("method", Some('X')),
    ("field", Some('F')),
    ("raw-field", Some('f')),
    ("input", None),
    ("header", Some('H')),
    ("jq", Some('q')),
    ("template", Some('t')),
    ("hostname", None),
    ("preview", Some('p')),
    ("cache", None),
];
/// Its options that take none.
const GH_API_FLAGS: [(&str, Option<char>); 6] = [
    ("include", Some('i')),
    ("paginate", None),
    ("slurp", None),
    ("silent", None),
    ("verbose", None),
    ("help", Some('h')),
];

const GH_UNREADABLE: &str =
    "the guard cannot read which gh command this is: write the subcommand out as a plain word";
const GH_MUTATION: &str = "GraphQL mutations are refused: use the gh command (gh pr ready) or \
     a REST write on the paths /usr/share/doc/factoryctl/docs/06-safety.md lists";
const GH_LED: &str = "the guard reads a gh command only as the first word of its command: run \
     gh itself, not through another program (xargs, find -exec, timeout), which could give it \
     words the guard never sees";
const GH_TOKEN_SHOWN: &str = "gh auth status --show-token prints the session's token: leave it out";
const GH_OVERRIDE: &str =
    "a method override is refused: give the method with -X, as the guard reads it";
const GH_QUERY_UNREAD: &str =
    "the guard cannot read this GraphQL query: write the query out (-f query='…')";
const GH_CLOSING: &str = "closing an issue or a pull request is the owner's";
const GH_LABELS: &str = "removing labels is refused: add them with gh issue edit --add-label, or \
     gh api -X POST repos/<owner>/<repo>/issues/<n>/labels";
const GH_BASE: &str = "a pull request's base is set when it is created, to the build's \
     integration branch, and only the owner changes it";

/// A word of a [`Reading`], as the allow list reads it.
#[derive(Debug)]
struct GhWord {
    text: String,
    /// It holds an expansion, a brace list or an escape, or it is cut.
    unreadable: bool,
}

impl GhWord {
    fn is(&self, text: &str) -> bool {
        !self.unreadable && self.text == text
    }

    /// `--help`, or `-h` where it is help.
    fn is_help(&self, group: Option<&str>) -> bool {
        self.is("--help")
            || (self.is("-h") && !group.is_some_and(|g| GH_H_IS_NOT_HELP.contains(&g)))
    }
}

/// The allow list for `gh` (#97): every word that names `gh`, in the careful or the blunt reading,
/// starts a gh command that has to be on the list. Like rule 12, it reads a word wherever it
/// stands, so `bash -c 'gh …'` is read too; in the careful reading a `gh` after another word of
/// its command (`xargs gh …`, `timeout 9 gh …`) is refused.
fn gh_allow_list(reading: &Reading, parse: Parse) -> Option<String> {
    let mut words: Vec<GhWord> = Vec::new();
    for token in reading.words().chain([Token::End]) {
        match token {
            Token::Word {
                text,
                unreadable,
                cut,
            } => words.push(GhWord {
                text,
                unreadable: unreadable || cut,
            }),
            Token::End => {
                let refused = words.iter().enumerate().find_map(|(at, word)| {
                    let after = words.get(at + 1..).unwrap_or_default();
                    // `at > 0`: another word stands before it, which may give it arguments.
                    GH.is_named_by(&word.text)
                        .then(|| gh_command(after, parse, at > 0).err())
                        .flatten()
                });
                if refused.is_some() {
                    return refused;
                }
                words.clear();
            }
        }
    }
    None
}

/// The refusal of a gh command that is not on the list, naming those that are.
fn gh_not_allowed(group: &str, sub: Option<&str>) -> String {
    let shown = |w: &str| w.chars().take(40).collect::<String>();
    let command = match sub {
        Some(sub) => format!("gh {} {}", shown(group), shown(sub)),
        None => format!("gh {}", shown(group)),
    };
    let allowed: Vec<String> = GH_ALLOWED
        .iter()
        .map(|(g, subs)| match subs {
            [] => g.to_string(),
            subs => format!("{g} {}", subs.join("|")),
        })
        .collect();
    format!(
        "{command} is not one of the gh commands a session may run: {}, and gh api (reads, and \
         the writes /usr/share/doc/factoryctl/docs/06-safety.md lists)",
        allowed.join(", ")
    )
}

/// The options before a group or a subcommand: skips them and gives the word after them, or
/// `None` when the command ends first. An option whose value may or may not be the next word, or
/// that cannot be read, refuses.
fn gh_skip_options<'a>(rest: &mut &'a [GhWord]) -> Result<Option<&'a GhWord>, String> {
    while let Some((word, more)) = rest.split_first() {
        *rest = more;
        if !word.text.starts_with('-') || word.text == "-" {
            return Ok(Some(word));
        }
        // The option's own name: up to a `=`, or its first letter.
        let name = match word.text.strip_prefix("--") {
            Some(long) => long.split('=').next().unwrap_or_default(),
            None => word.text.get(..2).unwrap_or(&word.text),
        };
        if word.unreadable && has_expansion(name) {
            return Err(GH_UNREADABLE.to_string());
        }
        match GH.after_option(&word.text) {
            Next::Word => {}
            Next::Value => *rest = rest.get(1..).unwrap_or_default(),
            Next::Either => {
                return Err(format!(
                    "the guard cannot read the gh option {}: write the subcommand first",
                    word.text.chars().take(40).collect::<String>()
                ));
            }
        }
    }
    Ok(None)
}

/// It may hold an expansion or a brace list.
fn has_expansion(text: &str) -> bool {
    text.contains(['$', '`', '{', '\\'])
}

/// A gh command, from the words after `gh`.
fn gh_command(words: &[GhWord], parse: Parse, led: bool) -> Result<(), String> {
    // After another word of its command (`xargs gh`, `find -exec gh`, `timeout 9 gh`), that program
    // may give it words the guard never sees.
    if parse == Parse::Strict && led {
        return Err(GH_LED.to_string());
    }
    let mut rest = words;
    // A help flag, or `--version`, as the last word only prints: `-h` is a value's option in
    // some subcommands (`gh auth -h <host> logout`), so anywhere else the command is still read.
    if let [word] = rest
        && (word.is_help(None) || word.is("--version"))
    {
        return Ok(());
    }
    let before = words.len();
    let group = match parse {
        Parse::Strict => gh_skip_options(&mut rest)?,
        Parse::Lenient => gh_first_of(&mut rest, &GH_GROUPS),
    };
    let Some(group) = group else {
        // Alone, it prints help. The blunt reading loses a quoted word after `gh`
        // (`"see gh <command>"`), and a redirection after it is no word (`` `gh <command>` `` in a
        // here-document).
        return Ok(());
    };
    if group.unreadable {
        return Err(GH_UNREADABLE.to_string());
    }
    if group.text == "api" {
        // gh reads the options before `api` as its own (`gh -X DELETE api …`).
        let options = words
            .get(..before.saturating_sub(rest.len() + 1))
            .unwrap_or_default();
        return gh_api(options.iter().chain(rest).collect(), parse);
    }
    let group = group.text.as_str();
    if let [word] = rest
        && word.is_help(None)
    {
        return Ok(());
    }
    // Wherever the option stands (`gh auth -t status`), before the subcommand is known.
    if group == "auth" && words.iter().any(shows_the_token) {
        return Err(GH_TOKEN_SHOWN.to_string());
    }
    let Some((_, subs)) = GH_ALLOWED.iter().find(|(g, _)| *g == group) else {
        return Err(gh_not_allowed(group, None));
    };
    if subs.is_empty() {
        return Ok(());
    }
    let sub = match parse {
        Parse::Strict => gh_skip_options(&mut rest)?,
        Parse::Lenient => {
            let all = GH_SUBCOMMANDS
                .iter()
                .find(|(g, _)| *g == group)
                .map(|(_, all)| *all)
                .unwrap_or(subs);
            gh_first_of(&mut rest, all)
        }
    };
    let Some(sub) = sub else {
        return Ok(());
    };
    if sub.unreadable {
        return Err(GH_UNREADABLE.to_string());
    }
    let sub = sub.text.as_str();
    if let [word] = rest
        && word.is_help(Some(group))
    {
        return Ok(());
    }
    if !subs.contains(&sub) {
        return Err(gh_not_allowed(group, Some(sub)));
    }
    if sub == "edit" {
        // The labels are only added, and a pull request's base is set when it is created.
        for word in rest {
            let t = word.text.as_str();
            if t == "--remove-label" || t.starts_with("--remove-label=") {
                return Err(GH_LABELS.to_string());
            }
            let base = t == "--base" || t.starts_with("--base=") || t.starts_with("-B");
            if group == "pr" && base {
                return Err(GH_BASE.to_string());
            }
        }
    }
    Ok(())
}

/// `--show-token`, or a cluster of short options holding `-t` (`-t`, `-ht`).
fn shows_the_token(word: &GhWord) -> bool {
    let t = word.text.as_str();
    t == "--show-token"
        || t.starts_with("--show-token=")
        || (t.starts_with('-') && !t.starts_with("--") && t.contains('t'))
}

/// The first word of `rest` that is one of `names`, or a word that is neither an option nor a
/// known option's value and cannot be read; `rest` goes on after it.
fn gh_first_of<'a>(rest: &mut &'a [GhWord], names: &[&str]) -> Option<&'a GhWord> {
    let mut value = false;
    while let Some((word, more)) = rest.split_first() {
        *rest = more;
        let option = word.text.starts_with('-');
        if !std::mem::replace(
            &mut value,
            option && GH.after_option(&word.text) == Next::Value,
        ) && ((word.unreadable && !option) || names.contains(&word.text.as_str()))
        {
            return Some(word);
        }
    }
    None
}

/// A field of `gh api`.
#[derive(Debug)]
struct GhField {
    /// Its name, without a `[…]` after it; `None` when it cannot be read.
    key: Option<String>,
    /// Its value; `None` when it cannot be read, or comes from a file (`-F key=@file`).
    value: Option<String>,
}

impl GhField {
    /// `key=value`, as `word` gives it after `-f` (`typed` false) or `-F`.
    fn read(text: &str, unreadable: bool, typed: bool) -> GhField {
        // Without a `=` there is no value to read (`-f query`).
        let (key, value, has_value) = match text.split_once('=') {
            Some((key, value)) => (key, value, true),
            None => (text, "", false),
        };
        let base = key.split('[').next().unwrap_or_default();
        // An escape leaves digits where a letter was (`$'\x73tate'` reads `x73tate`), so a name
        // of letters and `_` alone, in a word that cannot be read, is the name the shell gives.
        let plain = !base.is_empty()
            && base.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
            && key
                .get(base.len()..)
                .is_some_and(|rest| rest.is_empty() || rest == "[]");
        GhField {
            key: (!unreadable || plain).then(|| base.to_string()),
            value: (has_value && !unreadable && !(typed && value.starts_with('@')))
                .then(|| value.to_string()),
        }
    }
}

/// `gh api`, from the words after `api` and the options before it. A read (GET) may go anywhere;
/// a write only where [`GH_API_WRITES`] says, never closing, removing labels or changing a base;
/// GraphQL only without a mutation.
fn gh_api(words: Vec<&GhWord>, parse: Parse) -> Result<(), String> {
    let cannot_read_option = |text: &str| {
        format!(
            "the guard cannot read the gh api option {}: write it out",
            text.chars().take(40).collect::<String>()
        )
    };
    // `None` for a method that cannot be read.
    let mut methods: Vec<Option<String>> = Vec::new();
    let mut fields: Vec<GhField> = Vec::new();
    let mut input = false;
    // A mutation, in any word and any case, wherever the call goes and whatever its method
    // (#97, S19): no position has to decide it.
    if words
        .iter()
        .any(|w| w.text.to_ascii_lowercase().contains("mutation"))
    {
        return Err(GH_MUTATION.to_string());
    }
    let mut paths: Vec<&GhWord> = Vec::new();
    // The blunt reading splits a quoted value into words. Only the `query` field's later words,
    // up to the next option, are taken as its value: they stay paths, but are no leftovers. Any
    // other field whose value splits into more than one word is marked (R27c).
    let mut leftovers: Vec<&GhWord> = Vec::new();
    let mut in_value = false;
    let mut after_field = false;
    let mut other_split = false;
    let mut rest = words.as_slice();
    while let Some((word, more)) = rest.split_first() {
        rest = more;
        let text = word.text.as_str();
        if text.starts_with('-') && text != "-" {
            in_value = false;
            after_field = false;
        }
        // The option's name, and its value if joined to it.
        let (name, joined): (&str, Option<&str>) = if let Some(long) = text.strip_prefix("--") {
            if long.is_empty() {
                // `--`: the rest are not options.
                paths.extend(rest.iter().copied());
                break;
            }
            if word.unreadable && has_expansion(long.split('=').next().unwrap_or_default()) {
                return Err(cannot_read_option(text));
            }
            let (name, value) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            let Some(name) = GH_API_VALUED
                .iter()
                .chain(&GH_API_FLAGS)
                .map(|(n, _)| *n)
                .find(|n| *n == name)
            else {
                match parse {
                    Parse::Strict => return Err(cannot_read_option(text)),
                    Parse::Lenient => continue,
                }
            };
            (name, value)
        } else if let Some(short) = text.strip_prefix('-').filter(|s| !s.is_empty()) {
            // Flags, then at most one option with a value, joined or the next word.
            let mut found = None;
            for (at, letter) in short.char_indices() {
                if GH_API_FLAGS.iter().any(|(_, s)| *s == Some(letter)) {
                    continue;
                }
                let Some((name, _)) = GH_API_VALUED.iter().find(|(_, s)| *s == Some(letter)) else {
                    match parse {
                        Parse::Strict => return Err(cannot_read_option(text)),
                        Parse::Lenient => break,
                    }
                };
                let after = short.get(at + letter.len_utf8()..).unwrap_or_default();
                if word.unreadable && has_expansion(short.get(..at).unwrap_or_default()) {
                    return Err(cannot_read_option(text));
                }
                // pflag reads `-X=DELETE` as `-X DELETE`.
                let after = after.strip_prefix('=').unwrap_or(after);
                found = Some((*name, (!after.is_empty()).then_some(after)));
                break;
            }
            if word.unreadable && found.is_none() {
                return Err(cannot_read_option(text));
            }
            match found {
                Some(found) => found,
                None => continue,
            }
        } else {
            paths.push(word);
            if after_field {
                other_split = true;
            } else if !in_value {
                leftovers.push(word);
            }
            continue;
        };
        if GH_API_FLAGS.iter().any(|(n, _)| *n == name) {
            continue;
        }
        // The value: joined, or the next word. A missing one cannot be read.
        let (value, unreadable) = match joined {
            Some(value) => (value.to_string(), word.unreadable),
            None => match rest.split_first() {
                Some((next, more)) => {
                    rest = more;
                    (next.text.clone(), next.unreadable)
                }
                None => (String::new(), true),
            },
        };
        in_value = false;
        after_field = false;
        match name {
            "method" => methods.push((!unreadable).then(|| value.to_ascii_uppercase())),
            "field" | "raw-field" => {
                let field = GhField::read(&value, unreadable, name == "field");
                let query = field.key.as_deref() == Some("query");
                in_value = parse == Parse::Lenient && query;
                after_field = parse == Parse::Lenient && !query;
                fields.push(field);
            }
            "input" => input = true,
            "header" if overrides_the_method(&value, unreadable) => {
                return Err(GH_OVERRIDE.to_string());
            }
            _ => {}
        }
    }
    if fields.iter().any(|f| f.key.as_deref() == Some("_method")) {
        return Err(GH_OVERRIDE.to_string());
    }
    if methods.iter().any(Option::is_none) {
        return Err(
            "the guard cannot read the method of this gh api call: write it out (-X POST)"
                .to_string(),
        );
    }
    let mut methods: Vec<String> = methods.into_iter().flatten().collect();
    if methods.is_empty() {
        let method = if fields.is_empty() && !input {
            "GET"
        } else {
            "POST"
        };
        methods.push(method.to_string());
    }
    // GraphQL by its path (`graphql`, `/graphql`, its full address), whatever the method; and a
    // query that cannot be read is refused also where the path cannot be read.
    // An encoded `/`, `?`, `#`, `;` or `.` could move where GitHub cuts the path (#97, S16).
    if paths.iter().any(|p| {
        let lower = p.text.to_ascii_lowercase();
        ["%2f", "%3f", "%23", "%3b", "%2e"]
            .iter()
            .any(|e| lower.contains(e))
    }) {
        return Err(
            "a gh api path with an encoded /, ?, #, ; or . is refused: write the path plainly"
                .to_string(),
        );
    }
    // Exactly `graphql` is GraphQL; any other path that names `graphql` is refused as
    // ambiguous, so that a REST write never reaches the GraphQL checks alone (#97, S12, S16). The
    // blunt reading splits a quoted value into words, so there every path word is judged, and a
    // GraphQL call with a REST path among its words is refused too (S17).
    let ambiguous = || {
        "this gh api path names graphql but is not the GraphQL path: write graphql, or a REST \
         path that does not name it"
            .to_string()
    };
    if paths.iter().any(|p| graphql_kind(p) == Some(false)) {
        return Err(ambiguous());
    }
    // GraphQL only when its path is exactly graphql; beside another path it is ambiguous (S18).
    // In the blunt reading every path word is judged (S19), and beside graphql only the query's
    // split words are exempt; every other word must be plainly graphql (bare `gists`, `user`,
    // `markdown` and all else are refused), and no other field's value may split (R27c).
    let named = paths.iter().any(|p| graphql_kind(p) == Some(true));
    // In the strict reading no other path may stand beside it. In the blunt one, every word
    // that is no field's split value must be plainly graphql: cut at `?` or `#`, trimmed of `/`,
    // in any case, and holding none of `?`, `#`, `.` or `%` (S23).
    let plainly_graphql = |p: &&GhWord| {
        let bare = p.text.split(['?', '#']).next().unwrap_or_default();
        !p.unreadable
            && !p.text.contains(['?', '#', '.', '%'])
            && bare.trim_matches('/').eq_ignore_ascii_case("graphql")
    };
    let ambiguous_beside = match parse {
        Parse::Strict => paths.iter().any(|p| graphql_kind(p) != Some(true)),
        Parse::Lenient => {
            other_split || leftovers.is_empty() || !leftovers.iter().all(plainly_graphql)
        }
    };
    if named && ambiguous_beside {
        return Err(ambiguous());
    }
    // S24: in the blunt reading, beside a word naming graphql, no path word, a value's words
    // included, may hold a `/`, have a REST write's shape, or be unreadable.
    let rest_like = |p: &&GhWord| {
        graphql_kind(p) != Some(true)
            && (p.unreadable || p.text.contains('/') || gh_api_shape(&p.text).is_some())
    };
    if named && parse == Parse::Lenient && paths.iter().any(rest_like) {
        return Err(ambiguous());
    }
    let graphql = named;
    // A query that cannot be read, wherever it goes.
    if fields
        .iter()
        .any(|f| f.key.as_deref() == Some("query") && f.value.is_none())
    {
        return Err(GH_QUERY_UNREAD.to_string());
    }
    if graphql {
        if !methods.iter().all(|m| m == "GET" || m == "POST") {
            return Err("GraphQL is read with GET or POST only".to_string());
        }
        return gh_graphql(&fields, input);
    }
    if parse == Parse::Strict && paths.len() > 1 && paths.iter().any(|p| p.unreadable) {
        return Err(
            "the guard cannot read which path this gh api call has: write each word out"
                .to_string(),
        );
    }
    if methods.iter().all(|m| m == "GET") {
        return Ok(());
    }
    if input {
        return Err(
            "the guard cannot read a body given with --input: give each field with -f or -F \
             (a value can come from a file: -F body=@file)"
                .to_string(),
        );
    }
    let unreadable_path = || {
        "the guard cannot read the path of this gh api write: write the path out, or use \
         repos/{owner}/{repo}/…, which gh fills in from the checkout"
            .to_string()
    };
    let writes = |path: &GhWord| {
        gh_api_shape(&path.text).filter(|shape| {
            !path.unreadable
                && methods
                    .iter()
                    .all(|m| GH_API_WRITES.contains(&(m.as_str(), *shape)))
        })
    };
    let shape = match (parse, paths.as_slice()) {
        (Parse::Strict, [path]) if path.unreadable => return Err(unreadable_path()),
        (Parse::Strict, [path]) => writes(path),
        (Parse::Strict, _) => {
            return Err(
                "a gh api write names one path: the guard cannot read which this is".to_string(),
            );
        }
        (Parse::Lenient, paths) => match paths.iter().find_map(|p| writes(p)) {
            Some(shape) => Some(shape),
            None if paths.iter().any(|p| p.unreadable) => return Err(unreadable_path()),
            None => None,
        },
    };
    let Some(shape) = shape else {
        return Err(gh_api_writes());
    };
    let patch = methods.iter().any(|m| m == "PATCH");
    for field in &fields {
        let Some(key) = &field.key else {
            return Err(
                "the guard cannot read the name of a gh api field: write it out".to_string(),
            );
        };
        match key.as_str() {
            "state"
                if field
                    .value
                    .as_ref()
                    .is_none_or(|v| !v.eq_ignore_ascii_case("open")) =>
            {
                return Err(GH_CLOSING.to_string());
            }
            "labels" if patch => return Err(GH_LABELS.to_string()),
            "base" if patch && shape == "pulls/<n>" => return Err(GH_BASE.to_string()),
            _ => {}
        }
    }
    Ok(())
}

/// The refusal of a write to a path not in [`GH_API_WRITES`].
fn gh_api_writes() -> String {
    let writes: Vec<String> = GH_API_WRITES
        .iter()
        .map(|(method, shape)| format!("{method} repos/<owner>/<repo>/{shape}"))
        .collect();
    format!(
        "gh api writes only {}; it reads anything with GET",
        writes.join(", ")
    )
}

/// The shape of a write's path in [`GH_API_WRITES`], or `None` when it has another. The owner
/// and the repository are names, or gh's `{owner}` and `{repo}`.
fn gh_api_shape(path: &str) -> Option<&'static str> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let mut parts = path.split('/');
    let name = |part: Option<&str>, placeholder: &str| {
        part.is_some_and(|p| {
            p == placeholder
                || (!p.is_empty()
                    && p.chars().any(|c| c != '.')
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
        })
    };
    if parts.next() != Some("repos")
        || !name(parts.next(), "{owner}")
        || !name(parts.next(), "{repo}")
    {
        return None;
    }
    let shape: Vec<&str> = parts
        .map(|p| {
            if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) {
                "<n>"
            } else {
                p
            }
        })
        .collect();
    let shape = shape.join("/");
    GH_API_WRITES.iter().map(|(_, s)| *s).find(|s| *s == shape)
}

/// `Some(true)` when the path is GraphQL's: the raw path, cut at its first `?` or `#`, without a
/// scheme and host, and without leading and trailing `/`, is exactly `graphql`, in any case.
/// `Some(false)` when it names `graphql` otherwise (percent-decoded, in any case); `None` for any
/// other path, and for one the guard cannot read (#97, S16).
fn graphql_kind(path: &GhWord) -> Option<bool> {
    if path.unreadable {
        return None;
    }
    if !percent_decoded(&path.text)
        .to_ascii_lowercase()
        .contains("graphql")
    {
        return None;
    }
    let raw = path.text.split(['?', '#']).next().unwrap_or_default();
    let raw = match raw.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map(|(_, p)| p).unwrap_or_default(),
        None => raw,
    };
    Some(raw.trim_matches('/').eq_ignore_ascii_case("graphql"))
}

/// `text` with each `%XX` read as its byte; one that is not two hex digits stays.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut k = 0;
    while let Some(&b) = bytes.get(k) {
        let hex = bytes
            .get(k + 1..k + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b, hex) {
            (b'%', Some(decoded)) => {
                out.push(decoded);
                k += 3;
            }
            _ => {
                out.push(b);
                k += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A header that overrides the method (`X-HTTP-Method-Override`, in any case), or one whose name
/// cannot be read: an escape leaves digits, an expansion its `$`.
fn overrides_the_method(header: &str, unreadable: bool) -> bool {
    let name = header.split(':').next().unwrap_or_default();
    let plain = name.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
    name.to_ascii_lowercase().contains("method") || (unreadable && !plain)
}

/// `gh api graphql`: a query written out, without a mutation.
fn gh_graphql(fields: &[GhField], input: bool) -> Result<(), String> {
    let unreadable = || GH_QUERY_UNREAD.to_string();
    if input {
        return Err(unreadable());
    }
    // A mutation was refused before; a query has to be readable.
    if fields
        .iter()
        .any(|f| f.key.is_none() || (f.key.as_deref() == Some("query") && f.value.is_none()))
    {
        return Err(unreadable());
    }
    Ok(())
}
