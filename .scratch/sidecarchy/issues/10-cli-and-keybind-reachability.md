# CLI and keybind reachability

Type: grilling
Status: resolved
Blocked by: 01, 04
Map: ../map.md

## Question

`omarchy-shell shell call` only reaches panel/overlay/menu entry points, not a service or bar widget. Decide whether Sidecarchy must be drivable from the CLI or a Hyprland keybind (connect/disconnect/toggle panel), and if so by which route: add a `panel` kind (also gives `summon`/`hide`), a Quickshell `IpcHandler` on the controller, talking to the backend socket directly (bypassing the shell), or none for v1.

## Answer

Resolved 2026-09-09 (PDT) in one native Plannotator interview round — [grilling/10-round-1.interview.json](../grilling/10-round-1.interview.json) / [10-round-1.result.json](../grilling/10-round-1.result.json); every recommendation accepted.

**Premise correction.** The ticket's worry does not bite: `omarchy-shell shell toggle <id>` / `summon` / `hide` route to a bar widget's nested panel through `Bar.findPanelWidget` (Omarchy's own SUPER+CTRL+B is `omarchy-shell shell toggle omarchy.bluetooth`, a bar-widget plugin), and `omarchy-shell <target> <method> [args]` forwards to **any** Quickshell IPC target. Only `shell call` is limited to panel/overlay/menu loaders. No `panel` kind is needed.

1. **Surfaces.** (a) Panel toggle via the built-in `omarchy-shell shell toggle dev.shuv.sidecarchy` (the widget exposes `opened`, `open()`, `close()` per *Plugin identity*). (b) An `IpcHandler { target: "dev.shuv.sidecarchy" }` declared on the Controller for headless actions, reachable as `omarchy-shell dev.shuv.sidecarchy <method>` or `qs ipc -p "$OMARCHY_PATH/shell" call dev.shuv.sidecarchy <method>`. Duplicate targets are ignored by Quickshell, so per-monitor widgets must **not** declare handlers — only the single Controller does.
2. **IPC methods** (explicit types, all reachable from the shell instance): `toggle(): string` — connect the selected Receiver if idle, disconnect if a Session exists; `connect(): string`; `disconnect(): string`; `status(): string` — the last `state` JSON, or a synthetic document for idle / backend-missing / external-session / unresponsive; `rescan(): void`. Returns are `"ok"` or a short error text, except `status`. No `recover()` over IPC — it stays a panel action with a visible result. During a live reload the shell answers "Not ready"; callers should treat non-zero exit as transient.
3. **Keybind.** No auto-install (Omarchy runs no plugin hooks, and writing the user's Hyprland config is off-limits). README documents one snippet for the user's `bindings.lua`: `o.bind("SUPER + CTRL + D", "Sidecarchy", "omarchy-shell shell toggle dev.shuv.sidecarchy")`, with an optional second line for `omarchy-shell dev.shuv.sidecarchy toggle`. The *Keybind defaults* fog is closed by this.
4. **Backend thin client.** New `opendisplay-hypr ctl status|stop`: connects to the control socket (default path or `--control-socket PATH`), prints the current `state` JSON or sends `{"type":"stop"}` and waits for `bye` (10 s), exit 0/1; takes no lock. Used by the unresponsive notice, by the README's troubleshooting section, and as the fallback when the shell itself is down.

Consequences: *Lifecycle UX matrix* can state "shell down" outcomes using `ctl`. The spec's IPC section lists the five methods; the Controller is the only object that may register the target.
