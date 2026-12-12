# Control protocol (proto 2)

The machine contract between the Backend (`opendisplay-hypr`) and a controller
such as the Sidecarchy plugin. Nothing here changes the plain CLI: without the
flags below it behaves as before.

## Controlled mode

`--control-socket [PATH]` enables the control socket **and** the Lease.

- Default path: `$XDG_RUNTIME_DIR/sidecarchy/control.sock`. The directory is
  `0700`, the socket `0600`. A stale socket file is unlinked only after the
  Session lock is held; the socket is removed on exit.
- `--lease-grace <seconds>` (default 30). `0` keeps the socket and disables the
  Lease.
- **Lease** = at least one open connection. With none, the grace timer runs
  and the Backend stops cleanly when it expires. The timer also runs from
  start, until the first connection attaches.
- Any number of same-user connections may attach. Events go to all of them;
  commands are accepted from any.
- In Controlled mode a Session that never reaches its receiver gives up: three
  refused dials end it with `receiver_refused`, ten seconds of unreachability
  with `receiver_withdrawn` (exit 13). The plain CLI keeps redialing.

## Framing

NDJSON, UTF-8: one `{"type": …}` object per line. The Backend terminates and
flushes every line, and `bye` before closing. Tracing goes to stderr only.

## Backend → controller

| `type` | When | Fields |
|---|---|---|
| `hello` | First line on every connection | `proto` (2), `backend_version`, `pid`, `features: ["usb", "wifi-mtls"]` |
| `state` | After `hello`, on every change, and in reply to `status` | see below |
| `stats` | 1 Hz while a connection is open and the Session is `streaming`, `sleeping` or `retrying` | `fps`, `encode_ms`, `queue_bytes`, `phone` — each may be `null` |
| `bye` | Last line before exit | `reason`, `last_error` |

`stats.encode_ms` is reserved and currently always `null`. `stats.phone` is the
receiver's most recent stats object, passed through.

USB remains the default; reconnect never switches transports. Controllers
must gate encrypted Wi-Fi on **both** `proto == 2` and `"wifi-mtls"` in
`features`, reject legacy `"wifi"`, and check both the executable's
`--capabilities --json` and the live `hello`. The v0.1.2 plugin only accepts
proto 1. Use its matching USB-only binary until the plugin is updated.

### `state`

```json
{"type":"state","state":"streaming","since_ms":1790000000000,
 "receiver":{"transport":"usb","name":"iPad","address":null,
             "udid":"00008101-0011223344556677","install_id":"…","protocol_version":3},
 "output":{"name":"OD-…","width":2732,"height":2048,"scale":2.0,
           "position":{"x":5120,"y":0}},
 "encoder":{"backend":"h264_nvenc","fps_target":30,"bitrate":18000000},
 "lease":{"attached":true,"grace_s":30},
 "last_error":null,"attempt":null,"next_retry_ms":null}
```

- `state`: `starting → connecting → streaming ↔ sleeping`; `retrying` (with
  `attempt`, `next_retry_ms`); `stopping`; terminal `ended`, which adds
  `reason`.
- `reason` ∈ `stopped`, `lease_expired`, `receiver_closed`, `receiver_refused`,
  `receiver_withdrawn`, `identity_mismatch`, `peer_not_paired`, `tls_auth_failed`,
  `alpn_mismatch`, `receiver_busy`, `error`. There is no error state:
  errors are an `ended` reason or `last_error` on a live state.
- `since_ms`: Unix epoch milliseconds at which the current `state` was entered.
- `receiver.install_id` and `protocol_version` are set only after the
  receiver's `hello`. `receiver.name` is display-only, never identity.
- `receiver.paired_id` identifies the selected Wi-Fi target even before dialing.
  `receiver.security` appears only after admission of a live peer's `hello`:
  `{"mode":"usb-usbmuxd"}` or `{"mode":"tls13-mtls","peer_fp":"sha256:<base64url>"}`.
  A discovery result is never proof of authentication.
- `output` is `null` until an output exists, while `sleeping`, and for the
  synthetic source. `output.position` is in logical layout coordinates.

## Controller → Backend

`{"type":"status"}` — replies with a `state`.
`{"type":"stop"}` — begins the graceful stop. Unknown types are ignored.

## Stopping

SIGTERM, SIGINT and `stop` share one path: `stopping` → cancel the session →
remove the output → read back that the compositor no longer lists it → clear
the ledger → `bye{stopped}` → exit 0. If removal fails or the output is still
listed, the ledger entry is kept and the Session ends with `bye{error}`,
exit 1. A second signal while stopping exits 1 at once and leaves the ledger
for the next sweep.

## Session lock

`flock(LOCK_EX|LOCK_NB)` on `$XDG_RUNTIME_DIR/sidecarchy/lock`, taken first by
every Session (Controlled or plain), by `--recover`, and by the output tools
(`--dry-output`, `--capture-dump`, `--capture-bench`). Held → exit 10.
`--list`, `--capabilities` and `ctl` do not take it.

## One-shot commands

Each prints exactly one JSON document on stdout.

- `--capabilities --json` — the `hello` object, without starting a Session.
- `--list --json --usb-only` — `{"schema":1,"receivers":[…],"errors":{"wifi":…,"usb":…}}`.
  Exit 0 even when a transport failed; its error string is in `errors`.
  Row: `{transport, key, name, install_id|null, protocol_version|null,
  wifi{addresses, port, address}|null, usb{udid, paired_name}|null, known}`.
  Only USB rows are emitted; Wi-Fi fields are retained for schema compatibility.
  `key` is `udid:<udid>`. `usb.paired_name` is true when lockdown
  returned a device name. `known` is true when the ledger or preferences have
  seen the install ID.
- `--list --json --wifi-mtls` also emits `_sidecarchy._tcp` routes and saved
  manual hosts (`paired`, `encrypted`, `addresses`, `port`). Only launch
  paired encrypted rows: `--transport=wifi --wifi-mtls --paired-id ID`.
  Optional `--host` and `--port` change routing only. `--usb-only` conflicts
  with both Wi-Fi scan and launch. Authentication, ALPN and trust failures
  end the session immediately with exit 13, including on reconnect.
- `--recover --json` — `{"schema":1,"removed":[…],"forgotten":[…],"skipped":[…]}`
  (output names). Takes the lock, runs the stale sweep, leaves parked-workspace
  records alone.

`--expect-id <install_id>`: after the receiver's `hello`, a different id ends
the Session with `identity_mismatch` (exit 13) before any output is created. A
USB receiver that sends no id proceeds with
`last_error = "receiver identity unverified"`.

### Pairing

`pair --qr --json` is interactive. Read one ASCII JSON event per line:
`ready` contains `tx_id`, `qr_uri`, `qr_matrix` (rows of 0/1), `sender_fp_short`,
and `expires_in_s`. Keep the URI and matrix in memory only (`tok`/`qr_uri` must
never appear in CLI argv, logs, crash dumps, IPC, `settings.json`, or on-disk
clipboard history; only user-initiated stdin-only copy marked `--sensitive` /
`x-kde-passwordManagerHint` is permitted for paste-based pairing fallback). `candidate`
contains the verified `receiver_id`, `name`, `peer_fp`, `peer_fp_short` and
`address`. Send `{"type":"confirm","tx_id":"…"}` only after the user checks
the fingerprint. `dial_manual` also requires `address` (literal `ip:port`).
`cancel`, stdin EOF, SIGTERM and expiry invalidate pending confirmation.
`terminal.status` is `paired`, `cancelled`, `expired`, `disconnected`,
`id_pin_conflict` or `error`. A lost ACK can be recovered with same-pin pairing.

`pair --list --json` returns the schema-1 trust store. `pair --revoke ID --json`
removes trust and stops the matching session. `pair --set-host ID HOST --json`
saves a routing override; pass `clear` to remove it. The store defaults to
`$XDG_DATA_HOME/opendisplay-hypr` (override: `--data-dir` or `OPENDISPLAY_DATA_DIR`).

`opendisplay-hypr ctl status|stop [--socket PATH]` — a thin socket client for
when the shell is down. `status` prints the `state` line; `stop` sends `stop`
and waits up to 10 s for `bye`, which it prints. Exit 0, or 1 when there is no
Session or it did not answer.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Clean stop (`stopped`, `lease_expired`, `receiver_closed`) |
| 2 | Usage |
| 10 | Session lock held (another session is running) |
| 11 | Compositor unavailable |
| 12 | Could not start |
| 13 | Receiver unreachable at start, or identity mismatch |
| 14 | `marker read`: the controller marker is malformed or oversized (read errors still exit 1) |
| 1 | Anything else, including a receiver lost after it had connected |

## Compatibility

By `proto` range only: a controller declares the range it supports and does not
attach outside it.
