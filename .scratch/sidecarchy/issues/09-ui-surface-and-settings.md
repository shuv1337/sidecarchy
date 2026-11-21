# UI surface and settings (prototype)

Type: prototype
Status: resolved
Blocked by: 03, 05, 08
Map: ../map.md

## Question

What do the compact bar widget and the panel show in each protocol state, and which settings are exposed in v1? Produce a prototype using `/impeccable` and `/prototype` (medium chosen per `/impeccable` guidance; no live shell changes) covering: idle / scanning / receiver list / connecting / streaming / sleeping / error / backend-missing states; the settings surface (receiver, position/align, scale, encoder auto/NVENC/x264, fps ≤ 30 default, bitrate, cursor); and the precedence between shell.json inline settings and backend `devices.toml` per-device layout. Link the prototype as an asset.

## Answer

Resolved 2026-09-09 (PDT). Assets: prototype [prototype/sidecarchy-panel.prototype.html](../prototype/sidecarchy-panel.prototype.html) (single file, 15 states switchable via the bottom bar or `?state=`, rendered in the reference machine's live Omarchy theme); Impeccable context files [`PRODUCT.md`](../../../PRODUCT.md) and [`DESIGN.md`](../../../DESIGN.md) at the repo root. Rounds: [09-round-1](../grilling/09-round-1.interview.json) / [result](../grilling/09-round-1.result.json) (product context + which directions), Plannotator annotate session on the prototype (closed with no annotations — not treated as approval), [09-round-2](../grilling/09-round-2.interview.json) / [result](../grilling/09-round-2.result.json) (six decisions, all "as prototyped").

**Product context (PRODUCT.md).** Register *product*; users: the author first, legible to any Omarchy user without docs; personality *quiet · exact · honest*; anti-references: no macOS-Sidecar glass, no stats hero, no card grid, no marketing tone, no centred spinners; accessibility parity with Omarchy panels (keyboard, focus, reduced motion, non-colour state cues).

**Direction.** A only — list-first, Bluetooth-panel-faithful, built from `qs.Ui` (`Panel`/`KeyboardPanel`, `PanelHero`, `PanelSectionHeader`, `CursorSurface` rows, `PanelActionButton`, `ToggleSwitch`, `Dropdown`) bound to `Color.*`/`Style.*`. No palette or type of its own.

**Panel structure, top to bottom.**
1. **Hero:** state glyph · title (state word) · one-line state/receiver summary · **ToggleSwitch** = Connect/Disconnect for the selected Receiver (busy while connecting, disabled when no selection or a blocking condition). A 1 px progress line under the hero while connecting/retrying.
2. **Condition notice** (only when present): stale display → *Recover*; ended (refused / withdrawn / identity mismatch) → *Reconnect* or *Rescan* + *Open logs*; unresponsive → *Stop session* (danger) + *Open logs*; external session → *Re-check*; backend missing/incompatible → install/upgrade command in a code block + *Re-check* / *Copy command*. Notices name the condition and its next action; none auto-runs anything.
3. **Session** block while a Session exists: State, Receiver (with "verified"/"identity unverified"), Output (name · geometry · placement), Encoder (backend · fps target · delivered · bitrate, from `stats`), Since; trailing *Open logs* (`journalctl --user -u sidecarchy-session -f`).
4. **Receivers:** header with scan age and *Rescan*; **collapses to "Receivers · n — Show" while a Session exists**. Rows (28 px): transport glyph · name (address in tooltip) · badges **"last used"**, **"same device"**, **"󰋗 unverified"** · action (*Connect* on the selected row, *Select* on others, check glyph on the streaming one). Skeleton rows while scanning; empty state teaches ("Open OpenDisplay on the iPad, or plug it in"); "not found" state explains that Sidecarchy will not connect to a different receiver.
5. **Settings** (folded `details`, titled "Settings · <receiver>"): Position (dropdown: left/right/above/below of the primary monitor), Scale (segmented Auto/1×/2×), Encoder (Auto/NVENC/x264), Frame rate (15/24/30), Bitrate (Auto/8/12/18 Mbps), Show cursor (toggle). Align stays CLI-only; host/port never user-facing. Note text: "Changes apply to the next connection" while a Session exists, else "Saved per receiver. Position and scale are remembered by the backend."
6. Backend-absent conditions hide the list and settings and show a footer *Open logs*.

**Settings precedence.** shell.json inline settings (via `updateEntryInline` with the complete object) are the user's intent and win; at Connect the Controller passes them as Backend arguments and the Backend updates `devices.toml` from them, so plain-CLI runs see the same layout.

**Bar widget glyph set** (Nerd Font, no label unless noted): idle `󰍹` dim · scanning `󰍹` + blinking dot · connecting `󰍹` + "…" · streaming `󰍺` accent · sleeping `󰤄` · retrying `󰑐` + attempt count · ended `󰅙` urgent · stale `󰍹` + "!" · unresponsive/incompatible `󰀦` urgent · missing `󰀦` dim · external `󰌾`. Click toggles the panel; Esc closes.

**Motion.** 150–200 ms ease-out on toggle/chevron; progress line is the only continuous animation; all disabled under `prefers-reduced-motion`.

Consequences: *Lifecycle UX matrix* can cite exact widget/panel presentations per event. Spec hand-off carries PRODUCT.md, DESIGN.md, and the prototype as the visual reference; the QML build maps each prototype block to the `qs.Ui` component named in DESIGN.md.
