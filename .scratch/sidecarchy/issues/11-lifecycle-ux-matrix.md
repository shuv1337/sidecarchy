# Lifecycle UX matrix

Type: grilling
Status: resolved
Blocked by: 04, 06
Map: ../map.md

## Question

For each event — shell hot reload, `omarchy-restart-shell`, plugin disable, plugin remove while connected, logout, backend crash, controller crash, receiver sleep, receiver closing, iPad lock/wake, Hyprland monitor hot-plug — decide what the user should observe: stream continues / pauses / ends; output kept or removed; workspaces parked or restored; reconnect automatic or manual; what the widget shows. This becomes the acceptance matrix in the spec.

## Answer

Resolved 2026-09-09 (PDT) in one native Plannotator interview round — [grilling/11-round-1.interview.json](../grilling/11-round-1.interview.json) / [11-round-1.result.json](../grilling/11-round-1.result.json). Seven recommendations accepted; Omarchy-drift handling deviates (user chose *ignore*).

Backend timing facts the matrix relies on: redial every 1 s; Session ends after 10 s disconnected (`GraceExpired`) or 3 refusals; output kept while redialing, removed when the Session ends; sleep tears down the output and parks workspaces, wake restores them; Controller lease 30 s; unit `BindsTo=graphical-session.target`, `TimeoutStopSec=10`.

### Lifecycle matrix (decided behaviour)

| Event | Stream | Output / workspaces | Widget | Panel | Notification |
|---|---|---|---|---|---|
| Plugin hot reload (files change) | continues | unchanged | rebinds, same glyph | unchanged | — |
| `omarchy-restart-shell` / shell crash, back < 30 s | continues | unchanged | resyncs after reattach | resumes live state | — |
| Shell away ≥ 30 s | lease expires → clean stop | output removed; parked record kept | dim `󰍹` on return | dim "Session ended: shell was away" + Reconnect | yes (lease_expired) |
| Plugin disable / remove while streaming | ends within 30 s via lease (no stop sent) | output removed | (gone) | (gone) | — |
| Logout | SIGTERM → clean stop | output removed | — | — | — |
| Backend crash (SIGKILL/panic) | ends | Controller auto-runs `--recover` → output removed; parked record kept | urgent `󰅙` | urgent "Session crashed · display removed" + Open logs + Reconnect | yes (crash) |
| Controller QML failure | continues (lease) | unchanged | as shell restart | as shell restart | — |
| Backend unresponsive (unit active, 10 failed connects) | unknown | untouched | urgent `󰀦` | "Session unresponsive" + Stop session + Open logs; never auto-kill | — |
| iPad lock (receiver sleep) | paused | output torn down; workspaces parked | `󰤄` | "Asleep · display removed, workspaces parked"; toggle stays on | — |
| iPad wake | resumes | output recreated; workspaces restored | `󰍺` accent | streaming | — |
| OpenDisplay app closed (`closing`) | ends: `receiver_closed` | output removed | dim `󰅙` | **dim** "Session ended: receiver closed" + Reconnect; toggle off | — |
| Receiver unreachable (network drop / range) | retrying, 1 s redials, ≤ 10 s | output kept | `󰑐` + attempt | "Retrying · attempt n · next in …s"; progress line; toggle on | — |
| …grace expires | ends: `receiver_withdrawn` | output removed | dim `󰅙` | dim "Session ended: receiver unreachable" + Reconnect | yes |
| Receiver refuses ×3 | ends: `receiver_refused` | output removed | urgent `󰅙` | urgent "Receiver refused — is OpenDisplay open?" + Reconnect + Open logs | yes |
| Identity mismatch after `hello` | ends: `identity_mismatch`; no output ever created | — | urgent `󰅙` | urgent "Identity mismatch" + Rescan + Open logs | yes |
| Hyprland config reload | continues | Backend reapplies placement | — | — | — |
| Other monitor hot-plug | continues | Backend re-evaluates placement | — | Session › Output row updates | — |
| System suspend/resume | usually → unreachable path | as above | as above | as above | as above |
| Shell down, user runs `opendisplay-hypr ctl stop` | clean stop | output removed | — | — | — |

### Cross-cutting decisions
- **Notifications:** `notify-send` only on unexpected ends — crash, `lease_expired`, `receiver_withdrawn`, `receiver_refused`, `identity_mismatch` — with the panel notice's wording. Never on connect, sleep, wake, or user-initiated disconnect.
- **Multi-monitor:** widgets are pure views bound to the Controller; no widget instance launches any process or registers IPC; panel open/close is per-screen via the built-in summon routing. No election.
- **Omarchy version drift — ignore** *(user choice)*: the spec assumes the current Omarchy facade layer; no feature detection or "Omarchy too old" condition. Risk accepted: on a pre-facade shell the plugin fails with QML errors rather than a friendly notice. README states the Omarchy version tested.

### Acceptance matrix (pass criteria for the build)
Each row is a test; observe before/after: Hyprland monitors (`hyprctl monitors -j`) and workspace→monitor mapping, ledger contents, `systemctl --user status sidecarchy-session`, widget glyph, panel state, iPad display.

1. **Install/remove:** `makepkg -si` from `packaging/arch` installs `/usr/bin/opendisplay-hypr`; `omarchy plugin add` + enable shows the widget in idle; `omarchy plugin remove` leaves no unit, socket, or lock behind; `pacman -R` removes the binary and README/LICENSE only.
2. **Backend conditions:** missing binary → "backend missing" with the install command; `--capabilities` proto out of range → "incompatible"; hand-run CLI session → "External session", Connect disabled, CLI untouched.
3. **Discovery/selection:** `--list --json` matches the schema with per-transport errors as data; selected key re-resolves at Connect; missing key → "not found", no substitution; `--expect-id` mismatch → `identity_mismatch`, no output created; id-less receiver → streaming with "unverified".
4. **Connect/stream:** one click from idle → streaming; Session block populated from `state`/`stats`; settings from shell.json reach the Backend arguments and `devices.toml`.
5. **Every lifecycle row above** produces exactly the stated outcome; Disconnect reports success only after Hyprland readback confirms the output is gone.
6. **Stop paths:** SIGINT, SIGTERM, socket `stop`, `ctl stop`, and `systemctl --user stop` all end in `bye{stopped}` / exit 0 with the output removed; second signal exits 1 and leaves the ledger entry; `--recover` then removes it and reports it.
7. **Singleton:** second Session (plugin or CLI) exits 10 without touching the first's output; `--recover` exits 10 while a Session holds the lock.
8. **Reconnect logic:** Socket recreated per attempt (no wedge after a failed connect); backoff 250 ms→2 s; unresponsive after 10 failures with Stop offered.
9. **CLI unchanged:** without the new flags, `opendisplay-hypr` behaves as before (no socket, no lock file semantics change beyond exit 10 on collision).
10. **IPC/keybind:** `omarchy-shell shell toggle dev.shuv.sidecarchy` opens/closes the panel on the focused monitor; `omarchy-shell dev.shuv.sidecarchy toggle|connect|disconnect|status|rescan` behave as specified; duplicate handler registration does not occur with multiple monitors.
11. **Accessibility:** panel fully keyboard-operable (arrows, Enter, Esc); every state has a glyph or word; `prefers-reduced-motion` disables animation.

Consequences: the map's remaining fog is closed by this ticket (notifications, multi-monitor coordination, Omarchy drift, acceptance matrix). No open tickets remain — the route to the destination is clear; hand off to `/to-spec`.
