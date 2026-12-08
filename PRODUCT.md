# Product

## Register

product

## Users

A single Omarchy power user first (the author), at the desk with an iPad propped beside the monitor, who wants the iPad to become a Hyprland display with the least ceremony — then, later, a glance at the bar to confirm it is still streaming. Designed so any Omarchy user with the OpenDisplay iPad app can use it without reading documentation.

Primary task on any screen: connect the pre-selected iPad in one click. Secondary: see at a glance whether the stream is streaming, asleep, retrying, or broken — and why.

## Product Purpose

Sidecarchy is the Omarchy plugin (bar widget + panel + controller) that drives the native `opendisplay-hypr` Backend: it discovers OpenDisplay receivers over USB, lets the user select one explicitly, starts and stops a streaming Session, and reports the Session's true state. Success is a Session that starts in one click, survives a shell restart, and never leaves a stray virtual output behind — with a UI that never claims more than the Backend has confirmed.

## Brand Personality

quiet · exact · honest.

Says exactly what state the stream is in, in Omarchy's own visual vocabulary, and never decorates. Prefers an "unverified" badge to a green tick. Labels are nouns and verbs, not slogans. Errors name the condition and the next action.

## Anti-references

- Not a macOS built-in extended display / glassmorphism imitation.
- Not a dashboard with a big-number stats hero.
- Not a grid of identical device cards.
- No marketing tone, taglines, or logo moments inside the shell.
- No centred spinners; loading is skeleton rows or inline progress.

## Design Principles

1. **Omarchy-native or nothing.** The widget and panel are indistinguishable in craft from the built-in Bluetooth/Audio/Tailscale panels: same components, same tokens, same keyboard model.
2. **State is the content.** Every screen leads with the Session state and the selected Receiver; everything else is subordinate.
3. **Never over-claim.** "Connected" means frames confirmed; "unverified" is shown when identity was not checked; "disconnected" only after the output is confirmed gone.
4. **One click to the common case.** Last-used receiver pre-selected, Connect prominent, settings folded away.
5. **Every failure names its next action.** Backend missing → install command; unresponsive → Stop; stale output → Recover; receiver gone → Reconnect.

## Accessibility & Inclusion

Parity with Omarchy panels: full keyboard operation (arrow navigation, Enter, Esc closes), visible focus, `prefers-reduced-motion` respected, no colour-only state cues (every state has a glyph or word), contrast inherited from the active Omarchy theme.
