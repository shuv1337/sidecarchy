# Security audit data: opendisplay-hypr

Documents **v0.2.0** · Collected 2026-12-07

> This page lists what automated checks and Marketplace review hardening observed. It is not a penetration test or a guarantee. Secret values are never shown.

## Marketplace review hardening (`v0.2.0`, `omacom/omarchy-plugin-marketplace#16852`)

- **Revocation shutdown confirmation:** `stop_revoked` now fails closed if the control socket closes before reporting active session `state` or before confirming revoked session shutdown with `bye`, emitting `stopped_active: false` with a warning instead of reporting success.
- **Bounded receiver queues & diagnostic history:** `Runtime` separates high-frequency receiver input onto a bounded channel (256 slots) distinct from lifecycle events and `oneshot` shutdown, `VirtualPointer` uses a bounded event queue (256 slots) that preserves `reconfigure` and `release_all` delivery under flood, and unknown receiver message-type sets in `Machine`, `RuntimeHandler`, and `PatternSource` are capped at 64 entries.
- **Input overflow (`v0.2.2`)** — Both 256-event queues discard stale input and release the pointer on overflow, even if the dropped event was the last one in a drag.
- **Input across reconnects (unreleased)** — Receiver input is tagged with an input epoch that advances on overflow and whenever a connection ends or begins. Input from an older epoch is discarded and the pointer released before any input from the next connection is injected, without waiting for the dead connection to flush.
- **Local-checkout packaging:** `packaging/arch/PKGBUILD` builds strictly from the verified local checkout (`source=()`, `--locked`) and `Service.qml` / docs install and upgrade commands point at `~/.config/omarchy/plugins/dev.shuv.sidecarchy/packaging/arch` instead of fetching a mutable remote git tag.

## Summary

- High: **0**
- Medium: **1**
- Low: **3**

## Checks performed

- Text files scanned for secret-like strings: 83
- Security policy (`SECURITY.md`): missing
- GitHub Actions workflows reviewed: 1
- Lockfiles: Cargo.toml: Cargo.lock

## Findings

| Severity | Check | Location | Note |
|---|---|---|---|
| med | `workflow-no-permissions` | `.github/workflows/ci.yml` | no top-level permissions block (default token scope may be broad) |
| low | `gitignore-env` | `-` | .gitignore does not ignore .env files |
| low | `no-security-policy` | `-` | no SECURITY.md (how to report a vulnerability is undocumented) |
| low | `workflow-unpinned-action` | `.github/workflows/ci.yml:17` | third-party action Swatinem/rust-cache pinned to 'v2', not a commit SHA |

## Dependency audit

Not run. Re-run with `--run-audits` to query ecosystem advisory databases (uses the network).

## Reporting a vulnerability

See `SECURITY.md` if present. If it is missing, open a private security advisory on the repository host instead of a public issue.
