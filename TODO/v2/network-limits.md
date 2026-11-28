# Network limits for a session (question 29), and the herdr adapter

**Decided: not v1** (2026-11-27). The risk is written down in `docs/06-safety.md` ("What
factoryctl does not protect against").

## An allow-listing proxy

A session can point a package manager (or anything else) at any host for its own run. A planted
package source dies with the session's home, but within the session nothing limits which packages
or hosts it reaches. Only network control can limit it. Candidates: an allow-listing proxy with
direct access blocked, or a local package feed. A separate layer from the session's home.

`IPAddressAllow=` is not the answer: it takes addresses, prefixes and `any`, `localhost`,
`link-local`, `multicast`, no host names, and does nothing without eBPF cgroup support
(`systemd.resource-control(5)`, systemd 257, checked 2026-11-26).

## A herdr adapter

Outside the core: a tool such as herdr reads `factoryctl events` through an adapter of its own, as
the driver user (docs/04, integrations; the plan 2 note). Not built in v1.
