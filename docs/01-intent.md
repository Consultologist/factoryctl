# 01 Intent

## Why factoryctl exists

The Milestone 39 build of Consultologist-Blazor showed that a large, well-specified piece of work
can be built by unattended agents overnight: two areas were planned, built, verified, reviewed and
merged into the integration branch in the first night, with the owner asleep. It ran on bash
scripts written for that one build, with every name hard-coded: the repository, the branch, the
labels, the fourteen areas, the runbook path, the protected paths.

**Decided:** the same way of working will be used again, on other repositories, after M39:

- the workflows repository and the package content;
- a later refactor of Consultologist-Blazor that separates the engine, the UI and the connectors;
- further milestones of any of these.

**Decided:** every such build has the M39 shape (see [03](03-build-model.md)). What changes from
build to build is configuration, not behaviour.

factoryctl turns the M39 scripts into one tool that any build can use, installed like any other
package, so that starting a new build means writing a config file and a runbook, not copying and
editing scripts.

## Goals

1. **One program for the whole build lifecycle:** create the config, check the setup, run, watch,
   stop, list, and the hook that guards the sessions. (**Decided.**)
2. **Every build-specific value in a config file**, none in the code. (**Decided.**)
3. **A guided way to write the config** (`factoryctl init`), so a new build doesn't start from a blank
   file. (**Decided.**)
4. **A check that the setup is complete before anything runs** (`factoryctl doctor`), naming exactly
   what is missing. (**Decided.**)
5. **The same safety as M39 or better:** the agent never merges, never touches `main`, never tags
   or releases, never edits its own instructions, CI or the tooling. See [06](06-safety.md).
   (**Decided.**)
6. **A release pipeline end to end:** a change merged in the factoryctl repository is built, released
   and published, and the build server gets it through `apt upgrade`. (**Decided.**)
7. **Testable:** the gate's rules and the guard's rules have unit tests. Today neither does.
   (**Proposed.**)

## Non-goals

- **Running agents other than Claude Code.** The session is a `claude -p` call; another runner
  would be a later change. (**Proposed.**)
- **Hosting other than GitHub.** Issues, pull requests, check runs and rulesets are GitHub's.
  (**Proposed.**)
- **Doing the one-time setup for the owner.** Creating deploy keys, rulesets, tokens and accounts
  touches the owner's GitHub account and server; for now `factoryctl setup` prints instructions and
  never acts. (**Decided.**)
- **Planning the work.** The runbook and the specification are written by people (with agents'
  help) before a build starts. factoryctl runs a plan; it does not make one.
- **Merging the integration branch into `main`, tagging, releasing, deploying.** Always the
  owner's. (**Decided.**)

## Anti-goals: what would make factoryctl a failure even if it worked

- **A gate an agent can get around.** If a session can reach the integration branch, `main`, a tag
  or a protected file by any route, the tool has failed, however well the rest works.
- **Silent stops.** A build that stops without saying why, or keeps retrying something that needs
  the owner. Every stop names its reason, in the log and in a notification.
- **A config that can weaken safety from inside the build.** If the build user (and so the agent)
  can edit the config that lists the protected paths, the protection is only advisory.
- **Being harder to use than the scripts it replaces.** If starting a build takes longer with
  factoryctl than copying the M39 scripts did, it has missed the point.

## What success looks like

- A new build on another repository is started by: `sudo factoryctl init config ask <name>`
  (answering its questions), `factoryctl doctor <name>` until it is clean, writing the runbook, and
  `factoryctl run background <name>`.
- The M39 behaviours all still hold (the parity list in [09](09-m39-handover.md)).
- Installing or upgrading factoryctl on a server is `apt install factoryctl` / `apt upgrade`.
