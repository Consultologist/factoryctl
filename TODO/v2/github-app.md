# Short-lived credentials through a GitHub App (question 26)

**Decided: not v1** (2026-11-27). Moved from `docs/10-open-questions.md`, question 26.

Instead of personal tokens on machine accounts (question 25), an organisation-owned App acts as
`<app>[bot]`, and its installation tokens expire within an hour and can be narrowed per session.

It costs factoryctl three things the design does not have:

- minting tokens (a JWT signed with the App's private key, *to verify*);
- refreshing a session's token during a session longer than an hour (`gh` reads `GH_TOKEN` once);
- handing a token to a session through the session service.

The private key is as valuable as the driver token. Commit signing still needs a GPG key on a
person's account (a bot cannot hold one, *to verify*).

Status: machine accounts first; the owner may choose an App once factoryctl runs real builds.
