# Quickshell 0.3.1 `Socket` — empirical verification of failed-connect behaviour

Verified 2026-09-08 (PDT) on the local machine: Quickshell 0.3.1 (Arch), Qt 6, inside the live Hyprland session, using a **throwaway** `quickshell -p /tmp/opencode/qs-socket-test/shell*.qml` instance (its own process; Omarchy's shell untouched). Server: `socat UNIX-LISTEN:<path> EXEC:cat` started/stopped from a Quickshell `Process`. Configs preserved in [`qs-socket-test/`](qs-socket-test/).

## Results

| # | Scenario | Observed | Verdict vs research 01 prediction |
|---|---|---|---|
| 1 | `connected: true` before any server exists | `error(2)` (`ServerNotFoundError`), `connected` stays `false` | as predicted |
| 2 | Server appears; `connected=false` then `connected=true` on that same object | **no** `connectedChanged`, `connected=false`, `write()` → `QIODevice::write: device not open` | **wedge confirmed** |
| 3 | Same object: `path=""` then `path=<real>`, `connected=true` | still `connected=false` | wedge survives path toggle |
| 4 | Fresh `Socket` created via `Loader` while server present | `connectedChanged -> true` immediately; echo round-trip via `SplitParser` works | recreate works |
| 5 | Connected socket, **peer closes** (server SIGTERM) | `error(1)` (`PeerClosedError`) then `connectedChanged -> false` | peer close is signalled |
| 6 | After peer close, `connected=true` while server present again | reconnects, echo works | reusable after peer close |
| 7 | Client-initiated `connected=false`, then `connected=true` | `connectedChanged` false → true, echo works | reusable |
| 8 | After peer close, `connected=true` while **no** server (failed retry), then server appears, `connected=false`/`true` | `error(2)`, then **no** `connectedChanged`, `write()` → device not open | **wedge also after a previously successful connection** |

Note on run 1: the `fork` socat variant left its per-connection child alive on SIGTERM, so the "server gone" step in that run was not a real peer close; run 2 (no `fork`) is authoritative for rows 5–8.

## Rules the protocol design must respect

1. **Any** failed connect attempt (`ServerNotFoundError`) permanently wedges that `Socket` object, regardless of prior success. Toggling `connected` or `path` does not recover it.
2. Recovery is only by **destroying and recreating** the `Socket` (Loader `active` toggle or `createObject`).
3. A peer close (backend exit) is observable (`error(1)` + `connected=false`) and the object stays usable **if** the next connect succeeds.
4. Therefore a reconnect loop must **recreate the `Socket` per attempt**, or gate each attempt on a pre-check that the socket path exists (still racy — recreate-per-attempt is the safe rule).
5. `error` fires **before** `connectedChanged` on peer close; a controller should treat `error` as advisory and `connectedChanged` as the state transition.
6. Echo/`SplitParser` newline framing behaves as documented.
