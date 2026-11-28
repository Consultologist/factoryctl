# A release signal from factoryctl to the packages repository

**Not for v1.** v1 publishes **daily and on demand** (option A, decided 2026-11-28): the
`Consultologist/packages` publish workflow fetches the releases on a schedule, and after a tag the
owner runs `gh workflow run publish --repo Consultologist/packages` or waits for the daily run.
factoryctl holds no token for `packages` and sends no signal ([docs/08](../../docs/08-distribution.md)).

## Option B: the release tells `packages` to publish

- At the end of factoryctl's release workflow, a `repository_dispatch` event is sent to
  `Consultologist/packages`, and its publish workflow also listens for that event.
- **The token it needs:** a fine-grained personal access token, scoped to `Consultologist/packages`
  only, with **Contents: write** (the permission `repository_dispatch` requires), with an expiry, stored
  as an Actions secret in factoryctl.
- **What a leak allows:** pushing to `packages`, whose publish workflow runs with the signing subkey.
  A leaked token could change that workflow and sign a package of the attacker's choosing, which
  every server would then install. The workflow's checks (allowed package names, `SHA256SUMS`) and the
  branch ruleset and the `main`-only `github-pages` environment narrow this, but do not remove it.
- **The tighter form:** a GitHub App installed on `packages` alone, with only the permission to send
  the event and short-lived installation tokens, so no long-lived secret sits in factoryctl.

## When to revisit

If waiting for the daily run, or running the workflow by hand after each tag, gets in the way.
