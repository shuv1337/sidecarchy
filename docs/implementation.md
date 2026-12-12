# Sidecarchy Implementation Guide

**TL;DR:** Sidecarchy splits a lightweight Quickshell controller/UI (`Service.qml` + `BarWidget.qml`) from a native Rust Wayland/H.264 sender (`opendisplay-hypr`) running in a transient `systemd-run --user` unit over an owner-only NDJSON Unix socket.

<!-- wtfm:revision -->
> Documents **v0.2.0** (`faf2af7`) · Doc revision **2** · Updated 2026-12-07
> Latest change: Document v0.2.0 mTLS Wi-Fi, DMA-BUF capture, bounded queues, and local-checkout packaging
<!-- /wtfm:revision -->

## Overview

Sidecarchy extends an Omarchy Linux / Hyprland desktop onto an iPad over wired USB-C or encrypted TLS 1.3 mTLS Wi-Fi. The Omarchy plugin stays thin inside `omarchy-shell`: it probes backend capabilities (`proto: 2`, `features: ["usb", "wifi-mtls"]`), discovers USB-C and paired mTLS Wi-Fi iPads, drives QR pairing and live trust revocation, launches the backend in its own transient user unit (`sidecarchy-session`), and renders live session telemetry and per-device settings. The Rust backend owns the Hyprland virtual output, `/dev/udmabuf` DMA-BUF (and SHM fallback) Wayland frame capture, zero-copy multi-threaded RGBX-to-NV12 conversion, low-latency H.264 encoding, `usbmuxd` and TLS 1.3 mTLS transports, and bounded Wayland virtual-pointer input forwarding.

## Architecture

```mermaid
flowchart TB
    subgraph Shell["omarchy-shell (Quickshell)"]
        Bar["BarWidget.qml\n(Ui.Panel + BarIconButton)"]
        UI["ui/*.qml\n(PanelContent, SessionBlock,\nSettingsBlock, ReceiverRow,\nConditionNotice)"]
        Svc["Service.qml\n(singleton controller +\nIpcHandler)"]
        Model["lib/Model.js +\nlib/TextSafety.js +\nlib/OneShot.qml"]
    end

    subgraph Runtime["$XDG_RUNTIME_DIR/sidecarchy (0700)"]
        Sock["control.sock (0600)"]
        Lock["lock (flock)"]
        Marker["controller.json (0600)"]
    end

    subgraph Unit["sidecarchy-session (systemd-run --user)"]
        Main["src/main.rs + src/runtime.rs"]
        Ctl["src/control.rs"]
        Sess["src/session.rs"]
        Hypr["src/compositor/hypr/*"]
        Cap["src/capture/*"]
        Enc["src/encode/ffmpeg.rs"]
        Mux["src/transport/usbmux.rs"]
        Inp["src/input/pointer.rs"]
    end

    Bar --> UI
    Bar <--> Svc
    Svc --> Model
    Svc <--> Sock
    Svc -->|"opendisplay-hypr marker"| Marker
    Ctl <--> Sock
    Ctl --> Lock
    Main --> Ctl
    Main --> Sess
    Sess --> Hypr
    Sess --> Cap
    Cap --> Enc
    Enc --> Mux
    Mux --> Inp
```

### Components

| Component | Path | Responsibility |
|---|---|---|
| Plugin manifest | [manifest.json](../manifest.json) | Declares `service` + `bar-widget` kinds, `keepLoaded: true`, and marketplace metadata |
| Controller service | [Service.qml](../Service.qml) | Singleton lifecycle state machine, capability probe, transient unit launch/attach/stop, `IpcHandler` |
| Pure JS model & safety | [lib/Model.js](../lib/Model.js), [lib/TextSafety.js](../lib/TextSafety.js), [lib/OneShot.qml](../lib/OneShot.qml) | State/view derivation, bounded UTF-8 chunk framing, markup neutralization, bounded subprocess runner |
| Bar widget & panel UI | [BarWidget.qml](../BarWidget.qml), [ui/](../ui/) | Omarchy Quattro theme-bound bar icon, keyboard-navigable panel, telemetry, settings, notices |
| Backend CLI & runtime | [src/main.rs](../src/main.rs), [src/config.rs](../src/config.rs), [src/runtime.rs](../src/runtime.rs) | CLI parsing (`--usb-only`, `--wifi-mtls`, `--list`, `--capabilities`, `--recover`, `pair`, `ctl`, `marker`) and bounded runtime pipeline wiring |
| Control socket & lock | [src/control.rs](../src/control.rs) | NDJSON control server (`proto: 2`), ASCII-escaped JSON serializer, 30 s lease timer, `flock`, fail-closed revocation stop confirmation, safe `openat` marker helper |
| Pairing & mTLS trust | [src/pairing/](../src/pairing/), [src/transport/tls.rs](../src/transport/tls.rs) | Ephemeral QR pairing (`sidecarchy-pair/1`), TLS 1.3 mTLS streaming (`sidecarchy-od/3`), SPKI fingerprint pinning, manual host overrides, and revocation |
| Session state machine | [src/session.rs](../src/session.rs) | OpenDisplay v3 `hello`/`welcome`/heartbeat/reconnect/sleep/rotation orchestration with bounded unknown-type history |
| Hyprland compositor | [src/compositor/hypr/](../src/compositor/hypr/) | Headless output creation/readback/removal, Lua `hl.monitor` / `hl.dsp.workspace.move` / `hl.dsp.cursor.move` IPC, event socket |
| Capture & encode | [src/capture/](../src/capture/), [src/encode/](../src/encode/) | `ext-image-copy-capture-v1` `/dev/udmabuf` DMA-BUF + `wlr-screencopy` SHM capture, request-start pacing, zero-copy multi-band RGBX→NV12, NVENC / low-latency `libx264` Annex-B normalization |
| Transports & input | [src/transport/](../src/transport/), [src/input/pointer.rs](../src/input/pointer.rs) | `usbmuxd` port 9000 tunneling, Bonjour `_sidecarchy._tcp` + TLS 1.3 mTLS Wi-Fi, bounded Wayland `zwlr_virtual_pointer` touch/Pencil mapping |
| Output ledger | [src/state.rs](../src/state.rs) | Tracks Sidecarchy-created outputs and parked workspaces across crashes and sleep/wake |

## Repository map

| Path | Contents |
|---|---|
| `Service.qml`, `BarWidget.qml`, `lib/`, `ui/`, `i18n/` | Omarchy shell plugin (QML, JS, English string catalog) |
| `src/` | Native Rust `opendisplay-hypr` backend |
| `tests/controlled.rs`, `tests/phase1_wifi_backend.rs` | Rust integration tests for control socket, lease, marker security, fake `usbmuxd`, and TLS 1.3 mTLS Wi-Fi pairing/streaming/revocation |
| `tests/plugin/` | Node model/static tests, offscreen Quickshell UI tests (`tst_ui.qml`), Seam-3 headless controller tests (`seam3.py`), and deterministic preview renderer (`render_preview.sh`) |
| `packaging/arch/` | Arch Linux `PKGBUILD` for `opendisplay-hypr` |
| `docs/` | User guide, implementation guide, control protocol, validation record, security audit, and captured screenshots |
| `examples/` | `fake_receiver.rs` loopback receiver for protocol/codec verification |
| `scripts/` | `hypr-smoke.sh` compositor lifecycle smoke script |

## Data and control flow

```mermaid
sequenceDiagram
    participant U as User (BarWidget)
    participant S as Service.qml
    participant B as opendisplay-hypr (systemd-run)
    participant H as Hyprland
    participant I as iPad (OpenDisplay)

    U->>S: Connect(udid or paired_id)
    S->>B: --capabilities --json (verify proto 2, ["usb","wifi-mtls"])
    S->>B: --list --json --wifi-mtls (resolve receiver)
    S->>B: systemd-run --user opendisplay-hypr (--usb-only or --wifi-mtls) ...
    B->>B: flock(lock) + bind control.sock (0600)
    S->>B: connect control.sock (starts Lease)
    B-->>S: hello (pid verified == systemd MainPID)
    B->>I: usbmuxd :9000 or TLS 1.3 mTLS :9443 + hello/welcome
    B->>H: hl.monitor rule + output create headless OD-*
    loop Streaming
        H->>B: Wayland frame (BGRA)
        B->>I: H.264 Annex-B access unit
        I->>B: touch / Pencil / phone stats
        B->>H: zwlr_virtual_pointer events
        B-->>S: 1 Hz stats NDJSON
    end
    U->>S: Disconnect
    S->>B: {"type":"stop"}
    B->>H: output remove + readback verify
    B-->>S: bye{stopped} + exit 0
```

## Key design decisions

- **Out-of-process transient unit (`systemd-run --user`):** Quickshell destroys child `Process` objects on shell restart or plugin reload. Running `opendisplay-hypr` in `sidecarchy-session` with a 30-second control-socket lease lets live streams survive shell reloads while guaranteeing virtual output cleanup if the shell exits permanently.
- **Encrypted mTLS Wi-Fi + USB-C default (`v0.2.0`):** Plaintext LAN Wi-Fi remains disabled. Both capability probes and live `hello` gate encrypted Wi-Fi on `proto: 2` + `"wifi-mtls"` while rejecting legacy `"wifi"`. Pairing uses ephemeral TLS 1.3 (`sidecarchy-pair/1`) and streaming uses mutually authenticated pinned SPKI certificates (`sidecarchy-od/3`) with fail-closed revocation shutdown confirmation (`stop_revoked` requires `state` and `bye`).
- **Bounded receiver queues & diagnostic history:** `Runtime` isolates receiver input onto a bounded channel (256 slots) separate from lifecycle events and `oneshot` shutdown, `VirtualPointer` uses a bounded event queue (256 slots) that never drops `reconfigure` or `release_all`, and unknown receiver message-type sets are capped at 64 entries.
- **Local-checkout `PKGBUILD`:** `packaging/arch/PKGBUILD` uses `source=()` and builds directly from the verified local checkout (`CARGO_TARGET_DIR="${srcdir}/target"`, `--locked`), eliminating mutable remote git tag fetches.
- **DMA-BUF `/dev/udmabuf` capture + request-start pacing (`src/capture/`, `src/encode/`):** Uses `linux-dmabuf-v1` buffers backed by `/dev/udmabuf` (~58.8 FPS at `2732×2048`) with transparent `wl_shm` fallback, request-start frame pacing, zero-copy multi-band RGBX→NV12 conversion, and low-latency `libx264` tuning.
- **ASCII-escaped JSON + bounded `SplitParser`:** `Service.qml` and `lib/OneShot.qml` bound every incoming line before newline in UTF-8 without `StdioCollector`. `src/control.rs::to_ascii_json_string` escapes non-ASCII code points with `\u` hex escapes so arbitrary socket/pipe read splits never corrupt multi-byte UTF-8 receiver names.
- **Hardened runtime marker helper (`opendisplay-hypr marker`):** Runtime attachment markers (`$XDG_RUNTIME_DIR/sidecarchy/controller.json`) are read, written atomically (`renameat`), and cleared through `openat` with `O_NOFOLLOW | O_CLOEXEC`, `fstat` regular-file/UID/2048 B checks, and `0700`/`0600` permissions instead of QML `FileView` or shell `rm`.
- **Banded parallel `swscale` (`src/encode/ffmpeg.rs`):** Unscaled even-dimension BGRA-to-NV12 frames split across up to 8 `SwsContext` bands with `Flags::AREA` (matching single-band output byte-for-byte across seams) and 64 B initialized trailing input padding; rescaled frames fall back to single-band `Flags::BILINEAR` and verify returned destination row counts.
- **No portal or PipeWire:** Direct Wayland `ext-image-copy-capture-v1` (with `wlr-screencopy` fallback) avoids desktop share pickers on every connect and wake.

## Configuration and runtime files

- **Plugin settings:** Inline `dev.shuv.sidecarchy` entry in `~/.config/omarchy/shell.json` (only `Service.qml` writes it via `shell.updateEntryInline`).
- **Backend device prefs:** `~/.config/opendisplay-hypr/devices.toml`.
- **Managed output ledger:** `$XDG_STATE_HOME/opendisplay-hypr/managed-outputs.toml`.
- **Runtime directory:** `$XDG_RUNTIME_DIR/sidecarchy/` (`0700`), containing `control.sock` (`0600`), `lock`, and `controller.json` (`0600`).
- **Environment variables:** `XDG_RUNTIME_DIR`, `XDG_STATE_HOME`, `HYPRLAND_INSTANCE_SIGNATURE`, `RUST_LOG`, `USBMUXD_SOCKET_ADDRESS` (absolute Unix path override used by tests), `OMARCHY_PATH`, `TMPDIR`.

## Build, test, and run

Verified in a clean checkout (`v0.2.0`):

```sh
omarchy plugin validate .
node --test tests/plugin/model.test.cjs tests/plugin/static.test.cjs
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo build --release --locked
TMPDIR=/tmp cargo test --all-targets --locked
target/release/opendisplay-hypr --capabilities --json
target/release/opendisplay-hypr --list --json --wifi-mtls
```

Additional local suites (require Quickshell + Omarchy installed):

```sh
./tests/plugin/run_ui.sh
./tests/plugin/run.sh
./tests/plugin/render_preview.sh
```

## Extending

- **Add a panel setting:** Add validation and defaults in `lib/Model.js` (`normalizeReceiverSettings`, `buildLaunchArgv`), wire controls in `ui/SettingsBlock.qml`, add strings in `i18n/en.json`, and add unit tests in `tests/plugin/model.test.cjs`.
- **Add a translation:** Copy `i18n/en.json` to `i18n/<locale>.json` (using Omarchy locale codes) keeping `%1`/`%2` format tokens and CLDR plural objects (`one`, `other`, etc.).
- **Add a backend control event:** Update `src/control.rs`, `docs/CONTROL-PROTOCOL.md`, `lib/Model.js` (`parseLine`), and add regression tests in `tests/controlled.rs` and `tests/plugin/seam3.py`.

## Known limits

- **No VA-API upload path:** `--encoder vaapi` fails closed; use `auto`, `nvenc`, or `x264`.
- **Conservative 30 fps default:** Default frame rate stays at `30` fps for broad hardware compatibility; `45` and `60` fps are opt-in in panel settings (backed by `v0.2.0` `/dev/udmabuf` DMA-BUF capture).
- **Shell restart during a legacy upgrade ([#10](https://github.com/shuv1337/sidecarchy/issues/10)).** Before releasing a rejected unit's socket, the controller allows up to 2 s to store its PID and monotonic process start time in `controller.json`. On restart, matching both systemd values prevents a connection from renewing the 30 s lease. Inactivity or a different identity clears the rejection. The marker helper returns exit 14 for malformed or oversized contents, which the controller discards. A read error leaves the file untouched. If storage fails or times out, the controller warns and relies on memory, so a shell restart can renew the lease again.
- **Companion iPad app for encrypted Wi-Fi:** Encrypted mTLS Wi-Fi requires the companion [Sidecarchy](https://github.com/shuv1337/sidecarchy-ipad) iPad receiver; stock OpenDisplay remains supported over wired USB-C.
