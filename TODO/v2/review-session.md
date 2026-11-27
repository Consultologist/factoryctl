# A review session over a merged pull request (question 27)

**Decided: not v1** (2026-11-27). Moved from `docs/10-open-questions.md`, question 27.

`factoryctl review <build> <area>`: a read-only Claude Code session with a fixed prompt that checks
the rulings landed in code and sorts the PR's "decisions made during build" for the owner, writing
a report file (`TODO/2026-11-23-check-github-proposal.md`, item 4).

It needs its own locked-down session (reading tools only, no posting, under the guard and the
managed settings) and adds a model call to the tool.

Status: until the first factoryctl build, the owner's agent does it in conversation, as in M39.
