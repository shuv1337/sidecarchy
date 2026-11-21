# Graceful stop, SIGTERM, and singleton guard

Type: grilling
Status: resolved
Blocked by: 04
Map: ../map.md

## Question

The backend handles SIGINT only, has no process lock, and `plan_sweep` removes any ledger-recorded live virtual output regardless of who owns it. Decide: SIGTERM semantics (same as SIGINT?), a stop-timeout and escalation policy on the controller side, a singleton/lock acquired **before** the stale sweep, whether the lock lives in `$XDG_RUNTIME_DIR` or the state dir, what "Disconnect reported success" must wait for (output removed and confirmed via Hyprland readback?), and the recovery operation for orphaned managed outputs after SIGKILL.

## Answer

Resolved 2026-09-08 (PDT) in one native Plannotator interview round — [grilling/06-round-1.interview.json](../grilling/06-round-1.interview.json) / [06-round-1.result.json](../grilling/06-round-1.result.json); every recommendation accepted.

1. **Signals unified.** SIGTERM, SIGINT, and the socket `stop` command all enter the same graceful path: `stopping` → cancel the session → tear down the output → clear the ledger entry → `bye{reason: stopped}` → exit 0. A **second** SIGINT/SIGTERM during `stopping` is the escape hatch: skip remaining cleanup, exit 1, leave the ledger entry for `--recover`. (Adds a SIGTERM handler alongside the existing `ctrl_c`; there is no sender→receiver "closing" message in the wire protocol, so the iPad simply sees a TCP close.)
2. **Stop timeout.** Unit launched with `-p TimeoutStopSec=10` (systemd escalates to SIGKILL). After sending `stop`, the Controller waits up to 10 s for `bye` or unit-inactive, then runs `systemctl --user stop sidecarchy-session`, then reports "stop failed" with the journal hint. The same 10 s window bounds lease-expiry self-stop.
3. **Singleton lock.** `flock(LOCK_EX|LOCK_NB)` on `$XDG_RUNTIME_DIR/sidecarchy/lock` (dir `0700`), taken **first** by every Session run — plugin or plain CLI — and by `--recover`, before the stale sweep, before unlinking a stale control socket, and before creating an output. Failure → exit 10 with "another opendisplay-hypr session is running (pid N)". `--list` and `--capabilities` do not take it. The lock file's pid is diagnostic only; flock release on process death means no stale-lock handling.
4. **Disconnect success criterion.** `stopping` → `compositor.remove` → readback `live_outputs` confirms the name is gone → `clear_output` → `bye{stopped}` → exit 0. If removal fails or readback still lists it: keep the ledger entry, `bye{reason: error, last_error}`, exit 1. The Controller shows "disconnected" only on `bye{stopped}` or unit-inactive with exit 0; anything else shows the error with a *Recover* action. (Today's `teardown()` has no readback — this is new backend work.)
5. **`--recover`.** Take the lock (exit 10 if a Session holds it — never sweep a live session's output) → run the existing `plan_sweep`/`commit_sweep` → print the `schema:1` JSON report → exit 0. Parked-workspace records are left untouched; every Session start still runs the same sweep after the lock.
6. **Stop during `sleeping`.** Nothing to remove; keep the parked record so the next Session for that iPad restores its workspaces; `bye{stopped}`; no special UI.

Consequences: *Lifecycle UX matrix* can now state exact outcomes for stop/kill/logout paths. *Distribution* must document the runtime-dir lock/socket as owner-only state. *UI surface* needs a *Recover* action and a "stop failed" condition.
