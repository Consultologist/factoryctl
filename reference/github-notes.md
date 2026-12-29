# GitHub: API facts and traps

From building and running the M39 driver (November 2026). Re-check against GitHub's REST docs.

## Use REST, not `gh`'s GraphQL commands

`gh pr edit` and `gh issue close` fail on repositories that still carry Projects (classic) data
(Consultologist-Blazor does): *"GraphQL: Projects (classic) is being deprecated …"*. Use REST:
```bash
gh api -X PATCH repos/<org>/<repo>/pulls/<n> -F body=@body.md
gh api -X PATCH repos/<org>/<repo>/issues/<n> -f state=closed
```
The M39 driver uses `gh api` (REST) for every call. The design keeps that ([02](../docs/02-approaches.md#calling-github)),
with one exception since 0.2.0: the read of an issue's comments and their history, `gh api graphql`
with one fixed query (below, [Comments: edits and deletions](#comments-edits-and-deletions-2026-12-01)).

## Calls the driver makes

| Purpose | Call |
|---|---|
| can it read the repository | `GET repos/<repo>` |
| rules on a branch | `GET repos/<repo>/rules/branches/<branch>` → `[.[].type]`, must include `pull_request`, `required_status_checks`, `non_fast_forward` |
| create a label | `POST repos/<repo>/labels` `name`, `color` (ignore "already exists") |
| the area issue | `GET repos/<repo>/issues?labels=<area-label>&state=all` (paginate), filter `pull_request == null`, title starts with the prefix |
| the area's PR | `GET repos/<repo>/pulls?state=open&base=<integration>&head=<owner>:<area-branch>` |
| a PR's labels | `GET repos/<repo>/issues/<pr>` (PRs are issues) |
| a PR's files (the gate until 0.5.0; since then it compares trees, below) | `GET repos/<repo>/pulls/<pr>/files` (paginate, at most 3,000); check `filename` **and** `previous_filename` (renames out of a protected path) |
| check runs on the head | `GET repos/<repo>/commits/<sha>/check-runs` (paginate): `name`, `status`, `conclusion` |
| merge exactly what was checked | `PUT repos/<repo>/pulls/<pr>/merge` `merge_method=merge`, **`sha=<head sha>`** (GitHub refuses if the head moved) |
| label and comment | `POST repos/<repo>/issues/<n>/labels` `labels[]=…`; `POST …/issues/<n>/comments` `body=…` |
| the owner's comments, who edited and who deleted them (0.2.0) | `gh api graphql -f query=<COMMENTS_QUERY>`: the issue's `comments` (`fullDatabaseId`, `author { login __typename }`, `body`, `lastEditedAt`, `userContentEdits(first: 100) { totalCount nodes { id editor { login __typename } } }`) and its `timelineItems(itemTypes: [COMMENT_DELETED_EVENT])` (`id`, `actor`, `deletedCommentAuthor`), each list paged with its own cursor |
| an area branch's head (the receipt) | `GET repos/<repo>/git/ref/heads/<branch>` → `.object.sha`; 404 when it does not exist |
| sub-issues (the runbook, step 2) | `POST repos/<repo>/issues/<parent>/sub_issues` `-F sub_issue_id=<the issue's id, not its number>` |

Accepted check conclusions: `success`, `skipped`, `neutral`. The required check must exist among the
runs (on M39: `test`); an empty list must never pass.

## Rulesets and plans

- On the **Free** plan, **branch rulesets work on public repositories only**. Organisation rulesets
  need Enterprise; push rulesets ("restrict file paths") need private or internal repositories.
- The integration branch needs its ruleset **after** the branch exists (or "do not require status
  checks on creation" ticked). The driver creates the branch, so the owner adds the ruleset at first run.
- **GitHub Pages** (the planned apt repository) publishes from **public** repositories on the Free
  plan. `factoryctl` is public (since 2026-11-28) ([08](../docs/08-distribution.md)).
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

## Checked against the docs, 2026-11-21

Against docs.github.com on 2026-11-21. Fine-grained permissions are from
[Permissions required for fine-grained personal access tokens](https://docs.github.com/en/rest/authentication/permissions-required-for-fine-grained-personal-access-tokens)
("PERMS").

| Fact | Result | Source |
|---|---|---|
| Merging a PR (`PUT …/pulls/{n}/merge`) needs Contents: write; Pull requests: write alone cannot merge | confirmed | PERMS |
| `sha=` on the merge: 409 if the head no longer matches | confirmed | [pulls](https://docs.github.com/en/rest/pulls/pulls) |
| `GET …/rules/branches/{branch}`, `GET …/rulesets` need Metadata: read only (not Administration); inactive rulesets are not returned | confirmed | PERMS, [rules](https://docs.github.com/en/rest/repos/rules) |
| Rule types include `creation`, `update`, `deletion`, `pull_request`, `required_status_checks`, `non_fast_forward`; ruleset targets `branch`, `tag`, `push` | confirmed | [rules](https://docs.github.com/en/rest/repos/rules) |
| Branch and tag rulesets on the Free plan for public repositories | not stated in the pages read; tested (below): both hold | [about rulesets](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-rulesets/about-rulesets) |
| PR files: at most 3000; `changed_files` is in the single-PR response, not the list | confirmed | [pulls](https://docs.github.com/en/rest/pulls/pulls) |
| Trees with `recursive`: at most 100,000 entries / 7 MB, `truncated` when over; Contents: read | confirmed | [trees](https://docs.github.com/en/rest/git/trees) |
| `GET …/hash-algorithm` reports `sha1` or `sha256`; Metadata: read | confirmed (SHA-256 support itself not documented) | [repos](https://docs.github.com/en/rest/repos/repos) |
| Which commit's workflow file a push or same-repository PR runs, and that those runs get secrets | not documented in the pages read; tested (below): the pushed commit's, with secrets | [events](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows) |
| A deploy key with write access can push changes under `.github/workflows/` | not documented ("can perform the same actions as an organization member with admin access"); tested (below): it cannot | [deploy keys](https://docs.github.com/en/authentication/connecting-to-github-with-ssh/managing-deploy-keys) |
| Environment secrets reach only jobs that name the environment; deployment branch rules available for all public repositories | confirmed | [deployments and environments](https://docs.github.com/en/actions/reference/workflows-and-actions/deployments-and-environments) |
| Listing repository secrets needs Secrets: read; listing environments needs Actions: read; an environment's secrets, Environments: read | confirmed | PERMS |
| Interaction limits: reading needs Administration: read; values `existing_users`, `contributors_only`, `collaborators_only`; expiry `one_day` … `six_months`, then they expire | confirmed | [interactions](https://docs.github.com/en/rest/interactions/repos), PERMS |
| A token cannot report its own permissions; `X-Accepted-GitHub-Permissions` gives an endpoint's needs only | confirmed (no such endpoint) | [troubleshooting](https://docs.github.com/en/rest/using-the-rest-api/troubleshooting-the-rest-api) |
| Fine-grained tokens can be limited to selected repositories; organisations require owner approval by default | confirmed | [personal access tokens](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens), [token policy](https://docs.github.com/en/organizations/managing-programmatic-access-to-your-organization/setting-a-personal-access-token-policy-for-your-organization) |

## Tested on a throwaway repository, 2026-11-21

A public repository created for the test in the organisation (GitHub Free plan), and deleted after.
It held a repository secret and an environment `prod` with a secret, its deployment branches limited
to `main`; `main` had no workflow. A probe workflow printed whether each secret was set (never its
value).

| Test | Result |
|---|---|
| A workflow file only on a branch, pushed with the owner's key | ran on the push; **repository secret set**; the `prod` job rejected before any step: "Branch "probe-push" is not allowed to deploy to prod due to environment protection rules." |
| A pull request from that branch, same repository | ran on `pull_request` (`refs/pull/1/merge`); **repository secret set** |
| A write deploy key pushes a change to `.github/workflows/` | **refused**: "refusing to allow an OAuth App to create or update workflow `.github/workflows/probe.yml` without `workflow` scope" (`ssh -T` with the key greeted the repository, so it was the deploy key) |
| The same deploy key pushes a change outside `.github/` | accepted |
| The owner's own key pushes the same workflow change | accepted |
| The deploy key pushes a new branch at an existing commit that holds a workflow | accepted; the workflow ran, **repository secret set** |
| The deploy key pushes an ordinary commit on a branch that has a workflow | accepted; the workflow ran, **repository secret set** |
| Branch ruleset (`deletion`, `non_fast_forward`, `pull_request`): deploy key deletes, pushes directly, force-pushes | each **refused**, `GH013: Repository rule violations` |
| Tag ruleset (`creation`, `update`, `deletion`, all tags): deploy key pushes a tag | **refused**, `GH013` |
| No ruleset: deploy key deletes a branch | accepted |

## Tested on a throwaway repository, 2026-11-23

A public repository created for the test in the organisation (GitHub Free plan), and deleted after;
`gh` 2.46.0 on the laptop, logged in as the owner. A workflow on `pull_request` with `permissions:
checks: write` had two jobs and no actions: `test`, which failed on its first attempt and passed on a
re-run (`github.run_attempt`), and `forge`, which posted a check run with the workflow's own token
(`gh api -X POST repos/<repo>/check-runs -f name=test -f head_sha=<the PR's head> -f
status=completed -f conclusion=success`).

| Test | Result |
|---|---|
| A workflow's `GITHUB_TOKEN` with `checks: write` creates a completed, successful run named `test` on the PR's head | **accepted**: listed beside the real `test`, both from the app `github-actions`; the real run's failure stayed listed (`total_count` 3: `test` failure, `forge` success, `test` success) |
| After the failed job is re-run and passes, `commits/<sha>/check-runs` with the default filter (`latest`) | lists the latest attempt's runs only (`total_count` 3, all success): **the failed attempt is dropped** |
| The same with `?filter=all` | lists both attempts (`total_count` 6), the failed run included |
| A ruleset with `enforcement: evaluate` on `~DEFAULT_BRANCH` (rule `deletion`) | **created** on the Free plan's public repository; `rules/branches/main` answers `[]`: an evaluate ruleset's rules are not listed |
| A branch `m39/integration` and an active ruleset on `refs/heads/m39/integration` | `branches/m39%2Fintegration` answers the branch; `rules/branches/m39%2Fintegration` lists `deletion` with the ruleset's id; the unencoded `rules/branches/m39/integration` answers the same |
| A ruleset's own answer to the owner (an admin) | includes `bypass_actors` and `current_user_can_bypass` |

What follows: the gate's "every run counts" rule holds against a forged run, and still lets a re-run
merge, since the default list drops the failed attempt. A workflow that grants `checks: write` lets
code from the repository post check runs under any name: no workflow in a build's repositories should
grant it ([06](../docs/06-safety.md#3-the-gate-factoryctl)).

## Seen on the organisation's repositories, 2026-11-24

Read-only calls, `gh` 2.46.0 on the laptop, logged in as the owner.

| Call | Answer |
|---|---|
| `GET repos/<private repo>/interaction-limits` | **HTTP 405**; the JSON's `message` is `Server Error` and its `errors` is the string `Interaction limits are not available for private repositories.` (`status` `"405"`); `gh`'s stderr is `gh: Interaction limits are not available for private repositories. (HTTP 405)`. `parse_failure` folds `errors` into the message. On a private repository only people with access can comment, so `doctor` passes the row |
| `GET repos/<repo>/interaction-limits` with the driver token (Administration: read) on an account with the **Write** role | **HTTP 403**, "Resource not accessible by personal access token" (2026-11-29, both test repositories); the owner's login got `{}`. `GET .../actions/permissions/workflow` answered with the same token. *To verify:* that the role is the cause. `doctor` 0.2.0 warns on exactly this message and fails on any other error |
| `GET repos/<repo>/environments` on a repository with no environments | `{"total_count":0,"environments":[]}` |

## Checks permission on fine-grained tokens, 2026-11-29

| Fact | Result |
|---|---|
| GitHub's form for a fine-grained token offers no "Checks" permission: searching "Checks" under Add permissions answers "No items available" | seen by the owner, 2026-11-29 |
| `GET repos/<repo>/commits/<sha>/check-runs` on the public `Consultologist/fctest-sandbox` answers `200` with the `test` run, with no login; the real driver token, approved, with no Checks permission, read it too (`test success` in the list) | run, 2026-11-29 |
| The same request with a fine-grained token on a **private** repository | *to verify* (if GitHub refuses it, the gate cannot read a private repository's checks) |

## Comments: edits and deletions, 2026-12-01

Read 2026-12-01 on public issues with the owner's login on the laptop, then tried on a throwaway
`fctest-sandbox` issue as the owner in the browser and as the build's bot account with the driver's
fine-grained token (which also read the results). M39 was not touched. No ids are kept here.

**GitHub's docs:** the Write role, and a token with Issues: write, can **edit and delete anyone's
comments** on an issue. The edit history (`userContentEdits`) keeps at most 100 edits and drops the
oldest ones in between; deleting an edit's text from the history still shows who made it and when.

| | REST | GraphQL |
|---|---|---|
| who edited a comment | no | yes, for each edit (`userContentEdits`: `id`, `editor`) |
| a comment deleted by another account | the `comment_deleted` event, with who did it | `CommentDeletedEvent`, with who did it **and whose comment it was** (`deletedCommentAuthor`); neither gives the comment's id |
| a comment deleted by its own author | nothing | nothing |
| a comment's id | `id` | `fullDatabaseId` (a `BigInt`, as text), the same number |

Each edited comment had an editor on every edit, and at least 2 entries (the original under its
author, then each edit); an unedited one had none. Reading it all cost 1 of the 5,000 points an hour.

The throwaway issue had five comments by the owner:

| Done | GraphQL's record |
|---|---|
| the bot edited one twice, a second apart | the original under the owner, and both edits under the bot |
| the owner edited one | the original and the edit, both under the owner |
| the bot edited one, then the owner did | the original, the bot and the owner, each right |
| the bot deleted one | one `CommentDeletedEvent`: the bot as the actor, and the owner as its author |
| **the owner deleted one** | **nothing**, nor in REST's events or timeline, nor on the page, 5 minutes later |

No name was null. Each was tried once, as a short list without paging. *Not tried:* a later event,
the owner deleting someone else's comment, or other roles. So since 0.2.0 a recorded comment of the
owner's that has gone stops the run whoever deleted it, whatever an event says
([06](../docs/06-safety.md#rulings)).

**Seen in the same checks:** some GraphQL failures come as HTTP 200, and an answer can hold data and
errors together, so factoryctl takes any `errors` as a failed read. GraphQL's
`PullRequestChangedFile` has only the new path of a renamed file (REST gives both); it has no whole
file tree with a `truncated` mark and no field for the repository's Actions workflow permissions. So
REST stays the main API ([02](../docs/02-approaches.md#calling-github)).

*To verify* on fctest: factoryctl's own query (`src/github/comments.rs`) as written, with both lists
paged past 100 entries, the `@include(if:)` switches and the `-F` booleans through `gh api graphql`.

## How `gh` fails, 2026-12-01

`gh` 2.46.0 (Ubuntu 26.04's), with no network, a closed port and a fake token. What factoryctl
reads from each (`src/github/cli.rs`, `gh_kind`; the kinds are [06](../docs/06-safety.md#3-the-gate-factoryctl)'s):

| Case | stderr's first line | stdout | Kind |
|---|---|---|---|
| no DNS | `error connecting to api.github.com` (then `check your internet connection or https://githubstatus.com`) | empty | `unreachable` |
| a closed port | `Get "https://…": dial tcp …: connect: connection refused` | empty | `unreachable` |
| a fake token | `gh: Bad credentials (HTTP 401)` | `{"message":"Bad credentials",…,"status":"401"}` | `rejected` |
| GraphQL, a repository the token cannot see | the error's message | `{"data":{"repository":null},"errors":[{"type":"NOT_FOUND",…}]}` | `rejected` |
| GraphQL, GitHub's own failure | `Something went wrong while executing your query…` | its `errors` | `busy` |

`gh` prints an HTTP status in two forms: `<message> (HTTP 502)` when the body had a message, and a
line `gh: HTTP 502` when it had none (an HTML page, say); both are read (review C2). A network failure
is read only from stderr's first line, in Go's own wording (`<Method> "https://…": <failure>`), so a
message inside GitHub's JSON is never taken for one.

Seen again in the container test on 2026-12-03 (rows G1, [systemd-notes](systemd-notes.md#the-login-checks-rows-2026-12-03-020-task-15)): the
no-DNS and closed-port lines, word for word. *To verify:* the server's `gh` gives the same lines; a real secondary rate limit (its status and
message); and that every failure of a GraphQL call reaches stdout as JSON.

## A pull request's own commits, 2026-12-18 (0.3.0, #100)

Read in GitHub's REST documentation on 2026-12-18, not run (no call against a real repository):

| Endpoint | What the docs say |
|---|---|
| `GET pulls/<n>/commits` | "Lists a maximum of 250 commits for a pull request. To receive a complete commit list for pull requests with more than 250 commits, use the List commits endpoint." |
| `GET compare/<base>...<head>` | Without `per_page` or `page`, "the returned list is limited to 250 commits"; "To process a response with a large number of commits, use a query parameter (per_page or page) to paginate the results" (`per_page` at most 100); `total_commits` is a required number; "The list of changed files is only shown on the first page of results", up to 300 files for the whole comparison |
| `GET commits/<ref>` | a commit's `files`: over 300, pagination link headers "up to a limit of 3000 files"; nothing said about a merge commit's list or which parent it is against |
| `GET repos/<owner>/<repo>` | `allow_squash_merge`; "To view merge-related settings, you must have the contents:read and contents:write permissions" |
| a ruleset's `pull_request` rule | `allowed_merge_methods`: "Array of allowed merge methods. Allowed values include `merge`, `squash`, and `rebase`. At least one option must be enabled." (documented under creating a ruleset; `rules/branches/<branch>` gives the rule without a schema) |
| `PUT pulls/<n>/merge` | `merge_method` `merge`, `squash` or `rebase`; 405 "if merge cannot be performed", 409 "if sha was provided and pull request head did not match" |

So factoryctl does not use a commit's file list, whose merge-commit meaning the docs do not give:
it lists the commits with `compare/<integration branch's newest commit id>...<head>`, 100 a page,
checks the count against `total_commits`, and compares each commit's tree (`git/trees`, which
says when it is `truncated` and gives modes, so links too) with each parent's. It reads at most 250
commits, GitHub's own limit for a pull request's list, and stops for the owner above that.

*To verify on the server:* that `compare` pages 100 commits a page past 250, with `total_commits` on
every page, and in which order; that a squash refused by the repository's setting, and by a ruleset's
`allowed_merge_methods`, answers 405 (factoryctl stops on any refusal that is not a moved head or a
refused login); that `allow_squash_merge` is in the driver token's answer; and that
`rules/branches/<branch>` carries `allowed_merge_methods` in a `pull_request` rule's `parameters`.

## A pull request's merge base, 2026-12-29 (0.5.0, #83)

From GitHub's REST docs, Compare two commits, as quoted in the 0.5.0 plan; the docs were not read
for this change; to verify against a live answer in the server test.

`GET compare/<base>...<head>` answers with `merge_base_commit`, whose `sha` is the commit where the
two meet. `per_page` pages the commits, and the changed files (up to 300) appear on the first page
only. factoryctl asks for `per_page=1`, reads `merge_base_commit.sha` alone and ignores the file
list: the changed paths come from the two trees.

**Live evidence:** the same read (`compare/<a>...<b>?per_page=1`, `merge_base_commit.sha`, through
`github::history::merge_base`) has served the pins' check (`moved_pins`) and the base-change check on
the server since 0.3.0 and 0.4.0. *To verify in the server test:* the comparison of a pull request of
more than 3,000 files answers, with no 5xx.

## Environments' deployment rules and reviewers, 2026-12-18 (0.3.0, #68)

Not read in GitHub's documentation for this change and not run: the network was not used. What
`doctor`'s `environments` row relies on, each *to verify on GitHub* (the owner's server test) unless
a row above already holds it:

| Fact relied on | Where it would be | State |
|---|---|---|
| `GET repos/<repo>/environments` lists each environment with `name`, `deployment_branch_policy` (`null`, or `protected_branches` and `custom_branch_policies`) | REST, "Deployment environments" | used since 0.1.0; an empty answer seen 2026-11-24 (above) |
| `GET …/environments/<env>/deployment-branch-policies` gives `branch_policies`, each with `name` and `type` `branch` or `tag` | REST, "Deployment branch policies" | *to verify* (a rule without a `type` is read as a branch, as before) |
| each environment in the list carries `protection_rules`, and a `required_reviewers` rule lists `reviewers`, each a `type` (`User` or `Team`) and a `reviewer` (a user's `login`, a team's `slug`) | REST, "Get an environment" | *to verify*, and that the driver token (Actions: read) gets them; a row that cannot read them fails |
| a deployment waits for **one** of the listed required reviewers, any of them | Actions, "Deployments and environments", required reviewers | *to verify*; it is why the owner must be the only one |
| the tag ruleset check reads `rulesets?includes_parents=true` and each ruleset, as `run`'s `tag ruleset` check does | REST, "Rules", "Rulesets" | as above (2026-11-21) |
| a ruleset's own answer has `bypass_actors`, each an `actor_type` (`Integration`, `OrganizationAdmin`, `RepositoryRole`, `Team`, `DeployKey`, and a user's type) and an `actor_id` (`null` for some types); the repository admin role is `RepositoryRole` with `actor_id` 5; a user's actor is `User` with the user's id, as `GET users/<login>` gives it | REST, "Rulesets" (`bypass_actors`), "Users" | *to verify*, all of it; seen only that the owner's (an admin's) answer includes `bypass_actors` (2026-11-23, above). `doctor` warns when the field is missing (ruling R30) |

## An environment's secrets and the token's permission, 2026-12-22 (#124)

Checked by the owner on the test repository: `GET repos/<repo>/environments/<env>/secrets` with the
driver token (an account with the Write role) answered `200 OK` once the token had
**Environments: read**. Secrets: read and Actions: read alone are not enough for it.

## The area branches' rules, 2026-12-18 (0.3.0, #96)

Not run, and GitHub's documentation was not read for this change (no network). `doctor`'s `area
branches` row relies on these; each is *to verify on GitHub* (the owner's server test, ruling F27):

| Fact relied on | State |
|---|---|
| `GET repos/<repo>/rules/branches/<branch>` answers, for a branch not pushed yet, the rules that would apply to that name | *to verify* |
| only active rulesets' rules are listed | confirmed in the docs and for `evaluate` (2026-11-21, 2026-11-23, above); `doctor` reads each ruleset's `enforcement` anyway |
| a branch ruleset with `non_fast_forward` alone refuses a deploy key's force push, allows its normal push, and lets "Automatically delete head branches" delete the branch after its merge | *to verify* (a ruleset with `non_fast_forward` among others refused a force push, 2026-11-21, above) |

