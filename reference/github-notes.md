# GitHub: API facts and traps

From building and running the M39 driver (November 2026). Re-check against GitHub's REST docs.

## Use REST, not `gh`'s GraphQL commands

`gh pr edit` and `gh issue close` fail on repositories that still carry Projects (classic) data
(Consultologist-Blazor does): *"GraphQL: Projects (classic) is being deprecated …"*. Use REST:
```bash
gh api -X PATCH repos/<org>/<repo>/pulls/<n> -F body=@body.md
gh api -X PATCH repos/<org>/<repo>/issues/<n> -f state=closed
```
The M39 driver uses `gh api` (REST) for every call. The design keeps that ([02](../docs/02-approaches.md#calling-github)).

## Calls the driver makes

| Purpose | Call |
|---|---|
| can it read the repository | `GET repos/<repo>` |
| rules on a branch | `GET repos/<repo>/rules/branches/<branch>` → `[.[].type]`, must include `pull_request`, `required_status_checks`, `non_fast_forward` |
| create a label | `POST repos/<repo>/labels` `name`, `color` (ignore "already exists") |
| the area issue | `GET repos/<repo>/issues?labels=<area-label>&state=all` (paginate), filter `pull_request == null`, title starts with the prefix |
| the area's PR | `GET repos/<repo>/pulls?state=open&base=<integration>&head=<owner>:<area-branch>` |
| a PR's labels | `GET repos/<repo>/issues/<pr>` (PRs are issues) |
| a PR's files | `GET repos/<repo>/pulls/<pr>/files` (paginate); check `filename` **and** `previous_filename` (renames out of a protected path) |
| check runs on the head | `GET repos/<repo>/commits/<sha>/check-runs` (paginate): `name`, `status`, `conclusion` |
| merge exactly what was checked | `PUT repos/<repo>/pulls/<pr>/merge` `merge_method=merge`, **`sha=<head sha>`** (GitHub refuses if the head moved) |
| label and comment | `POST repos/<repo>/issues/<n>/labels` `labels[]=…`; `POST …/issues/<n>/comments` `body=…` |
| sub-issues (the runbook, step 2) | `POST repos/<repo>/issues/<parent>/sub_issues` `-F sub_issue_id=<the issue's id, not its number>` |

Accepted check conclusions: `success`, `skipped`, `neutral`. The required check must exist among the
runs (on M39: `test`); an empty list must never pass.

## Rulesets and plans

- On the **Free** plan, **branch rulesets work on public repositories only**. Organisation rulesets
  need Enterprise; push rulesets ("restrict file paths") need private or internal repositories.
- The integration branch needs its ruleset **after** the branch exists (or "do not require status
  checks on creation" ticked). The driver creates the branch, so the owner adds the ruleset at first run.
- **GitHub Pages** (the planned apt repository) publishes from **public** repositories on the Free
  plan. `factoryctl` is private until it is ready ([08](../docs/08-distribution.md)).
- GitHub's **immutable releases** are on in the organisation: a tag used by a release can never be
  reused, even after deleting the release. A fix is a new version.

## Deploy keys and tokens

- One deploy key per repository; a key with write access can push any branch. A deploy key cannot be
  switched from read-only to write: delete and re-add it.
- The build server's `gh` uses a fine-grained token; `git` goes through the deploy keys
  (`gh config set git_protocol ssh`). See `vps-setup` (`docs/05-github.md`).
- The GitHub MCP server in Claude Code reads `GITHUB_PERSONAL_ACCESS_TOKEN`; sessions use MCP for
  reading only, `gh` for writes.

## Merging into the integration branch from `main`

A session cannot merge `main` into its own area branch when that brings protected paths (`.github/`)
along: the gate refuses a PR touching them. So the owner merges `main` into the integration branch
with a PR of their own (M39: #1517, #1528).
