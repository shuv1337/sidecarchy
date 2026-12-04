# Security audit data: opendisplay-hypr

Documents **v0.1.2** · Collected 2026-12-04

> This page lists what automated checks observed. It is not a penetration test or a guarantee. Secret values are never shown.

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
