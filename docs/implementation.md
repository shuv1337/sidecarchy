# Sidecarchy Implementation Guide

**TL;DR:** Sidecarchy splits a lightweight Quickshell controller/UI (`Service.qml` + `BarWidget.qml`) from a native Rust Wayland/H.264 sender (`opendisplay-hypr`) running in a transient `systemd-run --user` unit over an owner-only NDJSON Unix socket.

<!-- wtfm:revision -->
> Documents **v0.1.2** (`fa854ca+dirty`) · Doc revision **1** · Updated 2026-12-04
> Latest change: Add maintainer architecture, protocol, and build guide
<!-- /wtfm:revision -->

## Overview

Sidecarchy provides an Apple Sidecar experience on Omarchy Linux and Hyprland. The Omarchy plugin stays thin inside `omarchy-shell`: it probes backend capabilities, discovers USB-C iPads, launches the backend in its own transient user unit (`sidecarchy-session`), and renders live session telemetry and per-device settings. The Rust backend owns the Hyprland virtual output, Wayland frame capture, multi-threaded BGRA-to-NV12 conversion, H.264 encoding, `usbmuxd` transport, and Wayland virtual-pointer input forwarding.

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
| Backend CLI & runtime | [src/main.rs](../src/main.rs), [src/config.rs](../src/config.rs), [src/runtime.rs](../src/runtime.rs) | CLI parsing (`--usb-only`, `--list`, `--capabilities`, `--recover`, `ctl`, `marker`) and pipeline wiring |
| Control socket & lock | [src/control.rs](../src/control.rs) | NDJSON control server, ASCII-escaped JSON serializer, 30 s lease timer, `flock`, safe `openat` marker helper |
| Session state machine | [src/session.rs](../src/session.rs) | OpenDisplay v3 `hello`/`welcome`/heartbeat/reconnect/sleep/rotation orchestration |
| Hyprland compositor | [src/compositor/hypr/](../src/compositor/hypr/) | Headless output creation/readback/removal, Lua `hl.monitor` / `hl.dsp.workspace.move` / `hl.dsp.cursor.move` IPC, event socket |
| Capture & encode | [src/capture/](../src/capture/), [src/encode/](../src/encode/) | `ext-image-copy-capture-v1` + `wlr-screencopy` SHM capture, multi-band `swscale` BGRA→NV12, NVENC / `libx264` Annex-B normalization |
| USB transport & input | [src/transport/usbmux.rs](../src/transport/usbmux.rs), [src/input/pointer.rs](../src/input/pointer.rs) | `usbmuxd` device listing & port 9000 tunneling, Wayland `zwlr_virtual_pointer` touch/Pencil mapping |
| Output ledger | [src/state.rs](../src/state.rs) | Tracks Sidecarchy-created outputs and parked workspaces across crashes and sleep/wake |

## Repository map

| Path | Contents |
|---|---|
| `Service.qml`, `BarWidget.qml`, `lib/`, `ui/`, `i18n/` | Omarchy shell plugin (QML, JS, English string catalog) |
| `src/` | Native Rust `opendisplay-hypr` backend |
| `tests/controlled.rs` | Rust integration tests for control socket, lease, marker security, and fake `usbmuxd` |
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

    U->>S: Connect(udid)
    S->>B: --capabilities --json (verify proto 1, ["usb"])
    S->>B: --list --json --usb-only (resolve receiver)
    S->>B: systemd-run --user opendisplay-hypr --usb-only --transport=usb ...
    B->>B: flock(lock) + bind control.sock (0600)
    S->>B: connect control.sock (starts Lease)
    B-->>S: hello (pid verified == systemd MainPID)
    B->>I: usbmuxd connect port 9000 + hello/welcome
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
- **USB-only enforcement (`v0.1.2`):** Plaintext LAN Wi-Fi was removed after marketplace security review. Both capability probes and live `hello` require `proto: 1` with `"usb"` and without `"wifi"`, and every `--list` and launch passes `--usb-only` so older Wi-Fi-capable binaries fail `clap` argument parsing before discovery.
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

Verified in a clean sandbox checkout (`v0.1.2`):

```sh
omarchy plugin validate .
node --test tests/plugin/model.test.cjs tests/plugin/static.test.cjs
cargo fmt --check
cargo build --release --locked
TMPDIR=/tmp cargo test --locked
target/release/opendisplay-hypr --capabilities --json
target/release/opendisplay-hypr --list --json --usb-only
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

- **USB-C only in `v0.1.2`:** Encrypted, mutually authenticated Wi-Fi is tracked in [#6](https://github.com/shuv1337/sidecarchy/issues/6) (draft [#9](https://github.com/shuv1337/sidecarchy/pull/9)) and requires a compatible TLS-capable OpenDisplay iOS receiver.
- **No VA-API upload path:** `--encoder vaapi` fails closed; use `auto`, `nvenc`, or `x264`.
- **Conservative 30 fps default:** Default frame rate stays at `30` fps until capture+conversion benchmarks clear `>=55` fps headroom; `45` and `60` fps are opt-in in panel settings.
- **Shell restart during one-time legacy upgrade:** `Service.qml` remembers a rejected pre-`0.1.2` Wi-Fi unit in memory only; restarting `omarchy-shell` within that unit's 30 s lease grace reconnects once and resets the 30 s grace ([#10](https://github.com/shuv1337/sidecarchy/issues/10)).
- **Live physical iPad QA on `v0.1.2`:** Automated x86_64 and ARM64 suites pass; live physical iPad USB panel acceptance on `v0.1.2` is still pending (see [docs/VALIDATION.md](VALIDATION.md)).
