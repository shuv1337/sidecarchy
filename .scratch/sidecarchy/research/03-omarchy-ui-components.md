# Omarchy UI components, theme tokens, and plugin settings available to third-party widgets

Pinned source: `omacom/omarchy` @ `148945000fa5bea240864fde9ab551df49f16da6`.
Every path below is relative to the repo root; `[src]` links resolve to
`https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/<path>`.
Local `/usr/share/omarchy/shell` (version `4.0.0.alpha`) was compared read-only; drift is noted at the end.

Resolved: 2026-09-08 (PDT).

---

## 1. Import mechanism for third-party plugins

**Answer: `import qs.Ui` and `import qs.Commons` — the same lines first-party plugins use. No plugin-specific import path is added; `qs.` is a Quickshell engine feature that maps to the directory containing `shell.qml`, regardless of where the importing file lives.**

Evidence:

- Quickshell docs (v0.2.0, "QML Language → Imports"): "`import qs.<path>` … `path` is the path to the directory to import, relative to the folder `shell.qml` is in." — https://quickshell.org/docs/v0.2.0/guide/qml-language/#manual-imports
- The shell is launched as `quickshell -p $OMARCHY_PATH/shell` (`shell/README.md` "IPC contract" section), so the `qs` root is `shell/`. `shell/Ui/qmldir` declares `module qs.Ui` and `shell/Commons/qmldir` declares `module qs.Commons` with four singletons: `Border`, `Color`, `Style`, `Util` ([shell/Ui/qmldir], [shell/Commons/qmldir]).
- Third-party plugin QML is loaded by absolute `file://` URL from `~/.config/omarchy/plugins/<id>/` — `PluginRegistry.entryPointUrl()` returns `Util.fileUrl(sourceDir + "/" + entryPoint)` ([shell/services/PluginRegistry.qml#L118-L133]); `shell.qml` then `Qt.createComponent(url, …)` ([shell/shell.qml#L1497]). Nothing rewrites imports or adds import paths (grep for `importPath`/`addImportPath` in `shell/` returns nothing).
- Proof that `qs.*` resolves from the user plugin dir: `bin/omarchy-plugin-clone` copies a first-party plugin verbatim (`cp -aL "$source_dir/." "$target_dir/"`, [bin/omarchy-plugin-clone#L21-L24]) into `~/.config/omarchy/plugins/<username>.<x>/`, and the shell docs say the clone becomes the live widget ([shell/README.md] "Installing a third-party plugin"). Cloned files keep `import qs.Ui` / `import qs.Commons` unchanged (only the entry-point path substitution at [bin/omarchy-plugin-clone#L38-L44]). `shell/plugins/bar/README.md` "Bar properties available to widgets" likewise tells custom `~/.config/omarchy/bar/modules/*.qml` authors to use `Util.shellQuote` "from `qs.Commons`".

Working import block (from a first-party bar-widget plugin that is intended to be cloned as-is into the user dir):

```qml
import QtQuick
import QtQuick.Controls
import Quickshell
import Quickshell.Io
import Quickshell.Bluetooth
import Quickshell.Services.Pipewire
import qs.Ui
import qs.Commons
import "Model.js" as Model
```
— [shell/plugins/panels/bluetooth/Panel.qml#L1-L9]. Identical pattern in audio ([shell/plugins/panels/audio/Panel.qml#L1-L9]), network, tailscale, and `services/media/BarWidget.qml` ([shell/plugins/services/media/BarWidget.qml#L1-L4]: `import qs.Ui` + `import qs.Commons`).

Sibling files in the plugin directory are implicitly importable (Quickshell doc "Implicit imports"): tailscale's `Panel.qml` instantiates `Service { id: tailscale }` with no import ([shell/plugins/panels/tailscale/Panel.qml#L354-L357]); JS models are `import "Model.js" as Model`.

### Host-injected properties

The shell/bar injects by property presence (`if ("x" in target) target.x = …`):

| Property | Injected into | Value for third-party plugin | Source |
|---|---|---|---|
| `bar` | bar widgets | `PluginBarApi` facade (first-party get the real `Bar` root) | [shell/plugins/bar/Bar.qml#L2000-L2006] |
| `moduleName` | bar widgets | manifest id | same |
| `settings` | bar widgets | the inline `shell.json` layout entry minus `id` (`BarModel.entrySettings`) | same; [shell/plugins/bar/BarModel.js#L10-L18] |
| `omarchyPath`, `shell`, `manifest`, `barWidgetRegistry`, `pluginRegistry` | service / panel / overlay / menu entry points | scoped facades (`PluginShellApi`, etc.) | [shell/shell.qml#L917-L921] (services), [#L1330-L1334] (panels) |
| `service` | panel entry points only | `shell.serviceFor(pluginId)` — the plugin's own service instance | [shell/shell.qml#L1338] |

Bar widgets are *not* handed `shell` directly; they reach it as `bar.shell` ([shell/Ui/PluginBarApi.qml#L12], set in [shell/plugins/bar/Bar.qml#L229-L253]). For a third-party widget hosted by the built-in bar, `bar.shell` is `shell.pluginShellForId(moduleName)` → `createScopedPluginShell(manifest, key, allowOwnService=true, …)` ([shell/shell.qml#L562-L600], [#L724-L729]). Its `serviceFor(id)` / `firstPartyServiceFor(id)` return a live service **only when `id` resolves to the caller's own plugin** (`pluginOwnsTarget`, [shell/shell.qml#L379-L388], [#L600-L606]). First-party services (`omarchy.media`, `omarchy.idle`, `omarchy.nightlight`, `omarchy.notifications`) are proxied only to full-`bar`-kind plugins ([shell/shell.qml#L584-L591]).

`PluginBarApi` exposes: `foreground`, `barForeground`, `background`, `urgent`, `fontFamily`, `position`, `vertical`, `barSize`, `transparent`, `foregroundAnimationEnabled`, `activePopout`, `clickTargets`, `layoutConfig`, and functions `showTooltip`, `hideTooltip`, `registerClickTarget`, `unregisterClickTarget`, `requestPopout`, `releasePopout`, `switchPanelFrom`, `targetBelongsToWindow`, `moduleWidgets`, `run`, `setCenterHoverRevealSuppressed` ([shell/Ui/PluginBarApi.qml#L14-L86]). That set covers everything `KeyboardPanel`, `PopupCard`, `WidgetButton`, `BarIconButton`, and `PanelSlider` read off `bar` (`bar.position`, `bar.activePopout`, `bar.requestPopout/releasePopout`, `bar.showTooltip/hideTooltip`, `bar.foreground`, `bar.background`, `bar.barSize`, `bar.vertical`, `bar.fontFamily`, `bar.barForeground`, `bar.targetBelongsToWindow`, `bar.clickTargets`, `bar.foregroundAnimationEnabled`).

---

## 2. Reusable `qs.Ui` component inventory

All in `shell/Ui/` and exported by [shell/Ui/qmldir]. Line counts are at the pinned commit.

| Component | Base | Purpose | Key properties / signals |
|---|---|---|---|
| `BarWidget` (45) | `Item` | Base for bar widgets; codifies injected `bar`/`moduleName`/`settings` | `vertical`, `barSize`, `broadcast(method)`, `setting(name, fallback)` [shell/Ui/BarWidget.qml] |
| `Panel` (59) | `Item` | Base for bar-button+popup plugins; owns open/close + IPC (`open/close/show/hide/toggle`) | `ipcTarget`, `manageIpc`, `opened`, `controller`, `barForeground`, `open()`, `close()`, `toggle()`, `switchPanel(dir)`, `closeForPopoutSwitch()`, `setting()` [shell/Ui/Panel.qml] |
| `PanelController` (16) | `QtObject` | Open-state holder used by `Panel` | `open`, `toggle()/show()/hide()` |
| `PluginBarApi` (87) | `QtObject` | The `bar` facade a third-party widget receives (see §1) | — |
| `KeyboardPanel` (418) | `PanelWindow` | Layer-shell popup anchored to a bar icon with keyboard focus priming; the container used by audio/bluetooth/network/tailscale | required `anchorItem`, `bar`; `owner`, `open`, `padding`, `margin`, `gap`, `contentWidth/Height`, `centerOnBar`, `focusTarget`, default `contentItem`; `fittedContentWidth(w,cap)`, `fittedContentHeight(h,cap)` [shell/Ui/KeyboardPanel.qml#L38-L64] |
| `PopupCard` (176) | `PopupWindow` | xdg-popup card (click or hover trigger) — used by clock/weather/media | required `anchorItem`, `bar`; `owner`, `open`, `triggerMode` ("click"/"hover"), `contentWidth/Height`, `centerOnBar`, `containsMouse`, `fittedContent*()` [shell/Ui/PopupCard.qml] |
| `PanelKeyCatcher` (85) | `Item` | Wraps panel content; turns keys into semantic signals (j/k/arrows, Enter, Esc, Del, Tab, text) | `blocked`; signals `moveRequested(dx,dy)`, `activateRequested`, `returnRequested`, `closeRequested`, `deleteRequested`, `tabRequested(dir)`, `textKey(t)` |
| `BarIconButton` (63) | `WidgetButton` | Bar icon slot with optical centering; accepts glyph text or `iconComponent` | `iconComponent`, `slotSize`, `opticalSize`; inherits `text`, `onPressed(button)`, `wheelMoved` |
| `WidgetButton` (119) | `Item` | Generic bar button (text label, tooltip, click-target registration, active colour) | `bar`, `text`, `active`, `tooltipText`, `dimmed`, `concealed`, `interactive`, `fixedWidth/Height`; signals `pressed(int button)`, `wheelMoved(int delta)` |
| `BarIndicator` (51) | `BarIconButton` | Show/hide-on-hover indicator for the `omarchy.indicators` host | `activeText`, `inactiveText`, `*TooltipText`, `indicatorBlock`, `indicatorHost` |
| `OpticalGlyph` (56) | `Item` | Glyph renderer exposing tight bounds/baseline for centering | `text`, `fontFamily`, `fontSize`, `color`, `tightWidth`, `paintedCenterX` |
| `Button` (209) | `BorderSurface` | "One component for every clickable thing in the kit"; states pressed/focus/hover-cursor/selected/active | `text`, `iconText`, `tooltipText`, `selected`, `active`, `hasCursor`, `focusable`, `bordered`, `foreground`, `accent`, `iconSpinning`; `clicked`, `hovered(bool)` |
| `ButtonGroup` (132) | `Row` | Mutually exclusive chip row ("pick one of N") | `options` (string[] or `{value,label,icon?,tooltip?}`), `value`, `cursorIndex`; `changed(value)` |
| `PanelActionButton` (100) | `BorderSurface` | 22×22 icon button at the trailing edge of rows (forget/unpair/confirm) | `iconText`, `tooltipText`, `hoverColor` (= `urgent` for destructive), `focusable`, `hasCursor`, `bordered`; `clicked`, `hovered(bool)` |
| `Toggle` (117) | `BorderSurface` | Labelled toggle row (title + description + switch); stateless, caller flips `checked` | `label`, `description`, `checked`, `hasCursor`; `clicked`, `hovered` |
| `ToggleSwitch` (111) | `Item` | Bare track+knob switch; used in `PanelHero.trailingControl` | `checked`, `busy`, `interactive`, `hasCursor`, `rounded`; `toggled`, `hovered` |
| `PanelSlider` (149) | `Item` | Horizontal slider with optional ticks (volume/brightness) | `bar`, `value`, `minimum`, `maximum`, `step`, `integer`, `tickCount`; `moved(v)`, `released(v)`, `rightClicked` |
| `Dropdown` (244) | `Item` | Themed single-select | `label`, `value`, `options` (string[] or `{value,label}`), `showLabel`, `hasCursor` |
| `SearchableDropdown` (353) | `Item` | Single-select with filter field | + `placeholderText`, `emptyText`, `triggerLabel`, `popupMinHeight` |
| `MultiSelect` (623) | `Item` | Searchable multi-select; options static or from `optionsCommand` argv (JSON or newline stdout) | `values`, `options`, `optionsCommand`, `optionsCommandCwd`; `changed(values)` |
| `TextField` (57) | QQC `TextField` | Themed single-line input | `password`, `hasCursor`, `horizontal/verticalPadding` + QQC API |
| `NumberField` (85) | `Column` | Labelled spin box | `label`, `value`, `from`, `to`, `stepSize`; `modified(v)` |
| `ConfirmDialog` (133) | `Item` | Two-button in-panel confirm with scrim | `opened`, `message`, `cancelText`, `confirmText`; `canceled`, `confirmed`, `handleKey(event)` |
| `CursorSurface` (≈40) | `BorderSurface` | Row chrome for keyboard+mouse cursor lists; **visuals derive from `hasCursor`/`current`, never `containsMouse`** | `hasCursor`, `current`, `outline`, `bordered`, `fill`, `currentFill`, `foreground`, `accent` [shell/Ui/CursorSurface.qml#L4-L25] |
| `PanelHero` (111) | `Item` | Panel header: icon + bold title + uppercase meta + detail pill + optional trailing control | `iconComponent`, `title`, `meta`, `detail`, `trailingControl` (Component), `iconSize` |
| `PanelSectionHeader` (30) | `Text` | Small-caps section label ("CONNECTED", "Output device") | `text`, `foreground`, `fontFamily`, `fontSize` |
| `PanelSeparator` (18) | `Rectangle` | 1 px alpha-on-foreground divider | `foreground`, `strength` |
| `PanelToolTip` (49) | QQC `ToolTip` | Themed tooltip; bind `visible` to hover | `text`, `panelForeground/Background/Border` |
| `BorderSurface` (40) | `Rectangle` | Rectangle with Omarchy `borderSpec` (flat or gradient/per-side) | `borderSpec`, `padding`, `content*Inset` |
| `BorderOverlay` (54) | `Item` | Gradient/per-side border renderer used by `BorderSurface` | `borderSpec`, `radius` |
| `PointerMoveGate` (54) | `QtObject` | Filters synthetic hover churn when delegates move under a stationary pointer | `reset()`, `moved(item, mouse)` |
| `ScreenMoveRemap` (43) | `Item` | Pulses `remapping` when a screen's origin moves (Hyprland layer-surface fix) | required `window`; `remapping` |
| `BackgroundMedia`, `BackgroundVideo`, `SpeedTestOverlay` | — | Wallpaper/video and speed-test specific; not general primitives | — |

A live visual catalogue exists: `omarchy.dev-gallery` (`kinds: ["panel"]`, summon with `omarchy-shell shell summon omarchy.dev-gallery '{}'` or `omarchy dev ui-preview`) exercises Button ×5, ButtonGroup, CursorSurface ×4, Dropdown, NumberField, PanelActionButton ×5, PanelSectionHeader ×4, PanelSeparator ×7, PanelSlider, PanelToolTip, SearchableDropdown, TextField ×2, Toggle ×2, ToggleSwitch ×2 ([shell/plugins/dev-gallery/manifest.json], [shell/plugins/dev-gallery/GalleryPanel.qml], 1854 lines).

---

## 3. Theme tokens and how to read them

Two singletons from `qs.Commons` ([shell/Commons/qmldir]): `Color` (palette + per-surface roles) and `Style` (spacing, typography, radius, bar dimensions, control-state tokens). `Border` builds border specs from the same TOML; `Util` has `alpha(color, a)`, `shellQuote`, `execDetached`, `fileUrl`, `cloneJson`, etc. ([shell/Commons/Util.qml#L10-L151]).

Data sources ([shell/Commons/Color.qml#L6-L11], [#L215-L253]): `~/.local/state/omarchy/current/theme/colors.toml` (foundational palette), `…/theme/shell.toml` (per-surface roles, typography, spacing, controls — generated per theme), and a watched machine-level override `~/.config/omarchy/shell.toml`. Runtime theme switches push new values through shell IPC; plugin code just binds to the singleton properties and re-evaluates.

### `Color` ([shell/Commons/Color.qml])

| Token | Notes |
|---|---|
| `Color.foreground`, `.background`, `.accent`, `.urgent`, `.muted` | Foundational palette (`colors.toml`: `foreground`, `background`, `accent`/`color4`, `red`/`color1`, `muted`/`color8`) [#L18-L22], [#L135-L165] |
| `Color.bar.background/text/active` | `[bar]` section |
| `Color.popups.background/text/border` | `[popups]` — what `KeyboardPanel`/`PopupCard`/`Dropdown` use |
| `Color.tooltip.background/text/border` | `[tooltip]` |
| `Color.notifications.background/text/border/countdown` | |
| `Color.menu.background/text/border/scrim/selectedBackground/selectedText/selectedBorder` | |
| `Color.polkit.*`, `Color.lock.*`, `Color.imagePicker.*` | surface-specific |
| `Color.flatColor(token, fallback)`, `Color.pick(key, fallback)` | resolve a role name or hex string |

### `Style` ([shell/Commons/Style.qml])

| Group | Tokens | Notes |
|---|---|---|
| Geometry | `Style.cornerRadius` (= Hyprland `decoration:rounding`), `Style.gapsOut` (= half of `general:gaps_out`) | polled via `hyprctl getoption` [#L10-L17], [#L350-L377], [#L442-L456] |
| Spacing | `Style.space(px)` / `Style.spaceReal(px)` scale a design pixel by `[spacing] scale` × font scale; named `Style.spacing.hairline/xxs(2)/xs(3)/sm(4)/md(6)/lg(8)/xl(10)/xxl(12)/xxxl(14)/huge(18)`, `controlGap(8)`, `controlPaddingX(10)`, `controlPaddingY(6)`, `inputPaddingY(7)`, `controlHeight(28)`, `popupRowHeight(28)`, `dropdownWidth(240)`, `searchableDropdownWidth(260)`, `numberFieldWidth(120)`, `searchablePopupMinHeight(220)`, `rowGap(8)`, `rowPaddingX(12)`, `labelGap(4)`, `panelGap(14)`, `panelPadding(18)`, `popupPadding(14)` | [#L201-L258] (`spacing` object at #L231) |
| Typography | `Style.font.family` ("monospace" fontconfig alias — bind to this), `Style.font.resolvedFamily` (what it resolves to, e.g. "JetBrainsMono Nerd Font"), `Style.font.menuFamily`, `Style.font.baseSize` (12 default); sizes `caption(10)`, `bodySmall(11)`, `body(12)`, `subtitle(13)`, `title(14)`, `heading(16)`, `display(24)`, `displayLarge(28)`, `iconSmall`, `icon`(=title), `iconLarge(18)` — all derived from `[font] base-size` unless pinned | [#L260-L338] (`font` object at #L321) |
| Bar | `Style.bar.sizeHorizontal(26)`, `.sizeVertical(28)`, `.iconSlot(27)`, `.iconCanvas(16)`, `.iconFont(13)`, `.statusSlot(21)` — scale with font by default | [#L341-L348] |
| Control states | `Style.normalFill/hoverFill/selectedFill/pressedFill/focusFillColor`, `*BorderColor`, `selectedAccentFill`, `selectionFill`; parameterised `Style.hoverFillFor(fg, accent, urgent)`, `selectedFillFor(...)`, `controlFill(focused, hot, fg, accent)`, `controlBorder(...)`, `controlBorderWidth(...)`; alphas `normalFillAlpha(0.04)`, `hoverFillAlpha(0.08)`, `selectedFillAlpha(0.18)`, `pressedFillAlpha(0.22)`, border alphas/widths — from `[controls]` in shell.toml | [#L35-L199] |

Typical panel usage: `color: root.bar.foreground`, `font.family: root.bar.fontFamily`, `font.pixelSize: Style.font.body`, `spacing: Style.space(10)`, dim text `Qt.darker(root.bar.foreground, 1.5)` ([shell/plugins/panels/bluetooth/Panel.qml#L967-L1010]).

### Icons

Icons are Nerd Font private-use glyphs typed directly as string literals in `Text.text` / `iconText`, rendered with the monospace family: bluetooth uses `"󰂲"`, `"󰂱"`, `"󰂯"` ([shell/plugins/panels/bluetooth/Panel.qml#L59-L64]) and `"󰅙"` for forget ([#L1021]); media uses `"󰏤"`/`"󰐊"` ([shell/plugins/services/media/BarWidget.qml#L15]). The system `monospace` alias is bound to **JetBrainsMono Nerd Font** by `default/fontconfig/conf.avail/50-omarchy.conf` (`<string>monospace</string>` → `<string>JetBrainsMono Nerd Font</string>`). `Style.qml` comments confirm the shell expects the alias to resolve to "JetBrainsMono Nerd Font" ([shell/Commons/Style.qml#L267-L271]). A small private icon font `default/fonts/omarchy/omarchy.ttf` (U+E900–U+E90D) exists only for the Omarchy mark and agent logos ([default/fonts/omarchy/README.md]). Non-glyph icons are drawn as QML (`TailscaleIcon.qml` 3×3 dot grid, [shell/plugins/panels/tailscale/README.md] "Icon"), passed via `BarIconButton.iconComponent` ([shell/plugins/panels/tailscale/Panel.qml#L384-L396]).

---

## 4. `barWidget.settingsForm` / `schema` — format and what the shell renders

**At the pinned commit the shell stores `schema`, `defaults`, and `settingsForm` in widget registry metadata but does not render or apply them anywhere.**

- Manifest fields documented: `barWidget.{displayName, category, allowMultiple, defaultSection, defaults, schema[]}` with example `{ "key": "format", "type": "string", "label": "Format" }` ([shell/README.md] "Plugin manifest").
- `shell.qml` copies `meta.defaults`, `meta.settingsForm`, `meta.schema` into `barWidgetRegistry` metadata ([shell/shell.qml#L1390-L1401]) "so the settings panel reads metadata from the registry" ([#L1410-L1413]) — but no settings panel plugin exists in `shell/plugins/` at this commit ([shell/plugins/README.md] plugin table; no consumer found by grepping `schema`/`settingsForm`/`spacerSettings`/`weatherSettings` across `shell/` and `bin/`).
- `omarchy-plugin-validate` checks `schemaVersion`, required fields, `kinds`, `entryPoints`, `barWidget.defaultSection ∈ {left,center,right}`, and symlinks; it does not validate `schema` entries ([bin/omarchy-plugin-validate#L35-L120]).
- Enabling a widget writes only `{ id: key }` into `bar.layout.<section>` ([shell/services/PluginRegistry.qml#L526-L541]); `defaults` are never merged. Widgets supply fallbacks in code: `BarWidget.setting(name, fallback)` / `Panel.setting()` ([shell/Ui/BarWidget.qml#L41-L44], [shell/Ui/Panel.qml#L39-L42]); tailscale reads `intSetting("refreshIntervalSec", 30, 5, 3600)` ([shell/plugins/panels/tailscale/Service.qml#L44]).
- Settings are written by users/scripts editing `shell.json` (`omarchy bar set`) or by the plugin itself through `bar.shell.updateEntryInline(ownId, settings)` ([shell/services/PluginShellApi.qml#L61-L63], scoped to own id at [shell/shell.qml#L636-L641]); live changes re-inject `settings` into every instance ([shell/plugins/bar/Bar.qml#L603-L615]).

Field types observed in first-party manifests (the only de-facto vocabulary):

| `type` | Extra keys used | Example |
|---|---|---|
| `"string"` | `label` | `shell/README.md` example (`format`) |
| `"integer"` | `label`, `min`, `max`, `step`, `defaultValue` | tailscale and dropbox manifests |

Example (verbatim, [shell/plugins/panels/tailscale/manifest.json]):

```json
"barWidget": {
  "displayName": "Tailscale",
  "description": "Toggle Tailscale, switch connections, browse machines, and copy machine IPs or names.",
  "category": "Network",
  "allowMultiple": false,
  "defaultSection": "right",
  "defaults": { "refreshIntervalSec": 30 },
  "schema": [
    { "key": "refreshIntervalSec", "type": "integer", "label": "Refresh interval (seconds)",
      "min": 5, "max": 3600, "step": 5, "defaultValue": 30 }
  ]
}
```

`settingsForm` is a bare string naming a form (`"spacerSettings"` in [shell/plugins/bar/widgets/Spacer.manifest.json], `"weatherSettings"` in [shell/plugins/panels/weather/manifest.json]) with no consumer at this commit.

---

## 5. Closest built-in model for a "list devices → pick one → connect → show status" panel

**`shell/plugins/panels/bluetooth/` is the closest structural match.** Audio's output picker is the same row idiom but the "pick" is a one-shot property set with no pending/transition state; network is 2× larger and adds passphrase entry, DNS, captive portal, band selection.

| Plugin | Files (lines) | Data source | Action path | Pending/status model |
|---|---|---|---|---|
| **bluetooth** | `Panel.qml` (1045), `Model.js` (177), `manifest.json` | `Quickshell.Bluetooth` (`Bluetooth.defaultAdapter`, `Bluetooth.devices.values`) | `Quickshell.execDetached(["omarchy-bluetooth-device", action, address])` ([Panel.qml#L266-L293]) | `pendingActions` map addr→"connecting/disconnecting/forgetting" + timeout; rows show "Connecting…"/battery % ([#L18-L22], [#L260-L264], [#L912-L922]) |
| audio | `Panel.qml` (1248), `Model.js` (262) | `Quickshell.Services.Pipewire` | `Pipewire.preferredDefaultAudioSink = node` + `execDetached(omarchy-audio-output-set-default)` ([#L463-L473]) | none — `current: isActive` on `SinkRow` ([#L1013-L1023]) |
| network | `Panel.qml` (2087), `Model.js` (398) | `Quickshell.Networking` | direct API + processes | per-network connect state, passphrase editor |
| tailscale | `Panel.qml` (1273), `Service.qml` (637), `Model.js` (325), `TailscaleIcon.qml` | CLI polling: `Process` + `StdioCollector` + `Timer` in a sibling `Service.qml` instantiated inside the panel ([Panel.qml#L354-L357], [Service.qml#L389-L410]) | `tailscale …` argv processes | optimistic `_desired` state ([Service.qml#L13-L16]) |

Bluetooth structure ([shell/plugins/panels/bluetooth/Panel.qml]):

1. Root `Panel { moduleName; ipcTarget: "omarchy.bluetooth"; manageIpc: false }` with its own `IpcHandler` adding `toggleBluetooth` ([#L11-L17], [#L640-L649]).
2. Derived lists via `Model.deviceLists(devices)` → `connected` / `known` / `discovered` ([#L52-L55]); `Model.js` is pure JS (labels, grouping, `withPendingAction`).
3. Single cursor model: `focusSection` ("header"|"connected"|"known"|"discovered"), `selectedIndex`, `actionFocused`, `cursorActive`; identity tracked by address so rows moving between sections keep focus ([#L83-L100]).
4. UI: `BarIconButton` (left = toggle panel, right = toggle radio) ([#L651-L660]) → `KeyboardPanel { anchorItem: button; owner: root; bar: root.bar; open: root.opened; focusTarget: keyCatcher; contentWidth: fittedContentWidth(Style.space(380)); contentHeight: fittedContentHeight(column.implicitHeight) }` ([#L662-L670]) → `PanelKeyCatcher` ([#L672-L686]) → `Column { spacing: Style.space(14) }` with: hero (icon + status + `ToggleSwitch` on trailing edge) ([#L694-L765]), `PanelSeparator`, "CONNECTED" `PanelSectionHeader` + `Repeater` of `DeviceRow` ([#L771-L795]), `PanelSeparator`, `ListView` (height capped `Style.space(400)`, `clip: true`, `ScrollBar.vertical`) of known+discovered rows with inline section headers ([#L806-L865]), empty-state `Text` ([#L867-L878]).
5. `component DeviceRow: CursorSurface { required dev, rowIndex, sectionName, isDiscovered; hasCursor: rowSelected && !root.actionFocused; current: isConnected; … }` with `MouseArea` (hover sets root cursor; left = connect/disconnect; right = disconnect/forget), `PanelToolTip`, two-line `Text` (name + status), `PanelActionButton { iconText: "󰅙"; tooltipText: "Forget" }` shown on hover/selection ([#L885-L1043]).
6. Discovery lifecycle: start on open, stop on close if this instance owns it (`owesDiscoveryStop`) ([#L25-L31], `owesDiscoveryStop` at #L31).

A service-backed variant (`kinds: ["service","bar-widget"]`) is modelled by `services/media/`: `Service.qml` (523 lines, `Item { property var shell }` holding `Mpris`/`Pipewire` state) + `BarWidget.qml` (313 lines, `BarWidget { readonly property var mediaService: bar?.shell?.firstPartyServiceFor("omarchy.media") }`) + `manifest.json` with `"keepLoaded": true`, `"entryPoints": { "service": "Service.qml", "barWidget": "BarWidget.qml" }` ([shell/plugins/services/media/manifest.json], [BarWidget.qml#L6-L12]). Enabled third-party services are instantiated once per shell at startup/rescan (`_syncServices` → `ensureService`, [shell/shell.qml#L942-L979]) with no QML parent ([#L912]) and receive `shell`/`manifest`/… but **not** `settings` ([#L917-L921]). A third-party widget reaches its own service via `bar.shell.serviceFor("<own-id>")` (§1).

---

## 6. Per-monitor / instance gotchas for bar widgets

- **One widget instance per screen.** `Bar.qml` creates a `BarPanel` (PanelWindow) per output via `Variants { model: Quickshell.screens }` ([shell/plugins/bar/Bar.qml#L1196-L1206]); each `ModuleSlot` loads the widget component, so "a widget that appears once in the layout is still live once per screen" ([#L694-L706]). Anything the widget owns (Timers, Processes, sibling `Service {}` objects, discovery sessions) runs N times. Network's comment documents the consequence: "a bar widget is instantiated once per monitor" so it tracks which instance enabled the Wi-Fi scanner ([shell/plugins/panels/network/Panel.qml#L297-L318]); bluetooth uses `owesDiscoveryStop` for the same reason.
- **IPC targets are single-handler.** `BarWidget.qml` comment: "An IPC target only ever routes to one handler, but a bar surface exists per monitor, so the instance that owns the target relays the call to its peers" — `broadcast(method)` iterates `bar.moduleWidgets(moduleName)` and calls `method()` on each ([shell/Ui/BarWidget.qml#L25-L35]). Clock/indicators/system-update use `root.broadcast("refresh")` inside their `IpcHandler` ([shell/plugins/panels/clock/BarWidget.qml#L133-L143]). For third-party widgets `PluginBarApi.moduleWidgets(id)` only returns peers when `id === moduleName` ([shell/plugins/bar/Bar.qml#L262-L265]).
- **Panel open/close by hotkey does not go through the widget's IpcHandler.** `shell.summon/hide/toggle <id>` for bar-widget panels routes through `Bar.findPanelWidget` → `BarModel.pickPanelSlot(candidates, focusedScreenName())`, preferring an already-open copy, else the copy on Hyprland's focused monitor ([shell/shell.qml#L1157-L1162], [shell/plugins/bar/Bar.qml#L720-L760], [shell/plugins/bar/BarModel.js#L166-L178]). `Panel.ipcTarget` remains for direct `quickshell ipc` callers; set `manageIpc: false` to declare your own `IpcHandler` with extra methods (bluetooth/network/tailscale pattern).
- **One popup at a time.** `KeyboardPanel`/`PopupCard` call `bar.requestPopout(owner)` on open and `releasePopout` on close; `bar.activePopout` is coordinated across widgets and screens ([shell/Ui/PopupCard.qml#L72-L76]).
- **Settings re-injection.** After `shell.json` edits, the bar re-assigns `settings` on every live instance whose `moduleName` matches ([shell/plugins/bar/Bar.qml#L603-L615]); bind to `settings`/`setting()` rather than caching at `Component.onCompleted`.
- **Hot reload.** Saving under `~/.config/omarchy/plugins/` reloads plugin code; `keepLoaded: true` services survive the reload but only pick up code changes on shell restart ([shell/README.md] "Plugin manifest").
- **`allowMultiple`.** Default false; when true each layout entry is an independent instance with its own inline settings ([shell/README.md] "Storage rules" #6).
- **Facade vs. real Bar.** First-party widgets get the `Bar` root; third-party get `PluginBarApi` (§1). Do not rely on Bar-only members (`bar.moduleSlots`, `bar.shell.pluginRegistry`, etc.).

---

## Local install drift (read-only comparison, `/usr/share/omarchy`, version `4.0.0.alpha`)

- `shell/Ui/` on the local install lacks `PluginBarApi.qml`, `BackgroundMedia.qml`, `BackgroundVideo.qml`; the other 33 Ui files are present and `BarWidget`, `Panel`, `PanelHero`, `CursorSurface`, `Commons/Style.qml`, and `plugins/panels/bluetooth/Panel.qml` are byte-identical to the pinned commit.
- Local `shell/services/` has only `AppLibrary`, `AppSearch.js`, `BarWidgetRegistry`, `PluginRegistry`, `hidden-entries.sh` — none of the `Plugin*Api.qml` facades. Local `Bar.qml` injects `target.bar = root` (the real Bar) for every widget ([local `/usr/share/omarchy/shell/plugins/bar/Bar.qml:1769`]), i.e. the capability-scoped facade layer described in §1 is newer than the installed shell.
- Local `shell.qml` also carries `settingsForm`/`schema` only as registry metadata (3 grep hits, same as pinned).

---

## Implications for Sidecarchy (facts only)

- A Sidecarchy bar widget/panel written with `import qs.Ui` / `import qs.Commons` and dropped in `~/.config/omarchy/plugins/<id>/` gets the same components, `Color`/`Style` tokens, Nerd Font glyphs, and theme hot-reload as the first-party bluetooth/audio panels; no vendoring or relative-path imports are required.
- The bluetooth panel (`Panel` → `BarIconButton` + `KeyboardPanel` → `PanelKeyCatcher` → hero/`PanelSectionHeader`/`CursorSurface` rows/`PanelActionButton`, with a `pendingActions` map and `Model.js` for pure logic) is a directly reusable skeleton for a device picker; its device-action path is `Quickshell.execDetached([cli, action, id])` with optimistic pending state and timeout.
- If Sidecarchy needs state shared across monitors or persistent polling, the `services/media` shape (`kinds: ["service","bar-widget"]`, `keepLoaded`, widget reads `bar.shell.serviceFor(ownId)`) yields exactly one service instance; anything inside the widget itself runs once per screen and must be reference-counted or relayed via `broadcast()`.
- On the pinned commit, `schema`/`defaults`/`settingsForm` are inert metadata: user-tunable settings must be read with `setting(key, fallback)` from the inline `shell.json` entry, and written (if the plugin wants to) via `bar.shell.updateEntryInline(ownId, {...})`. Only `"string"` and `"integer"` (with `min/max/step/defaultValue`) appear in any first-party schema.
- The installed shell on this machine is older than the pinned commit (no `PluginBarApi`/`PluginShellApi`): code that reads `bar.shell.serviceFor(...)` will find `bar.shell` is the raw ShellRoot locally but a scoped facade on the pinned commit; `serviceFor`/`firstPartyServiceFor` exist on both.
- Plugin ids must not start with `omarchy.` ([bin/omarchy-plugin-validate#L53]); symlinks inside the plugin folder are rejected ([#L111-L116]).
