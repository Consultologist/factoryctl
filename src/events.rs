//! The driver's events: one JSON object per line in `<state>/<build>/driver.log`, `format` 1.
//! `log`, `events`, `status` and adapters read this file, so the shape is a public interface
//! (docs/04, "The events and their fields").

use crate::config::{Effort, EffortFrom, effort_text};
use crate::service::root_step::named;
use crate::service::shown;
use crate::state::{StatePaths, Totals, Usage};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

pub const FORMAT: u32 = 1;

/// A reason: one word from a fixed list. A word this version does not know is kept as
/// `Unknown` (docs/04: a program meeting an unknown word treats it as `detail` only); writing
/// never produces it.
macro_rules! reason_enum {
    ($name:ident { $($variant:ident => $word:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name {
            $($variant,)+
            Unknown(String),
        }

        impl $name {
            pub fn as_str(&self) -> &str {
                match self {
                    $($name::$variant => $word,)+
                    $name::Unknown(w) => w,
                }
            }
        }

        impl Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let w = String::deserialize(d)?;
                Ok(match w.as_str() {
                    $($word => $name::$variant,)+
                    _ => $name::Unknown(w),
                })
            }
        }
    };
}

reason_enum!(SessionEndReason {
    Finished => "finished",
    UsageLimit => "usage_limit",
    Service => "service",
    Account => "account",
    Failed => "failed",
    Aborted => "aborted",
});

reason_enum!(WaitWhy {
    UsageLimit => "usage_limit",
    Service => "service",
    Account => "account",
    Github => "github",
});

reason_enum!(WaitReason {
    NoPr => "no_pr",
    Draft => "draft",
    Checks => "checks",
    RulingUnread => "ruling_unread",
    PlanUnread => "plan_unread",
    Changed => "changed",
    ChecksFailed => "checks_failed",
    MergeFailed => "merge_failed",
    MergeUnknown => "merge_unknown",
});

reason_enum!(OwnerReason {
    NeedsDecision => "needs_decision",
    WrongBranches => "wrong_branches",
    ShortFileList => "short_file_list",
    ProtectedPath => "protected_path",
    LabelWithoutMerge => "label_without_merge",
    ConfigChanged => "config_changed",
    Tamper => "tamper",
    StrayProcess => "stray_process",
    Config => "config",
    GithubError => "github_error",
    ClaudeVersion => "claude_version",
    // 0.2.0 to 0.3.0's one build per server: only in logs written before 0.4.0, still shown.
    SeveralBuilds => "several_builds",
    // Another installed build's config cannot be read or clashes with this build's (0.4.0,
    // choice 9, #80), or another build holds the server lock: `several_builds` before 0.4.0.
    BuildsClash => "builds_clash",
    UserManager => "user_manager",
    CommentsChanged => "comments_changed",
    NoReceipt => "no_receipt",
    IssueAmbiguous => "issue_ambiguous",
    IssueMissing => "issue_missing",
    RulingsTooLong => "rulings_too_long",
    RequestTooLong => "request_too_long",
    PlanMissing => "plan_missing",
    PlanMismatch => "plan_mismatch",
    PlanChanged => "plan_changed",
    BaseChanged => "base_changed",
    ClaudeAccount => "claude_account",
    SessionFailing => "session_failing",
    SessionLogin => "session_login",
    MergeRefused => "merge_refused",
    SubmodulePin => "submodule_pin",
    LinkOut => "link_out",
    CommitListShort => "commit_list_short",
    Journal => "journal",
    MergedElsewhere => "merged_elsewhere",
    Worktree => "worktree",
});

impl OwnerReason {
    /// What the owner does about a stop of this kind: the sentence printed after the event's
    /// fragment in a terminal (the event's `detail` itself never changes). Empty for a word this
    /// version does not know.
    pub fn advice(&self) -> &'static str {
        match self {
            OwnerReason::NeedsDecision => {
                "Answer on the area's issue (only your comments there are read as rulings), remove \
                 the label, then run the build again."
            }
            OwnerReason::WrongBranches => {
                "Look at the pull request, close or retarget it, then run the build again."
            }
            // No longer written since 0.5.0 (#83): the gate compares trees; kept so older logs
            // still read.
            OwnerReason::ShortFileList => {
                "Look at the pull request on GitHub, then run the build again."
            }
            OwnerReason::ProtectedPath => {
                "Review the change to the protected paths on the pull request, then run the build \
                 again."
            }
            OwnerReason::LabelWithoutMerge => {
                "Look at the area's issue and pull request, then run the build again."
            }
            OwnerReason::ConfigChanged => {
                "Look at the build user's configuration, then run \
                 `factoryctl accept config <build>` if the change is wanted."
            }
            OwnerReason::Tamper => {
                "Look at the checkout or worktree the detail names: restore from GitHub the protected \
                 files that changed and find out what changed them; bring one that is behind up \
                 to date, and put right what kept it from moving. Then run the build again."
            }
            OwnerReason::StrayProcess => {
                "End the build user's processes, or find what started them, then run the build \
                 again."
            }
            OwnerReason::Config => "Fix what the detail names, then run the build again.",
            OwnerReason::GithubError => {
                "Check GitHub's status and the driver token (`factoryctl doctor`), then run the \
                 build again."
            }
            OwnerReason::ClaudeVersion => {
                "Each build runs its own Claude Code, its [sessions] claude_version, one this \
                 factoryctl was tested with (`factoryctl version` lists them), unpacked under \
                 /opt/factoryctl/claude and bound over /usr/bin/claude: unpack it as `factoryctl \
                 setup <build>` prints, or put back what the detail names (a missing \
                 /usr/bin/claude comes from `sudo apt install claude-code=<version>` then `sudo \
                 apt-mark hold claude-code`), then run the build again."
            }
            OwnerReason::SeveralBuilds => {
                "A release before 0.4.0 ran one build per server and stopped for a second config \
                 in /etc/factoryctl/builds. Since 0.4.0 several builds may be installed, kept \
                 apart, and one runs at a time: run the build again."
            }
            OwnerReason::BuildsClash => {
                "Another build's config, named in the detail, cannot be read or clashes with this \
                 build's (two builds share no account, folder or repository), or another build is \
                 running: correct or move out that config (only when no build runs), or wait for \
                 the other build to end, then run the build again."
            }
            OwnerReason::UserManager => {
                "Turn the build user's lingering off (`sudo loginctl disable-linger <builder>`), \
                 log out its logins and end its user manager (`sudo loginctl terminate-user \
                 <builder>`), then run the build again."
            }
            OwnerReason::CommentsChanged => {
                "Someone other than you changed or removed your comments (the detail names them): \
                 if you did not expect it, look at what the session did and put the comment \
                 right, then run `factoryctl accept comments <build> <area>` as the driver user, \
                 then run the build again."
            }
            OwnerReason::NoReceipt => {
                "Two finished sessions in a row left no valid receipt for your unread rulings or the \
                 area's approved plan: read their logs (`factoryctl watch`, the session logs) to \
                 see why (often a runbook or prompt step not followed), then run the build again."
            }
            OwnerReason::IssueAmbiguous => {
                "More than one issue is the area's: retitle all but one, or take the area label off \
                 (a closed issue still counts), then run the build again."
            }
            OwnerReason::IssueMissing => {
                "The area waits for an issue that you create (areas.issues_by is \"owner\"): create \
                 it with the title and label the detail gives, after retitling the other issue or \
                 taking its label off, if the detail names one. Then run the build again."
            }
            // No longer written (0.3.0: `request_too_long`), only read in older logs.
            OwnerReason::RulingsTooLong => {
                "Your unread rulings on the area's issue are too long to hand to a session (the \
                 detail gives the size): edit them to make them shorter (deleting one stops the \
                 run too, until `factoryctl accept comments <build> <area>`), then run the build \
                 again."
            }
            OwnerReason::RequestTooLong => {
                "What the next session must be handed is too long for one request (the detail \
                 gives the sizes), and nothing is cut: make your unread rulings on the area's \
                 issue shorter by editing them (deleting one stops the run too, until `factoryctl \
                 accept comments <build> <area>`), or the plan, if the detail names one (change \
                 it on the base branch, then `sudo factoryctl add plan <build> <area> <path>`). \
                 Then run the build again."
            }
            OwnerReason::PlanMissing => {
                "With no build running, approve the area's plan once it is on the base branch \
                 (`sudo factoryctl add plan <build> <area> <path>`), then run the build again."
            }
            OwnerReason::PlanMismatch => {
                "The base branch does not hold the plan the config approves: one was changed \
                 without the other. Put right on the base branch what the detail names; then, with no \
                 build running, approve the plan there if its text is not the approved one (`sudo \
                 factoryctl add plan <build> <area> <path>`), and run the build again."
            }
            OwnerReason::PlanChanged => {
                "The area's plan was replaced after its sessions began, and stop_on_plan_change is \
                 true: if the new plan is right, run `factoryctl accept plan <build> <area>` as the \
                 driver user, then run the build again."
            }
            OwnerReason::BaseChanged => {
                "Bring the base branch into the integration branch: open a pull request from the base \
                 branch into the integration branch (or from a helper branch made from the base \
                 branch), settle there any file that changed on both sides, and once its checks \
                 pass merge it with a merge commit, not a squash or a rebase. Then run the build \
                 again."
            }
            OwnerReason::ClaudeAccount => {
                "Claude Code's account or login refused the sessions (the detail names the error \
                 and what to do): put it right, then run the build again. No session was used \
                 for a short failure that did no work."
            }
            OwnerReason::SessionFailing => {
                "Three sessions in a row failed within 3 minutes without doing any work: read \
                 their logs (`factoryctl watch`, the session logs) and the checks the detail \
                 names, put the cause right, then run the build again. The rest of the area's \
                 sessions are kept."
            }
            OwnerReason::SessionLogin => {
                "A login or key the sessions use was refused, failed, or could not be checked \
                 after a session (the detail names the rows): run `factoryctl doctor <build>` \
                 and put right what it names (a new token or key in the build's credentials), \
                 then run the build again. Nothing was marked read, and the check is made again \
                 first."
            }
            OwnerReason::MergeRefused => {
                "GitHub refused the gate's merge twice for the same head (the detail gives \
                 GitHub's message): look at the pull request and the branch's rules, put it \
                 right, then run the build again."
            }
            OwnerReason::SubmodulePin => {
                "The pull request moves a submodule's pin to a commit the gate cannot accept (the \
                 detail names the path, the content repository and both commits): push the commit \
                 to the content repository's integration branch, or have the pull request pin one \
                 that is there, then run the build again. If the move is meant, merge the pull \
                 request yourself; the next run marks the area built."
            }
            OwnerReason::LinkOut => {
                "The pull request adds a symbolic link that leads outside the project (the detail \
                 names each path, its target and why): have a session remove it or point it \
                 inside the project, then run the build again. If the link is meant, put the same \
                 link on the base branch yourself; the gate and the tamper check take a link the \
                 base branch holds, at the same path with the same target, as yours."
            }
            OwnerReason::CommitListShort => {
                "GitHub did not list every commit of the pull request, it has more than the gate \
                 reads one by one (250), or GitHub cut a tree short, so the gate cannot tell what \
                 the pull request or one of its commits changes (the detail says which): look at \
                 the pull request and its commits, and if they are right merge it yourself with a \
                 squash (the next run marks the area built). For too many commits or a short list \
                 you can instead have the area's work split into smaller pull requests; a tree \
                 cut short is the whole repository's, too large for GitHub to give, so a smaller \
                 pull request does not help."
            }
            OwnerReason::Journal => {
                "The root step's decision could not be written to factoryctl's journal, and \
                 `stop_on_write_failure = true` in /etc/factoryctl/factoryctl.toml stops the run \
                 for it before the session (the detail says why): check `sudo factoryctl doctor \
                 <build>`'s rows `journal socket` and `journal settings`, and `journalctl \
                 --namespace=factoryctl`, put it right, then run the build again."
            }
            OwnerReason::MergedElsewhere => {
                "The gate's merge went into another branch than the integration branch (the \
                 detail names it and the merge commit): the pull request was retargeted between \
                 the gate's last read and its merge call. Find who changed its base, revert the \
                 merge on that branch if it is not wanted (the base branch's ruleset should have \
                 required your review), and set the pull request's base back, or open a new one \
                 into the integration branch. The area is not marked built; run the build again."
            }
            OwnerReason::Worktree => {
                "The update before the session could not make or refresh the area's worktree, or \
                 it is not there after the update said it made it (the detail names the folder, \
                 and git's words): as the build user, look at `git worktree list` in the checkout \
                 and at the folder, put right what the detail names (a folder in the way, a branch \
                 checked out elsewhere), then run the build again."
            }
            OwnerReason::Unknown(_) => "",
        }
    }
}

reason_enum!(RunEndReason {
    Built => "built",
    StopSession => "stop_session",
    StopArea => "stop_area",
    StopAbort => "stop_abort",
    Interrupted => "interrupted",
    Owner => "owner",
    SessionsUsedUp => "sessions_used_up",
    WaitUsedUp => "wait_used_up",
    Setup => "setup",
});

/// What a session was handed with its request: the area's approved plan, the owner's unread rulings,
/// or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Handed {
    #[default]
    Rulings,
    Plan,
    PlanAndRulings,
}

impl Handed {
    fn is_rulings(&self) -> bool {
        *self == Handed::Rulings
    }

    /// In words, for the event's text.
    fn text(self) -> &'static str {
        match self {
            Handed::Rulings => "the owner's unread rulings",
            Handed::Plan => "the approved plan",
            Handed::PlanAndRulings => "the approved plan and the owner's unread rulings",
        }
    }
}

/// A protected file that changed on the base branch since the integration branch left it, and that the
/// two branches do not have alike now (0.3.0, #84).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaseChange {
    pub path: String,
    /// Whether the integration branch changed it too, in another way.
    pub both_sides: bool,
}

/// A submodule pin a merged pull request moved (0.3.0, #66): the submodule's path in the build's
/// repository, its content repository (`owner/name`), the commit it was pinned to before (`None`
/// for a new submodule) and the one it is pinned to now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub path: String,
    pub repository: String,
    pub from: Option<String>,
    pub to: String,
}

/// A change a pull request's own commit made and a later one put back (0.3.0, #100), which the gate
/// keeps out of the branch's history by merging the pull request with a squash: the commit's id and
/// the path, protected or a symbolic link that leads outside the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Squashed {
    pub commit: String,
    pub path: String,
}

/// A session's effort level, in `session_started`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEffort {
    pub level: Effort,
    pub from: EffortFrom,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    RunStarted {
        version: String,
        from_area: String,
        areas: Vec<String>,
    },
    SessionStarted {
        area: String,
        session: u32,
        log: String,
        /// The folder links the tamper check accepted, by repository path; omitted when none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        folder_links: Vec<String>,
        /// What the request's body held (0.3.0, #63); omitted for rulings alone, as on every line
        /// from before plans, and without a body, when it says nothing.
        #[serde(default, skip_serializing_if = "Handed::is_rulings")]
        handed: Handed,
        /// With a body (0.2.0, Task 16): the whole request's bytes, line and body, of the first try;
        /// omitted when none was sent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_bytes: Option<u64>,
        /// With a body: the `SO_SNDBUF` the kernel gives a socket that asks for 196608
        /// (R3-10); omitted when none was sent, or it cannot be told.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        send_buffer: Option<u64>,
        /// The session's effort level and where it came from (#123), worked out by the driver as
        /// the wrapper works it out; omitted on a line from before it, or when it cannot be told.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        effort: Option<SessionEffort>,
        /// The build's Claude Code version (0.4.0, choice 6), its `[sessions] claude_version`, so
        /// the logs show when it changed; omitted on a line from before it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        claude_version: Option<String>,
    },
    SessionEnded {
        area: String,
        session: u32,
        exit_code: i32,
        reason: SessionEndReason,
        /// What the driver noted about the end (an unverified last-line refusal, say);
        /// omitted when empty.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
        /// The session's tokens and cost, from the last `result` line of its log (0.3.0, #82);
        /// omitted when unknown (no such line could be read), and in lines from before 0.3.0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    GateWaiting {
        area: String,
        pr: Option<u64>,
        reason: WaitReason,
        detail: String,
    },
    AreaBuilt {
        area: String,
        pr: u64,
        /// The merge commit.
        merge_sha: String,
        /// The head that was checked and merged.
        head_sha: String,
        /// The submodule pins the merge moved (0.3.0, #66); empty when none moved, and in lines
        /// from before 0.3.0.
        #[serde(default)]
        pins: Vec<Pin>,
        /// A merge found afterwards whose pins could not be read: `pins` is then empty without
        /// meaning that none moved. Omitted when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pins_unknown: bool,
        /// A merge found afterwards whose pins were read and do not pass the gate's rules (a removed
        /// submodule, an address of another form, a `.gitmodules` the gate does not read): `pins`
        /// is then empty without meaning that none moved. Omitted when false.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pins_refused: bool,
        /// The area's tokens and cost, across runs (0.3.0, #82); omitted when `usage.json` could not
        /// be read, and in lines from before 0.3.0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        totals: Option<Totals>,
    },
    StoppedForOwner {
        area: String,
        pr: Option<u64>,
        reason: OwnerReason,
        detail: String,
    },
    /// The gate merged PR `pr` with a squash, whatever `merge_method` says, because its own
    /// `commits` changed a protected path, or added a symbolic link that leads outside the project,
    /// and a later one put it back (0.3.0, #100): those commits never reach the branch's history.
    /// Written once the merge is known made, before `area_built`.
    MergedSquashed {
        area: String,
        pr: u64,
        commits: Vec<Squashed>,
    },
    RunEnded {
        exit_code: i32,
        reason: RunEndReason,
        /// What went wrong, for `setup`: the problems the checks found; omitted when empty.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
        /// The run's tokens and cost (0.3.0, #82); omitted when `usage.json` could not be read,
        /// and in lines from before 0.3.0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        totals: Option<Totals>,
        /// The area the stop obeyed named (`stop_area`, `stop_session`; 0.4.0, #114); omitted
        /// when it named none, and in lines from before 0.4.0.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// `grant sessions` gave an area `count` more sessions.
    SessionsGranted { area: String, count: u32 },
    /// A failed session is waited out (0.2.0, Task 11): `why` it ended, whether it was
    /// `counted`, the limit's `kind` and when the wait ends (`until`) when known, and the
    /// minutes of the area's cap left once the wait's first slice is charged.
    SessionWaitStarted {
        area: String,
        session: u32,
        why: WaitWhy,
        counted: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kind: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<String>,
        left_minutes: u64,
        /// For a `github` wait (0.2.0, Task 15): what could not be read or written; omitted
        /// when empty.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
    /// The wait is over: the loop starts again at its top. `notice_missed` when the wait's
    /// start could not be notified.
    SessionWaitEnded {
        area: String,
        why: WaitWhy,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        notice_missed: bool,
    },
    /// `grant wait` gave an area `hours` more of waiting on limits, outages and sign-in retries.
    WaitGranted { area: String, hours: u32 },
    /// `accept config` asked for the build user's configuration to become the new baseline.
    ConfigAcceptRequested {},
    /// The session service's root step accepted the build user's configuration (these paths)
    /// as the new baseline, and the driver removed the request.
    ///
    /// `received` is when the driver read the root step's reply, which comes before the session
    /// starts (0.2.2, #58); `None` in lines written by older versions.
    ConfigAccepted {
        paths: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        received: Option<String>,
    },
    /// The root step used the accept request and recorded the new baseline, but its decision
    /// could not be written to factoryctl's journal, and `stop_on_write_failure = true` made it
    /// refuse (0.3.0, #94, ruling R28): the request is spent, not withdrawn.
    ConfigAcceptedUnjournaled {},
    /// An accept request was there after a session call, but the root step did not use it:
    /// the driver removed it, and `accept config` must be given again.
    ConfigAcceptWithdrawn {},
    /// The update before a session moved the checkout's `HEAD` between these commits (0.3.0, #72),
    /// as the build user's side said: a hint, which the tamper check after it does not rely on.
    CheckoutUpdated { from: String, to: String },
    /// The owner replaced the area's approved plan after its sessions began, and a session is now
    /// given the new one (0.3.0, #63): the plans' SHA-256, `from` left out when which plan the earlier
    /// sessions had is not known. At least once for each replacement: again when the driver died, or
    /// its state could not be saved, before that session was counted.
    PlanChanged {
        area: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        to: String,
    },
    /// `accept plan` accepted the plan `to` in place of `from` (0.3.0, #63), both SHA-256; `from` left
    /// out when which plan the earlier sessions had is not known.
    PlanAccepted {
        area: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
        to: String,
    },
    /// Before the area's first session: these protected files changed on the base branch, and the
    /// integration branch does not have the changes (0.3.0, #84). Written with
    /// `stop_on_base_change = false`; with `true` the run stops instead, for the reason of this name.
    BaseChanged {
        area: String,
        files: Vec<BaseChange>,
    },
    /// Old session logs were deleted (0.3.0, #94), by the driver's clean-up or by `delete logs`:
    /// how many files and their bytes. `detail` says what was not deleted and why (a file that
    /// could not be, or factoryctl's own config that could not be read); omitted when empty.
    LogsRemoved {
        files: u64,
        bytes: u64,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
    /// The root step's decision on a request for `area` (`request`: `session`, `update` or
    /// `doctor`) was not written to factoryctl's journal, and `stop_on_write_failure = false` let
    /// it go on (0.3.0, #94): `detail` is the root step's why. Notified once per session.
    JournalMissed {
        area: String,
        request: String,
        detail: String,
    },
    /// The owner edited these comments on the area's issue: each is now an unread ruling.
    CommentsUpdated { area: String, ids: Vec<u64> },
    /// `accept comments` accepted these changes (comment ids, deletion event ids, issue numbers
    /// as `#<n>`).
    CommentsAccepted { area: String, ids: Vec<String> },
    /// The area was marked built, and these owner comments were not marked read: posted after
    /// the gate's last read, or never read. `detail` says why none could be listed.
    RulingsAfterMerge {
        area: String,
        ids: Vec<u64>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        detail: String,
    },
    /// A stop naming an area that the run will not obey was cleared (0.4.0, #114): `stop` as the
    /// stop file held it (`area after 14`), `detail` why it cannot act.
    StopCleared { stop: String, detail: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub format: u32,
    pub time: String,
    pub build: String,
    pub run: String,
    #[serde(flatten)]
    pub event: Event,
}

pub fn rfc3339(t: OffsetDateTime) -> String {
    // Formatting a valid UTC time as RFC 3339 does not fail; the fallback keeps this total.
    t.to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .unwrap_or_default()
}

/// The writer of `driver.log`.
pub struct EventLog {
    file: Mutex<File>,
    build: String,
    run: String,
    last: Mutex<OffsetDateTime>,
    /// Called with each event's text line after it is written (`run foreground` prints it).
    echo: Option<Echo>,
}

type Echo = Box<dyn Fn(&str) + Send + Sync>;

impl EventLog {
    /// Opens the log for appending, creating it with mode 0600. `run` is the run's start time.
    pub fn open(paths: &StatePaths, build: &str, run: OffsetDateTime) -> io::Result<EventLog> {
        let path = paths.driver_log();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        Ok(EventLog {
            file: Mutex::new(file),
            build: build.to_string(),
            run: rfc3339(run),
            last: Mutex::new(run),
            echo: None,
        })
    }

    /// Also hands each event's text line (as `render_text` makes it) to `echo` once the event
    /// is written; an event that could not be written is not echoed.
    pub fn with_echo(mut self, echo: impl Fn(&str) + Send + Sync + 'static) -> EventLog {
        self.echo = Some(Box::new(echo));
        self
    }

    pub fn write(&self, event: Event) -> io::Result<()> {
        self.write_at(OffsetDateTime::now_utc(), event)
    }

    pub fn write_at(&self, time: OffsetDateTime, event: Event) -> io::Result<()> {
        let env = Envelope {
            format: FORMAT,
            time: rfc3339(time),
            build: self.build.clone(),
            run: self.run.clone(),
            event,
        };
        let mut line = serde_json::to_string(&env).map_err(io::Error::other)?;
        line.push('\n');
        {
            let mut file = self
                .file
                .lock()
                .map_err(|_| io::Error::other("driver log lock poisoned"))?;
            file.write_all(line.as_bytes())?;
            file.flush()?;
        }
        if let Ok(mut last) = self.last.lock() {
            *last = time;
        }
        if let Some(echo) = &self.echo {
            echo(&render_text(&env));
        }
        Ok(())
    }

    /// The run's start time, as every event's `run` field holds it.
    pub fn run(&self) -> &str {
        &self.run
    }

    /// The time of the last event this writer wrote; the run's start before the first.
    pub fn last_time(&self) -> OffsetDateTime {
        match self.last.lock() {
            Ok(l) => *l,
            Err(p) => *p.into_inner(),
        }
    }
}

/// Reads the events; lines that do not parse are skipped and counted.
pub fn read_events(path: &Path) -> io::Result<(Vec<Envelope>, usize)> {
    let reader = BufReader::new(File::open(path)?);
    let mut events = Vec::new();
    let mut skipped = 0;
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Envelope>(&line) {
            Ok(e) if e.format == FORMAT => events.push(e),
            Ok(_) => skipped += 1,
            Err(_) => skipped += 1,
        }
    }
    Ok((events, skipped))
}

/// `n` minutes as `<h> h <m> min`, or `<m> min` under an hour.
pub fn minutes_text(n: u64) -> String {
    match (n / 60, n % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn id_list(ids: &[u64]) -> String {
    ids.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The files as a stop, an event's text and `status` name them: at most 20, saying which changed on
/// both sides, each path raw text escaped as [`shown`] escapes it (a backslash too, at most 300
/// bytes).
pub(crate) fn base_change_names(files: &[BaseChange]) -> String {
    let names: Vec<String> = files
        .iter()
        .map(|f| {
            let both = if f.both_sides {
                " (changed on both sides)"
            } else {
                ""
            };
            format!("{}{both}", shown(&f.path))
        })
        .collect();
    named(&names, ", ")
}

/// The most changes `merged_squashed`'s text names, one a line.
const MAX_SQUASHED_LINES: usize = 20;

/// One pin's line under `area_built`'s: its path escaped, its repository, both commits and GitHub's
/// compare link (a new submodule's commit link).
fn pin_line(p: &Pin) -> String {
    let (path, repo, to) = (shown(&p.path), shown(&p.repository), shown(&p.to));
    match &p.from {
        Some(from) => {
            let from = shown(from);
            format!(
                "  {path} ({repo}): {from} to {to}, https://github.com/{repo}/compare/{from}...{to}"
            )
        }
        None => format!("  {path} ({repo}): new at {to}, https://github.com/{repo}/commit/{to}"),
    }
}

fn pr_text(pr: Option<u64>) -> String {
    pr.map(|n| format!(" (PR #{n})")).unwrap_or_default()
}

/// A session's figures, or several sessions' sum, in words (0.3.0, #82): the tokens, the cost in US
/// dollars to the cent, and the models.
pub fn usage_text(u: &Usage) -> String {
    let mut names: Vec<String> = u.models.iter().map(|m| shown(m)).collect();
    if u.more_models > 0 {
        names.push(format!("and {} more", u.more_models));
    }
    let models = if names.is_empty() {
        String::new()
    } else {
        format!(" ({})", names.join(", "))
    };
    format!(
        "{} input, {} output, {} cache read and {} cache written tokens, ${:.2}{models}",
        u.input, u.output, u.cache_read, u.cache_written, u.cost_usd
    )
}

/// Several sessions' figures in words: how many, how many of them unknown, and the sum of the
/// others'.
pub fn totals_text(t: &Totals) -> String {
    let n = t.sessions;
    let sessions = format!("{n} session{}", plural(n as usize));
    if n == 0 {
        return "no session".to_string();
    }
    if t.unknown >= n {
        return format!("{sessions}, all unknown");
    }
    let unknown = if t.unknown == 0 {
        String::new()
    } else {
        format!(", {} of them unknown", t.unknown)
    };
    format!("{sessions}{unknown}: {}", usage_text(&t.usage))
}

fn detail_text(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    }
}

/// The sentence that ends a stop's line: the detail is closed with a full stop when it is a
/// fragment, then what to do follows. Nothing when there is no advice.
fn advice_text(detail: &str, advice: &str) -> String {
    if advice.is_empty() {
        String::new()
    } else if detail.ends_with('.') {
        format!(" {advice}")
    } else {
        format!(". {advice}")
    }
}

/// The time of day of an RFC 3339 time, as `HH:MM:SSZ` in UTC; the text as given when it does
/// not parse.
fn clock_part(time: &str) -> String {
    OffsetDateTime::parse(time, &Rfc3339)
        .ok()
        .and_then(|t| {
            let f =
                time::format_description::parse_borrowed::<2>("[hour]:[minute]:[second]Z").ok()?;
            t.to_offset(time::UtcOffset::UTC).format(&f).ok()
        })
        .unwrap_or_else(|| time.to_string())
}

/// One line of text for an event.
pub fn render_text(e: &Envelope) -> String {
    let when = OffsetDateTime::parse(&e.time, &Rfc3339)
        .ok()
        .and_then(|t| {
            let t = t.to_offset(time::UtcOffset::UTC);
            time::format_description::parse_borrowed::<2>(
                "[year]-[month]-[day] [hour]:[minute]:[second]Z",
            )
            .ok()
            .and_then(|f| t.format(&f).ok())
        })
        .unwrap_or_else(|| e.time.clone());
    let what = match &e.event {
        Event::RunStarted {
            version,
            from_area,
            areas,
        } => format!(
            "run started (factoryctl {version}), from area {from_area}, areas: {}",
            areas.join(", ")
        ),
        Event::SessionStarted {
            area,
            session,
            log,
            folder_links,
            handed,
            request_bytes,
            send_buffer,
            effort,
            claude_version,
        } => {
            let effort = effort
                .map(|e| format!(", {}", effort_text(e.level, e.from)))
                .unwrap_or_default();
            let version = claude_version
                .as_ref()
                .map(|v| format!(", Claude Code {v}"))
                .unwrap_or_default();
            let links = if folder_links.is_empty() {
                String::new()
            } else {
                format!(", folder links accepted: {}", folder_links.join(", "))
            };
            let what = handed.text();
            let sent = match (request_bytes, send_buffer) {
                (Some(r), Some(b)) => {
                    format!(", with {what} (a {r}-byte request, send buffer {b})")
                }
                (Some(r), None) => {
                    format!(", with {what} (a {r}-byte request, send buffer unknown)")
                }
                _ => String::new(),
            };
            format!("area {area}: session {session} started ({log}){links}{sent}{version}{effort}")
        }
        Event::SessionEnded {
            area,
            session,
            exit_code,
            reason,
            detail,
            usage,
        } => format!(
            "area {area}: session {session} ended, exit {exit_code}, {}{}; {}",
            reason.as_str(),
            detail_text(detail),
            usage
                .as_ref()
                .map_or_else(|| "tokens and cost unknown".to_string(), usage_text)
        ),
        Event::GateWaiting {
            area,
            pr,
            reason,
            detail,
        } => format!(
            "area {area}: gate waiting{}, {}{}",
            pr_text(*pr),
            reason.as_str(),
            detail_text(detail)
        ),
        Event::AreaBuilt {
            area,
            pr,
            merge_sha,
            head_sha,
            pins,
            pins_unknown,
            pins_refused,
            totals,
        } => {
            let used = totals
                .as_ref()
                .map(|t| format!("; the area's {}", totals_text(t)))
                .unwrap_or_default();
            let built = format!(
                "area {area}: built, PR #{pr} merged as {merge_sha} (head {head_sha}){used}"
            );
            if *pins_unknown {
                format!("{built}; the submodule pins it moved could not be read")
            } else if *pins_refused {
                format!(
                    "{built}; the submodule pins it moved were read and do not pass the gate's rules"
                )
            } else if pins.is_empty() {
                built
            } else {
                let lines: Vec<String> = pins.iter().map(pin_line).collect();
                format!(
                    "{built}, {} submodule pin{} moved:\n{}",
                    pins.len(),
                    plural(pins.len()),
                    lines.join("\n")
                )
            }
        }
        Event::StoppedForOwner {
            area,
            pr,
            reason,
            detail,
        } => format!(
            "area {area}: stopped for the owner{}, {}{}{}",
            pr_text(*pr),
            reason.as_str(),
            detail_text(detail),
            advice_text(detail, reason.advice())
        ),
        Event::MergedSquashed { area, pr, commits } => {
            let lines: Vec<String> = commits
                .iter()
                .take(MAX_SQUASHED_LINES)
                .map(|c| format!("  {} in {}", shown(&c.path), shown(&c.commit)))
                .collect();
            let more = commits.len().saturating_sub(MAX_SQUASHED_LINES);
            let more = if more > 0 {
                format!("\n  and {more} more")
            } else {
                String::new()
            };
            format!(
                "area {area}: PR #{pr} merged with a squash, since its own commits changed and put \
                 back what it may not change ({} change{}):\n{}{more}",
                commits.len(),
                plural(commits.len()),
                lines.join("\n")
            )
        }
        Event::RunEnded {
            exit_code,
            reason,
            detail,
            totals,
            after,
        } => {
            let used = match totals {
                None => String::new(),
                Some(t) if t.sessions == 0 => "; no session in the run".to_string(),
                Some(t) => format!("; the run's {}", totals_text(t)),
            };
            let after = match after {
                Some(a) => format!(" (after area {a})"),
                None => String::new(),
            };
            format!(
                "run ended, exit {exit_code}, {}{after}{}{used}",
                reason.as_str(),
                detail_text(detail)
            )
        }
        Event::StopCleared { stop, detail } => {
            format!(
                "stop `{stop}` cleared: it cannot act{}",
                detail_text(detail)
            )
        }
        Event::LogsRemoved {
            files,
            bytes,
            detail,
        } => format!(
            "old session logs deleted: {}, {}{}",
            crate::state::prune::count_text(*files, "file"),
            crate::state::prune::size_text(*bytes),
            detail_text(detail)
        ),
        Event::ConfigAcceptedUnjournaled {} => "build user's configuration accepted as the new \
            baseline (the accept request is used), but the root step's decision was not written to \
            factoryctl's journal, so it refused"
            .to_string(),
        Event::JournalMissed {
            area,
            request,
            detail,
        } => format!(
            "area {area}: the root step's decision on the {request} request was not written to \
             factoryctl's journal{}",
            detail_text(detail)
        ),
        Event::SessionsGranted { area, count } => {
            format!("area {area}: {count} more sessions granted")
        }
        Event::SessionWaitStarted {
            area,
            session,
            why,
            counted,
            kind,
            until,
            left_minutes,
            detail,
        } => {
            let kind = kind.as_ref().map(|k| format!(" ({k})")).unwrap_or_default();
            let until = until
                .as_ref()
                .map(|u| format!(" until {u}"))
                .unwrap_or_default();
            if *why == WaitWhy::Github {
                return format!(
                    "{when}  area {area}: GitHub could not be reached or was busy{}; waiting{until}, \
                     {} of the area's waiting left",
                    detail_text(detail),
                    minutes_text(*left_minutes)
                );
            }
            format!(
                "area {area}: session {session} ended on {}{kind}, {}; waiting{until}, {} of the \
                 area's waiting left",
                why.as_str(),
                if *counted { "counted" } else { "not counted" },
                minutes_text(*left_minutes)
            )
        }
        Event::SessionWaitEnded {
            area,
            why,
            notice_missed,
        } => format!(
            "area {area}: the wait after {} is over{}",
            why.as_str(),
            if *notice_missed {
                " (its start could not be notified)"
            } else {
                ""
            }
        ),
        Event::WaitGranted { area, hours } => {
            format!("area {area}: {hours} more hours of waiting on limits granted")
        }
        Event::ConfigAcceptRequested {} => {
            "build user's configuration accepted, applies at the next session".to_string()
        }
        Event::ConfigAccepted {
            paths,
            received: Some(received),
        } => {
            format!(
                "build user's configuration accepted as the new baseline before the session \
                 ({}): {paths}",
                clock_part(received)
            )
        }
        Event::ConfigAccepted { paths, .. } => {
            format!("build user's configuration accepted as the new baseline: {paths}")
        }
        Event::ConfigAcceptWithdrawn {} => {
            "the accept request was not used and was withdrawn: give `accept config` again"
                .to_string()
        }
        Event::CheckoutUpdated { from, to } => {
            format!("checkout updated from {from} to {to}")
        }
        Event::PlanChanged {
            area,
            from: Some(from),
            to,
        } => format!(
            "area {area}: its approved plan was replaced, and the next session is told: SHA-256 \
             {from} before, {to} now"
        ),
        Event::PlanChanged { area, to, .. } => format!(
            "area {area}: its approved plan may have been replaced (which one its earlier sessions \
             had is not known), and the next session is told: SHA-256 {to} now"
        ),
        Event::PlanAccepted { area, from, to } => format!(
            "area {area}: its replaced plan was accepted: SHA-256 {}, {to} now",
            match from {
                Some(from) => format!("{from} before"),
                None => "not known before".to_string(),
            }
        ),
        Event::BaseChanged { area, files } => format!(
            "area {area}: protected files changed on the base branch, and the integration branch \
             does not have the changes: {}",
            base_change_names(files)
        ),
        Event::CommentsUpdated { area, ids } => format!(
            "area {area}: you edited comment{} {}: unread until a session reads {}",
            plural(ids.len()),
            id_list(ids),
            if ids.len() == 1 { "it" } else { "them" }
        ),
        Event::CommentsAccepted { area, ids } => {
            format!("area {area}: comment changes accepted: {}", ids.join(", "))
        }
        Event::RulingsAfterMerge { area, ids, detail } => {
            if ids.is_empty() {
                format!(
                    "area {area}: built; whether a ruling came after the gate's last read is not \
                     known{}",
                    detail_text(detail)
                )
            } else {
                format!(
                    "area {area}: built, but comment{} {} {} not read by a session (posted after \
                     the gate's last read, or never read){}",
                    plural(ids.len()),
                    id_list(ids),
                    if ids.len() == 1 { "was" } else { "were" },
                    detail_text(detail)
                )
            }
        }
    };
    format!("{when}  {what}")
}
