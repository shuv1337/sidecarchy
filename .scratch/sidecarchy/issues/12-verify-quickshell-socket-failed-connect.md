# Verify Quickshell Socket behaviour after a failed connect

Type: task
Status: resolved
Blocked by: —
Map: ../map.md

## Question

Research ticket *Quickshell 0.3.1 IPC and socket capabilities* derived from source that a `Quickshell.Io.Socket` whose first connect fails (no socket file / nobody listening) becomes permanently inert — no `disconnected`, `connected` toggles are no-ops — and only recreating the QML object yields a fresh attempt. The supervision decision makes the Controller depend on exactly this path (reconnect after shell restart, detect absent Backend). Confirm empirically, read-only for the desktop: run a throwaway `quickshell -p` config from `/tmp/opencode` (its own instance, not Omarchy's shell) that connects a `Socket` to a nonexistent path, then to a path that appears later, and to a path whose server exits; log `connected`/`error` transitions. Record which sequence(s) require object recreation so *Control and status protocol* can specify the reconnect strategy.

## Answer

Resolved 2026-09-08 (PDT). Findings: [../research/12-quickshell-socket-verification.md](../research/12-quickshell-socket-verification.md); test configs in `research/qs-socket-test/`. Run against a throwaway `quickshell -p` instance from `/tmp/opencode`; Omarchy's shell was not touched.

- **Wedge confirmed, and broader than predicted:** any failed connect (`ServerNotFoundError`) permanently wedges the `Socket` object — including one that had connected successfully before and lost its peer. Toggling `connected` or `path` never recovers it; `write()` reports "device not open".
- **Recreate works:** a fresh `Socket` (Loader/`createObject`) connects immediately and round-trips lines through `SplitParser`.
- **Peer close is observable:** `error(1)` then `connectedChanged -> false`; the object remains reusable only if its next connect succeeds.
- **Rule for *Control and status protocol*:** the Controller must recreate the `Socket` object for every connect attempt (e.g. Loader toggled by a `Timer`), never reuse one across a failed attempt. Treat `error` as advisory, `connectedChanged` as the transition.
