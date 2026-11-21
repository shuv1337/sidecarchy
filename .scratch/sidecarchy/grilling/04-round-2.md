# Backend supervision model — grilling round 2

Ticket: [Backend supervision model](../issues/04-backend-supervision-model.md) · Map: [Sidecarchy](../map.md)

**Settled in round 1:** transient `systemd-run --user` unit owns the backend · per-connection process (one process = one Session with one Receiver) · stream survives shell restart and the controller reattaches · controller lease with grace.

Answer each question by annotating the option you choose (or write your own). Recommended answer is marked ➡️.

---

## Q5 — Lease semantics

What counts as "a controller is attached", how long is the grace, and does a hand-run CLI get a lease at all?

**(a) Open control connection, 30 s, opt-in flag** ➡️
Lease = an open connection on the control socket. The backend starts the grace timer on last-connection-close and stops cleanly at 30 s unless a controller reconnects. The lease exists only when launched with the control-socket flag; a plain CLI run behaves exactly as today (SIGINT to stop).

**(b) Heartbeat messages, 30 s**
Controller sends a periodic ping; 30 s of silence = stop. More robust to half-open sockets, more protocol surface.

**(c) Different grace**
Give the number (10 s, 60 s, 5 min…).

---

## Q6 — Stale recovery

A SIGKILLed backend leaves a managed output until the next backend start sweeps it. Who triggers recovery, and when?

**(a) Backend sweeps at start; controller runs recover at plugin load** ➡️
The existing start-time sweep stays (gated by the singleton lock, next ticket). Additionally, when the controller loads and finds no live session unit, it runs a short-lived `opendisplay-hypr --recover` (controller-owned `Process`, safe to SIGKILL, creates nothing) so an orphan output disappears as soon as the shell is back rather than at the next Connect.

**(b) Backend start only**
No controller-side recovery; an orphan output persists until the user hits Connect.

**(c) Controller asks first**
Controller detects the orphan and shows a "Remove stale display?" action instead of sweeping automatically.

---

## Q7 — Unit identity and session binding

How is the transient unit named and bound?

**(a) Fixed name, bound to the graphical session** ➡️
`sidecarchy-session.service`, `--collect`, `-p BindsTo=graphical-session.target -p After=graphical-session.target`. `systemd-run` refuses a second launch while the unit exists (unit-level singleton); logout stops it with SIGTERM (handled next ticket); failed units are garbage-collected.

**(b) Fixed name, no session binding**
Stream outlives logout until Hyprland's IPC socket vanishes. Not recommended.

**(c) Per-receiver unit names**
`sidecarchy-session@<receiver>.service`. Only useful for multi-device, which is out of scope.

---

## Q8 — CLI coexistence

Plugin enabled, and you start `opendisplay-hypr` by hand in a terminal (or a CLI session is already running when the shell loads). What does the controller do?

**(a) Detect, show "external session", never attach** ➡️
The backend lock (next ticket) makes the two mutually exclusive. Controller sees the lock / absent socket, shows "external session running" with Connect disabled, and never kills it. CLI sessions expose no control socket unless the flag is passed.

**(b) Attach to any session that has a socket**
If the hand-started CLI was given the control-socket flag, the controller attaches and drives it like its own. Handy for debugging; blurs ownership.

**(c) Plugin wins**
Controller stops the external session and takes over. Surprising.
