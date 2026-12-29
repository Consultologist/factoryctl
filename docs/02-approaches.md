# 02 Approaches

The choices weighed during brainstorming, what each trades off, and which was taken.

## The language

The driver is an orchestrator that spends nearly all its time waiting: it starts `git`, `gh` and
`claude`, calls GitHub's REST API, reads JSON, applies the gate's rules, sleeps and retries. Speed
does not matter. What matters is that the gate is correct and tested, that errors are handled
carefully, and that it is easy to install and maintain.

| Option | For | Against |
|---|---|---|
| **Bash** (today) | glue is what a shell is good at; no build step | the gate is the security boundary and has no tests; fragile quoting and error handling; not POSIX anyway |
| **dash / POSIX sh** | faster start-up | speed is irrelevant here; loses arrays, `[[ ]]`, indirect reads; harder to read |
| **C#** (file-based `dotnet run driver.cs`) | the app repository's language; .NET is already on the server; xUnit tests | needs the .NET SDK wherever it runs; ties the tool to one ecosystem |
| **Rust** | one self-contained binary; strong types and explicit error handling; easy to package as a `.deb` | a toolchain and a language beside the app's |
| **Go** | one binary; `gh` itself is Go | a new language for the project, with no advantage over Rust here |
| **C** | small, total control | string, JSON and HTTP handling by hand: exactly where security bugs come from |

**Decided: Rust.** The tool is used on several repositories and installed from a package, so a
single binary with no runtime dependency is worth the extra language. Rust 1.99 is installed on the
owner's laptop.

## How much setup the tool does

| Option | For | Against |
|---|---|---|
| Only run builds | smallest | every new build repeats the M39 setup by hand, from memory |
| Run builds, and **check** the setup (`doctor`), and **print** the setup steps (`setup`) | the owner keeps every action on their account and server; nothing is forgotten | the owner still types the setup commands |
| Also **perform** the setup (keys, rulesets, labels, tokens) | fastest start | acts on the owner's GitHub account and server; more to get wrong; a larger tool to trust |

**Decided:** the middle option. `setup` prints instructions only, for now. `doctor` checks
everything the driver depends on. Performing the setup can come later, step by step, if following
the printed steps turns out to be tedious.

## Hosting the apt repository

An apt repository is static files (the `.deb` packages, and signed `Release`/`InRelease` and
`Packages` indexes), so anything that serves files over HTTPS can host it.

| Option | For | Against |
|---|---|---|
| **GitHub Pages at `packages.consultologist.ai`** | free; built and published by an Actions workflow; one DNS record | public only (fine: the repository is public) |
| Azure Storage static website | the owner already uses Azure | storage, identity and CDN set-up for no gain |
| A hosted service (Cloudsmith or similar) | they host and sign | another account; the signing key is theirs |
| A Launchpad PPA | the familiar `add-apt-repository ppa:…` | lives on Launchpad's domain, so it cannot be `ppa.consultologist.ai`; builds from source on Launchpad, awkward for Rust |

**Decided (2026-11-28):** GitHub Pages at `packages.consultologist.ai`, from a separate public
`Consultologist/packages` repository that fetches the releases and holds the signing key (a key used
only for the apt repository), so that no project holds a key or write access to it. Other names
considered: an `apt.` subdomain (first proposed), `repo.consultologist.ai/apt/`,
`ppa.consultologist.ai`. A subdomain of its own suits Pages best. See [08](08-distribution.md).

## Calling GitHub

| Option | For | Against |
|---|---|---|
| **Run `gh api` as a child process** | reuses the server's `gh` login (the fine-grained token); the same REST calls as M39; no token handling in factoryctl | one process per call; parsing `gh`'s output |
| Call the REST API directly (an HTTP client), with the token from `gh auth token` | faster; typed responses | factoryctl handles a token; more code |

**Proposed:** `gh api` as a child process for the first version: parity with M39, and no secret
ever passes through factoryctl's own code. Both use REST only: `gh`'s GraphQL commands fail on
repositories that still carry Projects (classic) data (`gh pr edit`, `gh issue close`).

**The one exception (Decided, the owner, 2026-12-01; 0.2.0):** whether the owner's rulings were
changed by someone else is read with one read-only GraphQL query, `COMMENTS_QUERY`
(`src/github/comments.rs`), through `gh api graphql`: REST names no editor of a comment and keeps no
record of who deleted one, and GraphQL's `userContentEdits` and `CommentDeletedEvent` do
([github-notes](../reference/github-notes.md#comments-edits-and-deletions-2026-12-01)). It is the
only GraphQL factoryctl sends: the `Gh` trait has `comments_page` for that query alone, never a
general GraphQL call. Every other call stays REST. A call moves only when GraphQL gives a safety
check something REST cannot, as here: GraphQL's `PullRequestChangedFile` has only the new path of a
renamed file (the protected-path rule needs the old one too; until 0.5.0 it read GitHub's file
list), it has no whole file tree with a `truncated` mark (the tamper check and, since 0.5.0, the
gate) and no field for the repository's Actions workflow permissions, and some of its
failures come as HTTP 200, or as data and errors together (both seen), so each call would need new
fail-closed rules. The query's answer is a failed read when it holds any `errors`, whatever else it
holds and whatever `gh`'s exit code.
