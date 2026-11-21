# Spec: Sidecarchy — Omarchy plugin for the OpenDisplay sender

Status: ready-for-agent
Published: 2026-09-09 (PDT)
Source map: [map.md](map.md) (12 resolved decision tickets under `issues/`); glossary [`CONTEXT.md`](../../CONTEXT.md); product/design context [`PRODUCT.md`](../../PRODUCT.md), [`DESIGN.md`](../../DESIGN.md); visual reference [`prototype/sidecarchy-panel.prototype.html`](prototype/sidecarchy-panel.prototype.html); research under `research/`; validated background [`docs/SIDECARCHY-RESEARCH.md`](../../docs/SIDECARCHY-RESEARCH.md).

Vocabulary follows `CONTEXT.md`: **Sidecarchy** (the plugin), **Backend** (the `opendisplay-hypr` process), **Receiver** (an iPad running OpenDisplay), **Controller** (the single plugin service), **Session**, **Lease**, **Control socket**, **Controlled mode**, **Session lock**, **Recover**, **External session**, **Selection key**, **Install ID**, **Managed output**, **Transport**.

## Problem Statement

I have a native Rust sender that turns my iPad into a Hyprland display, but using it means a terminal, remembering flags, and hoping I stop it cleanly. There is no glanceable indication in the bar that the stream is alive, asleep, or broken; discovery picks the first receiver it finds; and if the sender dies without cleanup, a phantom monitor lingers until I remember to start it again. Omarchy has a plugin system with exactly the right surface — a bar widget with a panel — but it clones QML only: it will not build, install, or supervise a native process, and its process model kills children without grace.

## Solution

Sidecarchy is an Omarchy Quattro plugin (`dev.shuv.sidecarchy`: one `service` Controller plus one `bar-widget` with a nested panel) that drives the existing Backend without ever owning it as a child process. The Backend gains a **Controlled mode**: launched by the Controller as a transient `systemd --user` unit, it exposes an owner-only NDJSON **Control socket**, honours a 30 s **Lease**, stops cleanly on any signal, takes a **Session lock** before touching outputs, and can **Recover** stale outputs. The panel — indistinguishable in craft from Omarchy's Bluetooth panel — lists receivers over Wi-Fi and USB, remembers an explicit selection by stable identity, connects in one click, and reports only what the Backend has confirmed. The Backend is installed separately as an Arch package from this repository; the plugin detects a missing or incompatible Backend and says so.

## User Stories

### Install and setup
1. As an Omarchy user, I want to install the Backend with one documented `makepkg -si` command, so that the native dependencies are handled by pacman and nothing runs as root at runtime.
2. As an Omarchy user, I want to add the plugin with `omarchy plugin add <repo>` and enable it, so that the widget appears in my bar with no build step.
3. As an Omarchy user, I want the widget to tell me when the Backend is not installed, and show me the install command, so that I am never left with a dead button.
4. As an Omarchy user, I want the widget to tell me when the Backend is too old or too new for the plugin, and show me the upgrade command, so that version mismatches are explicit.
5. As a developer, I want to point the plugin at a development build of the Backend via a `backendPath` setting, so that I can test without installing the package.
6. As an Omarchy user, I want removing the plugin to leave no unit, socket, lock, or config behind, so that removal is honest.
7. As a marketplace reviewer, I want the repository to have a root manifest, README with install/removal commands, and license, so that it can be listed later without restructuring.

### Discovering and selecting a receiver
8. As a user, I want to see every OpenDisplay receiver reachable over Wi-Fi and over USB in one list, each tagged with its transport, so that I can pick the path I want.
9. As a user, I want the list to show "last used", "same device", and "unverified" badges, so that I can tell my iPad from a stranger's and know when identity cannot be checked.
10. As a user, I want a receiver that advertises no install ID to be clearly marked unverified, so that I am not misled into thinking it was authenticated.
11. As a user, I want my selection remembered by a stable identity (install ID or UDID), not by an IP address, so that DHCP changes do not silently point me at something else.
12. As a user, I want Connect to re-resolve my selected receiver against a fresh scan and refuse to connect to anything else if it is missing, so that I am never streamed to the wrong device.
13. As a user, I want Rescan on demand and an automatic scan when I open the panel after a while, so that the list is fresh without draining resources.
14. As a user, I want a helpful empty state ("open OpenDisplay on the iPad, or plug it in"), so that a blank list teaches me what to do.
15. As a user, I want the last-used receiver pre-selected so Connect is one click, so that the common case is fast.
16. As a user, I want the plugin never to connect on its own at login or enable, so that my desktop is never captured without my action.

### Connecting and streaming
17. As a user, I want a Connect/Disconnect toggle in the panel hero that acts on the selected receiver, so that the primary action is where Omarchy puts it.
18. As a user, I want the widget to show a distinct glyph for idle, scanning, connecting, streaming, asleep, retrying, ended, stale, and broken states, so that I can read the state at a glance without opening the panel.
19. As a user, I want the panel to show the live Session — state, receiver, output geometry and placement, encoder and delivered fps, time since start — so that I can trust what is happening.
20. As a user, I want the Session to keep streaming when my iPad wakes after lock, with my workspaces restored to it, so that sleep is not a disconnect.
21. As a user, I want the Session to keep streaming across an Omarchy shell restart or crash, so that a shell hiccup does not tear down my display.
22. As a user, I want the receiver list to fold away while streaming, so that the panel stays focused on the Session.
23. As a user, I want Disconnect to report success only after the virtual output is confirmed gone, so that "disconnected" is true.
24. As a user, I want the Backend to verify the receiver's install ID after connecting and to abort if it differs from my selection, so that a spoofed or wrong receiver never gets my screen.

### Settings
25. As a user, I want per-receiver settings for position, scale, encoder, frame rate, bitrate, and cursor visibility, so that each iPad gets the layout I want.
26. As a user, I want settings I change in the panel to win over what the Backend remembered, and to be pushed to the Backend so CLI runs match, so that there is one source of truth.
27. As a user, I want the panel to tell me when a settings change only applies to the next connection, so that I am not confused when nothing changes mid-stream.

### Failures and recovery
28. As a user, I want a crashed Backend to have its stray virtual output removed automatically and to be told what happened with a link to logs, so that a crash never leaves a phantom monitor.
29. As a user, I want a Recover action when a stale display is detected and the Backend is not running, so that I can clean up without a terminal.
30. As a user, I want a clear "receiver refused — is OpenDisplay open?" message when the app is not running on the iPad, so that I know the fix.
31. As a user, I want normal ends (I closed the app; the iPad went out of range) shown calmly, and abnormal ends (refused, mismatch, crash) shown urgently, so that alarm is reserved for real problems.
32. As a user, I want a system notification only for unexpected ends, so that I am informed when I am not looking at the bar but never nagged for expected transitions.
33. As a user, I want the plugin to detect a Backend I started by hand and leave it alone, so that CLI and plugin never fight.
34. As a user, I want the plugin to tell me when the Backend unit is running but not answering, and offer Stop, so that I am never stuck.
35. As a user, I want disabling or removing the plugin mid-stream to end the stream cleanly within 30 s, so that nothing is orphaned.
36. As a user, I want logout to end the stream cleanly, so that the next login starts from nothing.

### CLI, IPC, and keybinds
37. As a keyboard user, I want `omarchy-shell shell toggle dev.shuv.sidecarchy` to open the panel on my focused monitor, so that I can bind a key to it.
38. As a scripter, I want `omarchy-shell dev.shuv.sidecarchy toggle|connect|disconnect|status|rescan`, so that I can drive Sidecarchy from Hyprland bindings and scripts.
39. As a user, I want a documented keybind snippet for my Hyprland config that the plugin never writes for me, so that my config stays mine.
40. As a power user, I want `opendisplay-hypr ctl status|stop` to reach a running Session even when the shell is down, so that I always have an escape hatch.
41. As an existing CLI user, I want the plain `opendisplay-hypr` command to behave exactly as before when the new flags are absent, so that nothing I rely on changes.

### Accessibility and multi-monitor
42. As a keyboard user, I want the panel fully operable with arrows, Enter, and Esc, with visible focus, so that I never need the mouse.
43. As a user with reduced-motion preferences, I want all animation disabled when the system asks, so that the panel respects my settings.
44. As a user who cannot rely on colour, I want every state to also have a glyph or a word, so that the state is legible regardless.
45. As a multi-monitor user, I want one bar widget per monitor that all show the same state and never start duplicate scans or sessions, so that more monitors never mean more processes.

## Implementation Decisions

### Plugin identity and layout
- Display name **Sidecarchy**; permanent plugin ID **`dev.shuv.sidecarchy`**; used consistently for the manifest `id`, IPC target, socket/lock directory name, and unit name prefix.
- One repository: plugin files (`manifest.json`, `BarWidget.qml`, `Panel.qml`, `Service.qml`, `README.md`, `LICENSE`, optional `preview.png`) at the root; Rust sources, packaging, docs, and scripts alongside. No symlinks; build outputs stay ignored.
- Manifest: `schemaVersion 1`, `kinds: ["service", "bar-widget"]`, `keepLoaded: true`, `barWidget.allowMultiple: false`, `author` and `description` present (marketplace-strict), category *Hardware*, tags `bar`, `hyprland`, `quickshell`.
- The bar widget exposes `opened`, `open()`, `close()` so the shell's `summon`/`hide`/`toggle` routing reaches its nested panel; no `panel` kind.
- Binary/crate name stays `opendisplay-hypr`; wire identifiers (`_opensidecar._tcp`, protocol version, receiver IDs) and state paths are unchanged.

### Backend supervision
- The Controller launches the Backend as a **transient user unit**: `systemd-run --user --unit=sidecarchy-session --collect -p BindsTo=graphical-session.target -p After=graphical-session.target -p TimeoutStopSec=10 -- <backend> --control-socket <args…>`. The fixed unit name is the unit-level singleton; logout stops it via SIGTERM. Omarchy's user manager already carries `HYPRLAND_INSTANCE_SIGNATURE`/`WAYLAND_DISPLAY`/`XDG_RUNTIME_DIR`; no env plumbing.
- One Backend process = one Session with one Receiver; nothing runs while idle. Discovery (`--list --json`), capability probing (`--capabilities --json`), and recovery (`--recover --json`) are short-lived Controller-owned Quickshell `Process`es reading stdout; they create no outputs and are safe to be killed.
- The Controller never uses `startDetached`, never attaches to a hand-run Backend, and never kills one.
- Backend binary resolved from PATH (`opendisplay-hypr`) or the optional absolute `backendPath` widget setting; always passed as an argv element, never through a shell.

### Control socket protocol (proto 1) — to be written to `docs/CONTROL-PROTOCOL.md`
- `--control-socket [PATH]` enables **Controlled mode**: the socket **and** the Lease. Default path `$XDG_RUNTIME_DIR/sidecarchy/control.sock`; directory `0700`, socket `0600`. A stale socket file is unlinked only after the Session lock is held. `--lease-grace <seconds>` (default 30; `0` keeps the socket but disables the Lease).
- **Lease** = at least one open connection. On last-connection-close the Backend starts the grace timer and stops cleanly when it expires unless a connection returns. Any number of same-user connections; events are broadcast to all; commands accepted from any.
- Framing: NDJSON, UTF-8, one `{"type": …}` object per line; the Backend always terminates and flushes lines before closing.
- Backend → Controller: `hello` (first line on every connection: `{proto: 1, backend_version, pid, features}` where `features` lists transports only, e.g. `["wifi","usb"]`), then a full `state`; `state` on every transition and in reply to `status`; `stats` at 1 Hz while ≥1 connection is open (`{fps, encode_ms, queue_bytes, phone{…}}`); `bye` as the last line before exit (`{reason}`).
- Controller → Backend: `{"type":"status"}`, `{"type":"stop"}`. Nothing else in v1.
- Public states: `starting → connecting → streaming ↔ sleeping`; `retrying` (with `attempt`, `next_retry_ms`); `stopping`; terminal `ended` with `reason ∈ {stopped, lease_expired, receiver_closed, receiver_refused, receiver_withdrawn, identity_mismatch, error}`. No standalone error state; `last_error` rides on live states. Mapped from the existing internal `Phase`/`EndReason`.
- `state` payload: `{state, since_ms, receiver{transport, name, address|null, udid|null, install_id|null, protocol_version|null}, output{name, width, height, scale, position}|null, encoder{backend, fps_target, bitrate}|null, lease{attached, grace_s}, last_error|null, attempt|null, next_retry_ms|null}`. `install_id` only after the receiver's `hello`; `receiver.name` is display-only.
- `--capabilities --json` prints the `hello` object without starting a Session. `--list --json` prints `{schema:1, receivers:[…], errors:{wifi, usb}}` (exit 0 even when a transport failed). `--recover --json` prints `{schema:1, removed, forgotten, skipped}`.
- `receivers[]` row: `{transport, key, name, install_id|null, protocol_version|null, wifi{addresses, port, address}|null, usb{udid, paired_name}|null, known}`; `key` = install ID (Wi-Fi with TXT id) · `addr:<host:port>` (Wi-Fi without) · `udid:<udid>` (USB).
- Exit codes: `0` clean stop · `2` usage · `10` lock held (External session) · `11` compositor unavailable · `12` could not start (encoder/capture) · `13` receiver unreachable at start or identity mismatch · otherwise `1`.
- Tracing stays on stderr (journal under the unit); the socket carries data only; the Controller never parses stderr.
- Compatibility is by `proto` range: the plugin declares `minProto`/`maxProto`; README records the tested Backend version.

### Backend lifecycle changes
- SIGTERM, SIGINT, and socket `stop` share one graceful path: `stopping` → cancel session → remove output → **readback confirms absence** → clear ledger → `bye{stopped}` → exit 0. A second signal during `stopping` exits 1 immediately, leaving the ledger entry.
- **Session lock**: `flock(LOCK_EX|LOCK_NB)` on `$XDG_RUNTIME_DIR/sidecarchy/lock`, taken first by every Session run (Controlled or plain CLI) and by `--recover`, before the stale sweep, stale-socket unlink, and output creation. Held → exit 10. `--list`/`--capabilities`/`ctl` do not take it.
- `--recover`: lock → existing sweep → JSON report; parked-workspace records untouched; every Session start still sweeps after locking.
- Disconnect failure (removal fails or readback still lists the output): ledger entry kept, `bye{reason: error, last_error}`, exit 1.
- Stop during `sleeping`: nothing to remove; parked record kept.
- `--expect-id <install_id>`: after `hello`, mismatch → `ended{identity_mismatch}`, exit 13, no output; absent id → proceed with `last_error = "receiver identity unverified"`.
- Redial stays pinned to the launched endpoint; no mDNS re-resolution in the Backend. Existing timing kept: 1 s redial, 10 s disconnect grace, 3 refusals.
- New `opendisplay-hypr ctl status|stop`: thin socket client, prints `state` JSON or sends `stop` and waits ≤10 s for `bye`; exit 0/1; no lock.
- Launch vectors from the Controller: Wi-Fi `--control-socket --transport wifi --host <host:port> [--expect-id <id>] <settings…>`; USB `--control-socket --transport usb --usb-udid <udid> [--expect-id <id>] <settings…>`.

### Controller (Service.qml)
- Single retained service under `dev.shuv.sidecarchy`; the only object that launches processes, owns the Socket, or registers IPC. Widgets and panels are views bound to it.
- On load: run `--capabilities --json` (5 s timeout) → classify **missing** (FailedToStart/timeout — note Quickshell emits no `exited` for a missing binary) / **broken** (non-zero or unparseable) / **incompatible** (proto out of range). Re-run on every panel open and on *Re-check*.
- On load, if `systemctl --user is-active sidecarchy-session` is inactive and the capability check passed, run `--recover --json` (auto Recover). If active, connect to the socket.
- Socket handling: a Loader-backed `Socket` **recreated for every connect attempt** (a failed connect permanently wedges the object — verified); backoff 250 ms → ×2 → cap 2 s; `error` is advisory, `connectedChanged` is the transition. Unit active but 10 consecutive failures → *unresponsive* (offer Stop via `systemctl --user stop`; never auto-kill). Unit inactive → idle, no retries.
- Sends `stop` on Disconnect, then waits ≤10 s for `bye` or unit-inactive, then falls back to `systemctl --user stop`, then reports "stop failed" with the journal hint. Reports "disconnected" only on `bye{stopped}` or unit-inactive with exit 0.
- On unit failure mid-Session (socket closed + unit failed/inactive): auto-run `--recover --json`, show the crash notice.
- Scans: on panel open when the cached result is older than 10 s, on *Rescan*, and at Connect; never periodic; at most one scan process at a time; cache carries age.
- Selection persisted in shell.json inline settings as `{transport, key, name}`, written with the complete settings object via the scoped `updateEntryInline`. Connect re-resolves `key` against the fresh scan; not found → "not found — rescan", never substitute.
- External session detection: lock held / socket absent while a Session is not ours → "External session" condition; Connect disabled; nothing attached or killed.
- Notifications via `notify-send` only for `lease_expired`, `receiver_withdrawn`, `receiver_refused`, `identity_mismatch`, and crash, using the panel notice wording.
- `IpcHandler { target: "dev.shuv.sidecarchy" }` with `toggle(): string`, `connect(): string`, `disconnect(): string`, `status(): string` (last `state` JSON or a synthetic idle/missing/external/unresponsive document), `rescan(): void`. Declared once, on the Controller only.
- Settings precedence: shell.json inline settings are the user's intent; the Controller passes them as Backend arguments at Connect and the Backend updates `devices.toml` from them.

### Widget and panel (BarWidget.qml, Panel.qml) — visual reference: the prototype
- Built from `qs.Ui` (`Panel`/`KeyboardPanel`, `PanelHero`, `PanelSectionHeader`, `CursorSurface`, `PanelActionButton`, `ToggleSwitch`, `Dropdown`) bound to `Color.*`/`Style.*`; no own palette or type. `shell/plugins/panels/bluetooth/Panel.qml` is the structural model.
- Panel order: hero (state glyph · state word · one-line receiver/state summary · Connect/Disconnect ToggleSwitch; 1 px progress line while connecting/retrying) → condition notice with its next action → Session block (State, Receiver with verified/unverified, Output, Encoder from `stats`, Since; *Open logs*) → Receivers (scan age, *Rescan*; collapses to "Receivers · n — Show" while a Session exists; 28 px rows: transport glyph · name (address in tooltip) · badges *last used* / *same device* / *󰋗 unverified* · *Connect*/*Select*/check) → Settings folded (`Settings · <receiver>`: Position dropdown left/right/above/below; segmented Scale Auto/1×/2×, Encoder Auto/NVENC/x264, Frame rate 15/24/30, Bitrate Auto/8/12/18 Mbps; Show cursor toggle; note "Changes apply to the next connection" while a Session exists, else "Saved per receiver. Position and scale are remembered by the backend.").
- Backend-absent conditions (missing/broken/incompatible/external) hide the list and settings and show a footer *Open logs*.
- Condition notices: stale display → *Recover*; ended refused/withdrawn/closed → *Reconnect* (+ *Open logs*); identity mismatch → *Rescan* + *Open logs*; unresponsive → *Stop session* (danger) + *Open logs*; external → *Re-check*; missing/incompatible → command in a code block + *Re-check* / *Copy command*. Dim for `receiver_closed`, `receiver_withdrawn`, `lease_expired`; urgent for `receiver_refused`, `identity_mismatch`, crash, unresponsive, incompatible.
- Widget glyphs (Nerd Font; label only where noted): idle `󰍹` dim · scanning `󰍹` + blinking dot · connecting `󰍹` + "…" · streaming `󰍺` accent · sleeping `󰤄` · retrying `󰑐` + attempt · ended `󰅙` urgent (dim for normal ends) · stale `󰍹` + "!" · unresponsive/incompatible `󰀦` urgent · missing `󰀦` dim · external `󰌾`. Click toggles the panel; Esc closes.
- Motion 150–200 ms ease-out; the progress line is the only continuous animation; none under `prefers-reduced-motion`.
- Per-monitor widget instances are views only; panel open/close per screen via the built-in summon routing on the focused monitor.

### Lifecycle matrix (decided; the acceptance criteria)
| Event | Outcome |
|---|---|
| Plugin hot reload | stream continues; widget rebinds |
| Shell restart/crash, back < 30 s | stream continues; Controller reattaches |
| Shell away ≥ 30 s | Lease expires → clean stop; dim "shell was away" + Reconnect |
| Disable/remove while streaming | no stop sent; Lease ends the stream within 30 s |
| Logout | SIGTERM → clean stop |
| Backend crash | auto `--recover`; urgent "Session crashed · display removed" + logs + Reconnect |
| Controller failure | as shell restart |
| Unresponsive | "Session unresponsive" + Stop + logs; never auto-kill |
| iPad lock / wake | sleeping (toggle on, moon) / streaming resumes with workspaces restored |
| App closed | `receiver_closed`, dim, Reconnect |
| Unreachable | retrying ≤ 10 s with attempt count, output kept → `receiver_withdrawn`, dim, Reconnect |
| Refused ×3 | `receiver_refused`, urgent, "is OpenDisplay open?" |
| Identity mismatch | `identity_mismatch`, urgent, no output, Rescan |
| Hyprland reload / other monitor hot-plug / suspend | Backend reapplies; no special UX (suspend → unreachable path) |
| Shell down + `ctl stop` | clean stop |

### Distribution
- Arch package from `packaging/arch/PKGBUILD`: `depends=(hyprland ffmpeg usbmuxd)`, `optdepends=(nvidia-utils libimobiledevice avahi-utils)`, `--locked` build; installs the binary, README, LICENSE only. README documents `makepkg -si` (optionally via a tiny install script that runs exactly that), plugin add/remove, and the keybind snippet `o.bind("SUPER + CTRL + D", "Sidecarchy", "omarchy-shell shell toggle dev.shuv.sidecarchy")`. README disclosure is limited to install/removal commands (decided).
- No unit file is installed; the transient unit is created at Connect.

### Accepted risks (decided)
- Omarchy version drift is **not** detected: the plugin assumes the current facade layer (`serviceFor(ownId)`, `updateEntryInline`); on an older shell it fails with QML errors.
- Wi-Fi is plain TCP without authentication; explicit selection and `--expect-id` reduce accidents but do not authenticate. The README does not carry a network warning (decided).

## Testing Decisions

A good test observes external behaviour at a seam and never implementation details: what came out of the socket, what the exit code was, what Hyprland (or its fake) was told, what the ledger contains, what IPC returned. Time is injected where the existing code already does so.

**Seam 1 — process boundary (new).** Spawn the built Backend binary with `--control-socket --source testpattern` (no compositor required) against `examples/fake_receiver.rs` (extended as needed to send a configurable `hello.id`, refuse, or close). Assert on: the NDJSON stream (`hello` first with `proto`/`features`; `state` sequence; 1 Hz `stats` only while connected; `bye` last), `status`/`stop` commands, Lease expiry with `--lease-grace 1`, second-Session exit 10, `--expect-id` mismatch → exit 13 with no output, `--list --json` and `--capabilities --json` schemas, `ctl status|stop`, SIGTERM/SIGINT parity, second-signal exit 1, and CLI-unchanged behaviour without the new flags. Prior art: the fake receiver and the tokio integration tests in `transport`/`session`.

**Seam 2 — existing unit seams.** `Session` (pure state machine, injected time) grows the `identity_mismatch` end and any timing changes; `StateStore::open_at(tempdir)` covers lock-before-sweep, `--recover` reporting, parked-record retention, and ledger-kept-on-failed-removal; the fake Hyprland IPC socket covers readback-confirmed teardown and `--recover` removals. Prior art: the existing tests in those modules and the fake-socket regression tests for workspace moves.

**Seam 3 — Controller via IPC (new, headless).** A headless `quickshell -p` harness loads only `Service.qml` with a fake Backend script that serves NDJSON on a temp socket (scripted `hello`/`state`/`stats`/`bye`, exits on `stop`) and a fake `systemctl`/`systemd-run` on PATH. Drive and observe through `qs ipc call dev.shuv.sidecarchy status|toggle|connect|disconnect|rescan`. Cover: missing/broken/incompatible classification, reconnect-by-recreate (wedge regression), unresponsive after 10 failures, auto-recover on unit failure, selection re-resolution and "not found", and single-handler registration. `qmllint -I "$OMARCHY_PATH/shell"` on all QML. Prior art: `research/qs-socket-test/` (the headless harness pattern that produced the wedge finding).

**Not automated.** Widget/panel visuals, keyboard operation, and the lifecycle matrix against real Hyprland and a real iPad are verified by the acceptance matrix in *Lifecycle UX matrix* (11 points), recorded in `docs/VALIDATION.md` as the existing convention. Live tests stay `#[ignore]` by default.

## Out of Scope

Marketplace submission and `approved-and-verified` process; AUR or binary-package publishing; renaming/publishing the GitHub repository; 60 fps / zero-copy or GPU capture-conversion; VA-API hardware-frame upload; multi-device sessions; unattended auto-connect or automatic receiver substitution; third-party replacement-bar compatibility; TLS/peer authentication over Wi-Fi; USB↔Wi-Fi transport deduplication and promotion; renaming the `opendisplay-hypr` binary or migrating its state paths; friendly handling of pre-facade Omarchy shells; runtime settings changes over the socket (`set`); mDNS re-resolution inside the Backend while retrying.

## Further Notes

- The Quickshell `Socket` failed-connect wedge is empirically verified (see `research/12-quickshell-socket-verification.md`); the Controller design depends on recreate-per-attempt. Keep that regression test.
- Quickshell `Process` facts the Controller must respect: `running=false` is SIGTERM-only with no escalation; destruction is SIGKILL; a missing binary emits `runningChanged` but never `exited`.
- Omarchy stores `barWidget.schema`/`settingsForm` but does not render them at the pinned commit; the settings UI is Sidecarchy's own QML.
- Duplicate `IpcHandler` targets are silently ignored by Quickshell — the reason widgets must never declare one.
- `omarchy-shell shell call` does not reach services or bar widgets; everything CLI-facing goes through the Controller's IPC target or the shell's `toggle`.
- The prototype is throwaway (HTML with literal theme values); the QML build maps each block to the `qs.Ui` component named in `DESIGN.md`.
- Two user choices deviate from the research recommendations and are intentional: `hello.features` lists transports only, and README disclosure is limited to install/removal commands.
