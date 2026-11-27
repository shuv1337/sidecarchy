# Design

Sidecarchy has no palette, type, or component vocabulary of its own. It renders inside the Omarchy Quattro shell and binds to Omarchy's live theme singletons (`import qs.Commons` → `Color`, `Style`) and UI kit (`import qs.Ui`). This document records that contract so prototypes and QML stay faithful. Sources: Omarchy `148945000fa5bea240864fde9ab551df49f16da6`, `shell/Commons/Color.qml`, `shell/Commons/Style.qml`, `shell/Ui/*`; inventory in `.scratch/sidecarchy/research/03-omarchy-ui-components.md`.

## Visual theme

Whatever the user's active Omarchy theme is. Values below are the **currently active theme on the reference machine** (`~/.local/state/omarchy/current/theme`) and are illustrative only; QML must bind to tokens, never literals.

| Role | Token | Current value |
|---|---|---|
| Background (bar, popups) | `Color.background` / `Color.popups.background` | `#011627` |
| Foreground text | `Color.foreground` / `Color.popups.text` | `#d6deeb` |
| Accent (actions, selection, active state) | `Color.accent` | `#82aaff` |
| Urgent (errors) | `Color.urgent` | `#ef5350` |
| Muted (secondary text) | `Color.muted` | `#575656` |
| Popup border | `Color.popups.border` (= Hyprland active border) | `#82aaff` |
| Dim text | `Qt.darker(foreground, 1.5)` | — |

Control state fills are foreground-tinted alphas from `Style`: normal 0.04, hover 0.08, selected 0.18, pressed 0.22 (`Style.hoverFillFor(fg, accent, urgent)` etc.).

## Typography

One family: `Style.font.family` (the `monospace` fontconfig alias → **JetBrainsMono Nerd Font**). Sizes derive from `Style.font.baseSize` (12): caption 10 · bodySmall 11 · body 12 · subtitle 13 · title 14 · heading 16 · display 24. Bar icon font 13. No second family, no fluid sizing.

Icons are Nerd Font private-use glyphs typed as text (e.g. `󰂯`), sized with `Style.font.icon` / `iconLarge` (18). Non-glyph icons are small QML drawings passed as `iconComponent`.

## Geometry and spacing

- Corner radius: `Style.cornerRadius` (= Hyprland `decoration:rounding`; **0 on the reference machine**).
- Gaps: `Style.gapsOut` (= half of `general:gaps_out`; **0 here**).
- Spacing scale via `Style.space(px)`: xxs 2 · xs 3 · sm 4 · md 6 · lg 8 · xl 10 · xxl 12 · xxxl 14 · huge 18; `controlHeight` 28, `popupRowHeight` 28, `rowPaddingX` 12, `panelPadding` 18, `popupPadding` 14, `panelGap` 14, `dropdownWidth` 240.
- Bar: `Style.bar.sizeHorizontal` 26, `iconSlot` 27, `iconCanvas` 16, `statusSlot` 21.

## Components (from `qs.Ui`)

- **Bar item:** `BarWidget` base + `BarIconButton` (glyph, optional label via `BarIndicator`).
- **Panel container:** `Panel` → `KeyboardPanel` (layer-shell popup, keyboard-primed, Esc closes) → `PanelKeyCatcher`.
- **Panel structure:** `PanelHero` (title row + primary control), `PanelSectionHeader` (with trailing action), `PanelSeparator`, rows as `CursorSurface` (keyboard cursor + hover from `hasCursor`/`current`), `PanelActionButton`, `PanelToolTip`.
- **Controls:** `ToggleSwitch`, `Dropdown`, `PanelSlider`, `NumberField`, `Button`, `ButtonGroup`, `ConfirmDialog`.
- **Structural model:** `shell/plugins/panels/bluetooth/Panel.qml` (hero toggle → section header → device rows with per-row actions).

## Layout rules

- One panel width class (bluetooth-panel width); content scrolls, header stays.
- Hero first: state + selected receiver + primary action. List second. Settings folded last.
- Rows are 28 px tall, 12 px horizontal padding, label left, meta/tag centre-right, action right.

## States and motion

Every interactive element has default / hover / focus / pressed / disabled. Loading = skeleton rows (foreground at 0.04–0.08 alpha), never a centred spinner. Transitions 150–200 ms ease-out; state glyph changes are instant; `prefers-reduced-motion` → no transitions.

## Non-colour state cues (required)

| Condition | Glyph | Word |
|---|---|---|
| idle | `󰍹` | Sidecarchy |
| scanning | `󰍹` + bar dot / skeleton | Scanning… |
| connecting | `󰍹` + progress line | Connecting… |
| streaming | `󰍺` | Streaming |
| sleeping | `󰤄` | Asleep |
| retrying | `󰑐` | Retrying · n |
| error / ended | `󰅙` | names the reason |
| backend missing / broken / incompatible | `󰀦` | names the condition |
| external session | `󰌾` | External session |
| unresponsive | `󰀦` | Unresponsive |
| unverified receiver | `󰋗` badge | unverified |
