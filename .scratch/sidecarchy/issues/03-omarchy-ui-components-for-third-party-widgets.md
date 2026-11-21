# Omarchy UI components available to third-party widgets and panels

Type: research
Status: resolved
Blocked by: —
Map: ../map.md

## Question

Which QML components, theme tokens, icons, and layout helpers can a third-party bar widget + nested panel import under Omarchy Quattro (pinned commit) — `Ui/BarWidget.qml`, `Ui/Panel.qml`, theme/colour singletons, list/row/toggle/slider primitives — and what is the `barWidget.settingsForm` / `schema` shape that the shell renders for plugin settings? Which built-in panel (audio, bluetooth, wifi…) is the closest structural model for a "pick a device, connect, show status" panel? Cite files at the pinned commit.

Findings go to `research/03-omarchy-ui-components.md`.

## Answer

Full findings: [../research/03-omarchy-ui-components.md](../research/03-omarchy-ui-components.md) (Omarchy @ `1489450`).

1. **Import:** `import qs.Ui` + `import qs.Commons` — `qs.` is Quickshell's engine-level alias for the `shell/` root, so it resolves from `~/.config/omarchy/plugins/<id>/` unchanged (first-party plugins are cloned there verbatim by `omarchy plugin clone`). No extra import path; sibling `Service.qml`/`Model.js` load implicitly.
2. **Ui kit (35 files):** bases `BarWidget`, `Panel` (+`PanelController`, `PluginBarApi`); containers `KeyboardPanel` (layer-shell, keyboard-primed) and `PopupCard` (xdg-popup); `PanelKeyCatcher`; bar `BarIconButton`/`WidgetButton`/`BarIndicator`/`OpticalGlyph`; panel `PanelHero`, `PanelSectionHeader`, `PanelSeparator`, `PanelActionButton`, `PanelToolTip`, `CursorSurface` (row chrome: visuals from `hasCursor`/`current`, never `containsMouse`); controls `Button`, `ButtonGroup`, `Toggle`, `ToggleSwitch`, `PanelSlider`, `Dropdown`, `SearchableDropdown`, `MultiSelect`, `TextField`, `NumberField`, `ConfirmDialog`. Live catalogue: `omarchy.dev-gallery`.
3. **Tokens:** `Color.{foreground,background,accent,urgent,muted}` + surfaces `Color.popups/bar/tooltip/menu/...`; `Style.cornerRadius`, `Style.gapsOut`, `Style.space(px)`, `Style.spacing.*` (xxs…huge, controlHeight 28, popupPadding 14…), `Style.font.{family,body 12,caption 10,title 14,heading 16,display 24,icon…}`, `Style.bar.*`, state fills `Style.hoverFillFor()/selectedFillFor()`. Icons = Nerd Font glyph literals (monospace → JetBrainsMono Nerd Font via fontconfig) or a QML `iconComponent`.
4. **schema/settingsForm:** stored in registry metadata but **not rendered or applied anywhere** at this commit; `defaults` not merged on enable. Only `"string"` and `"integer"` (`min/max/step/defaultValue`) appear (tailscale/dropbox manifests). Read with `setting(key, fallback)`; write via `bar.shell.updateEntryInline(ownId, …)`.
5. **Model panel:** `plugins/panels/bluetooth/` (`Panel.qml` 1045 + `Model.js` 177): `Panel` → `BarIconButton` + `KeyboardPanel` → `PanelKeyCatcher` → hero w/ `ToggleSwitch`, `PanelSectionHeader`, `Repeater`/`ListView` of `CursorSurface` rows with `PanelActionButton`; actions via `Quickshell.execDetached(["omarchy-bluetooth-device", action, addr])` with a `pendingActions` map. Service pairing model: `services/media/` (`kinds: ["service","bar-widget"]`, widget reads `bar.shell.serviceFor(ownId)`).
6. **Gotchas:** one widget instance per screen (`Variants { model: Quickshell.screens }`), so timers/processes/discovery run N× unless moved to a service or ref-counted; IPC targets are single-handler → `broadcast(method)` relays to peers; hotkey summon routes through `Bar.findPanelWidget` to the focused monitor; third-party widgets get a `PluginBarApi` facade (own-service lookup only). Local `/usr/share/omarchy` (4.0.0.alpha) predates the facade layer but Ui/Style/bluetooth files are byte-identical.
