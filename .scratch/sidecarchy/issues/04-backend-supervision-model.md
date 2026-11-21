# Backend supervision model

Type: grilling
Status: resolved
Blocked by: 01, 02
Map: ../map.md

## Question

Who owns the backend process? Options on the table: (a) a `keepLoaded` Sidecarchy controller owning a Quickshell `Process` directly; (b) an independent user-session supervisor (`systemd --user` unit or equivalent) the controller talks to over a socket, with a lease so backend cleanup outlives shell teardown; (c) hybrid — controller-owned normally, with a detached hand-off on shell restart. Decide against the validated facts: Quickshell destroys → SIGKILL with no escalation; `keepLoaded` survives hot reload but not disable/remove/restart; Omarchy installs no units. Settle the ownership model, who does stale-output recovery, and what happens to the stream across shell restart.

## Answer

Resolved 2026-09-08 (PDT) over two grilling rounds (round 2 via Plannotator: [grilling/04-round-2.md](../grilling/04-round-2.md), all recommended options accepted).

1. **Ownership — transient `systemd-run --user` unit.** The Controller launches the Backend as `systemd-run --user --unit=sidecarchy-session --collect -p BindsTo=graphical-session.target -p After=graphical-session.target -- opendisplay-hypr …` and talks to it over an owner-only control socket. Rationale: a Quickshell `Process` is SIGKILLed on destruction with no grace and dies with every shell restart; Omarchy installs no units; on Omarchy the user manager already holds `HYPRLAND_INSTANCE_SIGNATURE`/`WAYLAND_DISPLAY` (research 02), so no env plumbing is needed. `startDetached` rejected as untracked.
2. **Shape — per-connection process.** One Backend process = one Session with one Receiver; nothing runs while idle. Discovery scans are separate short-lived `opendisplay-hypr --list …` processes owned by the Controller (safe to SIGKILL; create no output).
3. **Shell restart — stream continues.** The Backend keeps streaming; the new Controller finds the socket, resyncs state, and shows "streaming" again.
4. **Orphan policy — Controller lease with grace.** Lease = an open connection on the control socket. On last-connection-close the Backend starts a 30 s grace timer and then stops cleanly (removes its Managed output) unless a Controller reconnects. Explicit Disconnect stops immediately. The lease exists only when the Backend is launched with the control-socket flag; a plain CLI run is unchanged.
5. **Stale recovery — both sides.** The Backend's existing start-time sweep stays (gated by the singleton lock, see *Graceful stop, SIGTERM, and singleton guard*). Additionally, when the Controller loads and finds no live Session unit, it runs a short-lived `opendisplay-hypr --recover` so an orphan output disappears as soon as the shell is back.
6. **Unit identity — fixed name, session-bound.** `sidecarchy-session.service`; `systemd-run` refusing a second launch is the unit-level singleton; logout stops the Backend via SIGTERM; `--collect` garbage-collects failed units.
7. **CLI coexistence — detect, never attach, never kill.** The Backend lock makes plugin and hand-run sessions mutually exclusive. The Controller shows "external session running" with Connect disabled. CLI sessions expose no control socket unless the flag is passed.

Consequences for other tickets: *Control and status protocol* must define the socket path under `$XDG_RUNTIME_DIR`, reconnect-by-recreate for Quickshell `Socket`, and the `--recover` / `--list` / control-socket CLI flags. *Graceful stop* must define SIGTERM as clean stop (logout path) and the lock acquired before sweep. *Distribution* need not install a unit file.
