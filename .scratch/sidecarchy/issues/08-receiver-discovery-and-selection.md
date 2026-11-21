# Receiver discovery and explicit selection

Type: grilling
Status: resolved
Blocked by: 05
Map: ../map.md

## Question

Define discovery output and selection policy. `--list` today prints tab rows and hides errors in tracing. Decide the JSON shape (per-transport error vs empty distinction, name, addresses, protocol version, TXT id, USB udid/label), how a receiver reachable over both Wi-Fi and USB is shown (two rows, since dedup is out of scope — but labelled how?), what "explicit selection" persists (address? udid? install ID?), what the controller passes to the backend (argument vector, never shell text), whether post-`hello` identity must match the selection and what happens if it doesn't, and the scan trigger policy (on panel open, manual, bounded).

## Answer

Resolved 2026-09-09 (PDT) in one native Plannotator interview round — [grilling/08-round-1.interview.json](../grilling/08-round-1.interview.json) / [08-round-1.result.json](../grilling/08-round-1.result.json); every recommendation accepted.

1. **`receivers[]` row schema** (inside the `schema:1` document from *Control and status protocol*):
   `{transport: "wifi"|"usb", key, name, install_id|null, protocol_version|null, wifi: {addresses: [...], port, address: "host:port"}|null, usb: {udid, paired_name: bool}|null, known: bool}`.
   `key` is the selection identity: `install_id` for Wi-Fi when the TXT `id` is present, else `addr:<host:port>`; `udid:<udid>` for USB. A USB row's `install_id` comes from the ledger's udid→install association when known. `known` = the ledger/preferences have seen this install_id before. `name` is display-only, never identity.
2. **Persisted selection.** shell.json inline settings hold `{transport, key, name}` of the selected Receiver. At Connect the Controller runs a fresh `--list --json`, finds the row whose `key` matches, and launches with that row's *current* address/udid. `addr:` keys are address-pinned and labelled "unverified". Key not found → "receiver not found — rescan"; the Controller never substitutes another receiver.
3. **Identity verification.** New Backend flag `--expect-id <install_id>`, passed whenever the selection has one. After the receiver's `hello`: `hello.id` present and ≠ expected → Session ends with `ended{reason: identity_mismatch}`, exit 13, no output created (adds `identity_mismatch` to the `ended.reason` set). `hello.id` absent (pre-pv-2 receiver) → proceed with `last_error = "receiver identity unverified"`. Plain CLI without the flag is unchanged.
4. **Same iPad over both transports.** Two rows, each tagged with its transport. When a USB row's associated `install_id` equals a Wi-Fi row's TXT id, both carry a "same device" hint and sort adjacent. No merging, no automatic transport choice (dedup/promotion remain out of scope).
5. **Scan policy.** Scan on panel open when the cached result is older than 10 s, on an explicit *Rescan*, and always at Connect. Never periodic. At most one scan process at a time, owned by the Controller; results cached with their age visible in the panel.
6. **Redial.** The Backend's `retrying` state redials the pinned address/udid only — no mDNS re-resolution in v1. When it gives up (`receiver_withdrawn` / `receiver_refused` / grace expired), the Controller offers *Reconnect*, which rescans and re-resolves the **same key** into a new Session. Auto-mode's "first discovered peer" behaviour must not be reachable from the Controller.
7. **Pre-selection.** The last-used Receiver is pre-selected when present in the fresh scan so Connect is one click; Connect always requires the click; the Controller never connects on load or on plugin enable.

Launch argument vectors (Controller → `systemd-run`): Wi-Fi `opendisplay-hypr --control-socket --transport wifi --host <host:port> [--expect-id <id>] …`; USB `opendisplay-hypr --control-socket --transport usb --usb-udid <udid> [--expect-id <id>] …`. Consequences: *UI surface* now has the full list/selection model (rows, hints, unverified badge, Rescan, Reconnect, "not found"). *Lifecycle UX matrix* uses `identity_mismatch` and the Reconnect path.
