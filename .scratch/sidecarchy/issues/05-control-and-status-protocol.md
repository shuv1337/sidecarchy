# Control and status protocol between controller and backend

Type: grilling
Status: resolved
Blocked by: 04, 12
Map: ../map.md

## Question

Given the supervision model, define the machine contract: channel (stdout JSON lines vs owner-only Unix socket under `$XDG_RUNTIME_DIR`), framing, versioning, the state machine (`starting`, `discovering`, `connecting`, `streaming`, `sleeping`, `retrying`, `stopping`, `error`), the fields carried (selected receiver identity, output name, encoder, dimensions, last error), commands (`scan`, `connect <receiver>`, `disconnect`, `status`), and how diagnostics/tracing are kept separate from data. Decide what the backend must add to the existing CLI and whether standalone CLI behaviour is preserved unchanged.

## Answer

Resolved 2026-09-08 (PDT) over two native Plannotator interview rounds — bundles and submitted results in [grilling/05-round-1.interview.json](../grilling/05-round-1.interview.json) / [05-round-1.result.json](../grilling/05-round-1.result.json) and [05-round-2.interview.json](../grilling/05-round-2.interview.json) / [05-round-2.result.json](../grilling/05-round-2.result.json). Round 1 accepted every recommendation; round 2 deviated on `features`.

1. **Channel.** Owner-only Unix socket, default `$XDG_RUNTIME_DIR/sidecarchy/control.sock` (dir `0700`, socket `0600`), enabled by `--control-socket [PATH]`. Stale socket file is unlinked only after the singleton lock (next ticket) is held. Without the flag no socket exists and the CLI is unchanged.
2. **Framing.** NDJSON, UTF-8, one `{"type": …}` object per line. Backend always terminates and flushes lines before closing (Quickshell drops a trailing partial line).
3. **Direction and commands.** Backend → Controller: `hello` (first line on every connection, followed by a full `state`), `state` (every transition and in reply to `status`), `stats` (1 Hz, only while ≥1 connection is open), `bye` (last line before exit, with reason). Controller → Backend: `{"type":"status"}`, `{"type":"stop"}`. Nothing else in v1; Connect is "launch with arguments", Scan is a separate `--list` process.
4. **State machine.** `starting → connecting → streaming ↔ sleeping`; `retrying` (carries `attempt`, `next_retry_ms`); `stopping`; terminal `ended` with `reason ∈ {stopped, lease_expired, receiver_closed, receiver_refused, receiver_withdrawn, error}`. No standalone `error` state — errors are `ended` reasons or `last_error` on a live state. Maps onto existing `Phase`/`EndReason`.
5. **`state` payload.** `{state, since_ms, receiver{transport, name, address|null, udid|null, install_id|null, protocol_version|null}, output{name,width,height,scale,position}|null, encoder{backend, fps_target, bitrate}|null, lease{attached, grace_s}, last_error|null, attempt|null, next_retry_ms|null}`. `install_id` appears only after the receiver's `hello`; `receiver.name` is display-only, never trusted. `stats` is `{fps, encode_ms, queue_bytes, phone{…}}`, a separate type the UI may ignore.
6. **`--list --json` / `--recover --json`.** One schema-tagged JSON document on stdout: `{schema:1, receivers:[…], errors:{wifi:null|msg, usb:null|msg}}` (exit 0 even when a transport failed — absence of usbmuxd is data) and `{schema:1, removed:[…], forgotten:[…], skipped:[…]}`. Receiver fields are decided in *Receiver discovery and explicit selection*.
7. **Handshake and exit codes.** `hello = {type, proto:1, backend_version, pid, features}`; Controller declares `min_proto`/`max_proto` and never attaches on mismatch. `opendisplay-hypr --capabilities --json` prints the same object without starting a Session, for the load-time check. Exit codes: `0` clean stop, `2` usage, `10` lock held (External session), `11` compositor unavailable, `12` could not start (encoder/capture), `13` receiver unreachable at start, else `1`. `bye.reason` carries detail; the unit result is the fallback.
8. **Controller reconnect.** Loader-backed `Socket` recreated per attempt (empirically required); on `error`/`connected=false` retry at 250 ms, ×2, cap 2 s. At load: unit active but 10 consecutive failures → "session unresponsive" with a *Stop* action (`systemctl --user stop sidecarchy-session`), never auto-kill; unit inactive → no retries, that is idle.
9. **Diagnostics.** Tracing → stderr → journal (`journalctl --user -u sidecarchy-session`); the socket carries data only; the Controller never parses stderr; the panel offers "Open logs". Standalone CLI behaviour unchanged when the new flags are absent.
10. **Connections.** Any number of same-user connections; every event broadcast to all; commands accepted from any; Lease held while ≥1 connection is open.
11. **Lease flags.** `--control-socket` enables socket **and** lease together ("controlled mode"); `--lease-grace <seconds>` (default 30; `0` keeps the socket but disables the lease, for debugging).
12. **`hello.features` — transports only** (`wifi`, `usb`), a flat string list. Encoders and protocol capabilities are **not** advertised: the Controller must not grey out encoder choices from `hello`; encoder failure surfaces through `state.encoder` / `last_error` / exit `12`. *(User choice, differs from recommendation.)*
13. **Contract home.** `docs/CONTROL-PROTOCOL.md` in this repo, versioned by `proto`, written at spec hand-off.

Consequences: *Graceful stop* defines what `stop`/SIGTERM do between `stopping` and `bye`, and the lock that gates stale-socket unlink. *Receiver discovery* fills the `receivers[]` schema. *UI surface* consumes `state`/`stats` and the unresponsive/External-session/incompatible conditions. *Distribution* needs `--capabilities --json` for the backend-missing/incompatible check.
