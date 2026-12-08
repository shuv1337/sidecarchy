# Sidecarchy

> Use an iPad as an extended external display on Omarchy and Hyprland over USB-C or encrypted mTLS Wi-Fi.

**TL;DR:** Sidecarchy turns an iPad into an extended external Hyprland monitor for your MacBook or Linux PC on Omarchy, with low-latency DMA-BUF capture, H.264 video, touch, and Apple Pencil input over **wired USB-C** or **encrypted, mutually authenticated Wi-Fi (TLS 1.3 mTLS)**. Add the plugin via `omarchy plugin add https://github.com/shuv1337/sidecarchy`, then build the native `opendisplay-hypr` backend directly from the verified local checkout with `makepkg -Csic`.

<!-- wtfm:revision -->
> Documents **v0.2.0** (`faf2af7`) · Doc revision **2** · Updated 2026-12-07
> Latest change: Update to v0.2.0 with encrypted mTLS Wi-Fi, DMA-BUF capture, and local-checkout PKGBUILD
<!-- /wtfm:revision -->

[![CI](https://github.com/shuv1337/sidecarchy/actions/workflows/ci.yml/badge.svg)](https://github.com/shuv1337/sidecarchy/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/shuv1337/sidecarchy)](https://github.com/shuv1337/sidecarchy/releases/tag/v0.2.0) [![License: GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](./LICENSE) [![Omarchy Marketplace](https://img.shields.io/badge/Omarchy-Marketplace-82aaff)](https://omarchyplugins.com/plugin.html?id=dev.shuv.sidecarchy)

Sidecarchy combines an Omarchy Quattro bar plugin (`dev.shuv.sidecarchy`) with a native Rust backend (`opendisplay-hypr`). It creates a real Hyprland headless display, captures frames directly over Wayland via `/dev/udmabuf` DMA-BUF (with SHM fallback and no portal picker), encodes H.264 with NVENC or low-latency `x264`, streams over **USB-C** or **encrypted TLS 1.3 mTLS Wi-Fi** to the companion [Sidecarchy](https://github.com/shuv1337/sidecarchy-ipad) iPad app (or over USB-C to the free [OpenDisplay](https://apps.apple.com/search?term=OpenDisplay) iPad app), and maps touch and Apple Pencil input back into Hyprland through a Wayland virtual pointer.

**Transport note:** `v0.2.0` supports **wired USB-C** (default) and **opt-in encrypted Wi-Fi (`TLS 1.3` mTLS, `ALPN=sidecarchy-od/3`)** with QR pairing (`Copy Pairing URI` via `wl-copy --sensitive`), Bonjour `_sidecarchy._tcp` discovery, manual/Tailscale host overrides, and live trust revocation. Unencrypted Wi-Fi remains disabled, and reconnect never switches transports.

## See it in action

### 1. Bar widget

![Sidecarchy icon in the Omarchy top bar](docs/images/bar-widget.png)

_The bar icon sits in the right section of the Omarchy bar. Left-click opens the panel; right-click toggles streaming for the selected iPad._

### 2. Discover and connect an iPad

<img src="docs/images/panel-idle.png" alt="Sidecarchy panel showing discovered USB iPads ready to connect" width="380">

_Plug in an iPad over USB-C with OpenDisplay open. Sidecarchy lists connected iPads, marks the last-used device, and connects in one click._

### 3. Live streaming telemetry

<img src="docs/images/panel-streaming.png" alt="Sidecarchy panel actively streaming 2732x2048 at 2x scale to an iPad Pro over USB" width="380">

_While streaming, the panel reports verified device identity, virtual Hyprland output geometry and coordinates, encoder backend, target vs delivered frame rate, bitrate, session uptime, and one-click journal logs._

### 4. Per-iPad display settings

<img src="docs/images/panel-settings.png" alt="Sidecarchy expanded settings for display position, scale, encoder, frame rate, bitrate, and cursor" width="380">

_Configure placement (`Right`, `Left`, `Above`, `Below`, or `Auto`), HiDPI scale (`1×`, `2×`), encoder (`Auto`, `NVENC`, `x264`), frame rate (`15`, `24`, `30`, `45`, `60` fps), bitrate (`8`, `12`, `18` Mbps), and cursor visibility per iPad._

### 5. Guided backend setup

<img src="docs/images/panel-setup.png" alt="Sidecarchy first-run notice showing the backend install command and action buttons" width="380">

_If `opendisplay-hypr` is missing or outdated, the panel displays the exact package build command with `Copy command`, `Re-check`, and `Open logs`._

- [See it in action](#see-it-in-action)
  - [1. Bar widget](#1-bar-widget)
  - [2. Discover and connect an iPad](#2-discover-and-connect-an-ipad)
  - [3. Live streaming telemetry](#3-live-streaming-telemetry)
  - [4. Per-iPad display settings](#4-per-ipad-display-settings)
  - [5. Guided backend setup](#5-guided-backend-setup)
- [How it works](#how-it-works)
- [Install](#install)
  - [1. Install the iPad receiver app](#1-install-the-ipad-receiver-app)
  - [2. Add and enable the Omarchy plugin](#2-add-and-enable-the-omarchy-plugin)
  - [3. Install Arch/Omarchy dependencies and build the native backend](#3-install-archomarchy-dependencies-and-build-the-native-backend)
  - [Removal](#removal)
- [Usage](#usage)
  - [From the Omarchy bar and keyboard](#from-the-omarchy-bar-and-keyboard)
  - [Standalone CLI](#standalone-cli)
- [Configuration](#configuration)
- [Security and transport model](#security-and-transport-model)
- [Development](#development)
- [Documentation](#documentation)
- [License](#license)

## How it works

```mermaid
flowchart LR
    Widget["BarWidget.qml\n(Omarchy bar & panel)"] <-->|"QML service API"| Service["Service.qml\n(controller)"]
    Service <-->|"NDJSON over 0600\nUnix socket + 30s lease"| Backend["opendisplay-hypr\n(systemd-run --user)"]
    Backend <-->|"hyprctl headless output\n+ workspace restore"| Hypr["Hyprland"]
    Hypr -->|"ext-image-copy-capture\n(udmabuf DMA-BUF / SHM)"| Backend
    Backend -->|"zwlr_virtual_pointer"| Hypr
    Backend <-->|"H.264 + touch\nUSB-C usbmuxd or TLS 1.3 mTLS Wi-Fi"| iPad["iPad\n(Sidecarchy / OpenDisplay)"]
```

_Sidecarchy runs the heavy capture and H.264 encoder outside `omarchy-shell` in a transient user unit (`sidecarchy-session`), so shell reloads keep your iPad stream alive and shell shutdowns cleanly tear down the virtual monitor after a 30-second lease._

## Install

### 1. Install the iPad receiver app

- **USB-C + Encrypted Wi-Fi (recommended):** Install the companion MIT-licensed [**Sidecarchy** iPad receiver](https://github.com/shuv1337/sidecarchy-ipad).
- **USB-C only:** The free unmodified **OpenDisplay** iPad app also works over wired USB-C.

### 2. Add and enable the Omarchy plugin

```sh
omarchy plugin add https://github.com/shuv1337/sidecarchy
omarchy plugin enable dev.shuv.sidecarchy
omarchy bar put dev.shuv.sidecarchy --section right
```

### 3. Install Arch/Omarchy dependencies and build the native backend

Install the runtime packages:

```sh
sudo pacman -S --needed hyprland ffmpeg nvidia-utils usbmuxd libimobiledevice systemd wayland-utils
```

Core packages are `hyprland`, `ffmpeg`, `usbmuxd`, and `systemd`. `nvidia-utils` enables NVENC hardware encoding on NVIDIA GPUs (MacBooks and non-NVIDIA systems use software `x264` automatically), `libimobiledevice` provides `idevicepair`, and `wayland-utils` provides `wayland-info`.

> **Note:** Arch's `usbmuxd.service` is static and starts automatically via udev when you plug in an Apple device. Do not run `systemctl enable usbmuxd`.

Build and install `opendisplay-hypr` directly from the verified local plugin checkout (no remote tag re-fetch):

```sh
cd ~/.config/omarchy/plugins/dev.shuv.sidecarchy/packaging/arch && makepkg -Csic
```

If an older `opendisplay-hypr-git` package is installed, answer `y` when `pacman` asks to replace it.

If `usbmuxd` refuses the iPad app port on first use, trust the computer on the iPad and pair once:

```sh
idevicepair pair
```

When upgrading an existing install, update the plugin and rebuild from the updated local checkout:

```sh
omarchy plugin update dev.shuv.sidecarchy && cd ~/.config/omarchy/plugins/dev.shuv.sidecarchy/packaging/arch && makepkg -Csic
```

### Removal

```sh
omarchy plugin disable dev.shuv.sidecarchy
omarchy plugin remove dev.shuv.sidecarchy
sudo pacman -Rns opendisplay-hypr
```

Disabling or removing the plugin mid-stream drops the control socket cleanly; the backend's 30-second lease removes the virtual Hyprland output on exit.

## Usage

### From the Omarchy bar and keyboard

1. **USB-C:** Plug your iPad into your MacBook or PC over USB-C and open **Sidecarchy** or **OpenDisplay** on the iPad.
   **Encrypted Wi-Fi:** Open the Sidecarchy panel, click **Pair iPad (Wi-Fi)** to display a one-time QR code (or click **Copy Pairing URI**, stored via `wl-copy --sensitive`), and scan or paste it in the **Sidecarchy** iPad app.
2. Left-click the Sidecarchy icon in the Omarchy bar (or summon it with IPC/keybind).
3. Select your iPad (USB or paired Wi-Fi) and toggle streaming on — or **right-click** the bar icon to quick-toggle streaming with your last-used iPad.

Default frame rate is a conservative `30` fps. With `v0.2.0`'s `/dev/udmabuf` DMA-BUF capture (`~58.8 FPS` at native `2732×2048`), request-start frame pacing, and zero-copy multi-threaded RGBX-to-NV12 conversion, select `45` or `60` fps under **Settings** on machines with encoder headroom for smooth cursor motion.

Summon the panel or control sessions from a terminal or Hyprland keybind:

```sh
omarchy-shell shell toggle dev.shuv.sidecarchy
omarchy-shell dev.shuv.sidecarchy toggle
omarchy-shell dev.shuv.sidecarchy connect
omarchy-shell dev.shuv.sidecarchy disconnect
omarchy-shell dev.shuv.sidecarchy status
omarchy-shell dev.shuv.sidecarchy rescan
```

Optional Hyprland Lua keybind snippet (`SUPER + CTRL + D` is reserved by Omarchy's built-in Display panel):

```lua
o.bind("SUPER + ALT + D", "Sidecarchy", "omarchy-shell shell toggle dev.shuv.sidecarchy")
```

### Standalone CLI

You can also run `opendisplay-hypr` directly without the bar plugin:

```sh
opendisplay-hypr --help
opendisplay-hypr --capabilities --json
opendisplay-hypr --list --json --wifi-mtls
```

Verified `--capabilities --json` output on `v0.2.0`:

```json
{"backend_version":"0.2.0","features":["usb","wifi-mtls"],"pid":2305638,"proto":2,"type":"hello"}
```

Common standalone commands:

| Command | Purpose |
|---|---|
| `opendisplay-hypr` | Start a wired USB-C session directly from a terminal |
| `opendisplay-hypr --list --json --wifi-mtls` | List USB-attached and paired encrypted Wi-Fi iPads as JSON |
| `opendisplay-hypr pair --qr --json` | Start an ephemeral mTLS Wi-Fi QR pairing flow |
| `opendisplay-hypr pair --list --json` / `pair --revoke <id> --json` | Inspect or revoke paired Wi-Fi receivers (stopping any active revoked stream) |
| `opendisplay-hypr --dry-output 2732x2048@2` | Test Hyprland headless output creation without an iPad |
| `opendisplay-hypr --capture-dump /tmp/frame.png` | Capture one Wayland frame to PNG and exit |
| `opendisplay-hypr --capture-bench` | Run a 10-second capture and BGRA-to-NV12 benchmark |
| `opendisplay-hypr ctl status` / `ctl stop` | Query or gracefully stop a running controlled session |

## Configuration

| Location / Variable | Default | Purpose |
|---|---|---|
| `~/.config/omarchy/shell.json` (`dev.shuv.sidecarchy`) | Managed by panel | Saved iPad selection, per-iPad settings (`position`, `scale`, `encoder`, `fps`, `bitrate`, `showCursor`), and optional absolute `backendPath` override for local dev builds |
| `~/.config/opendisplay-hypr/devices.toml` | Auto-created | Per-device display placement remembered by the backend |
| `$XDG_STATE_HOME/opendisplay-hypr/managed-outputs.toml` | Auto-created | Ledger of Sidecarchy-created headless outputs (generic `HEADLESS-*` outputs are never swept) |
| `$XDG_RUNTIME_DIR/sidecarchy/` | `0700` dir | Owner-only `control.sock` (`0600`), session `lock`, and `controller.json` marker |
| `RUST_LOG` | `info` | Set `RUST_LOG=opendisplay_hypr=debug` for protocol, capture, encoder, and `PHONE-STATS` logs |

## Security and transport model

- **USB-C + encrypted TLS 1.3 mTLS Wi-Fi (`v0.2.0`):** Wired USB-C remains the default transport. Opt-in Wi-Fi requires explicit QR pairing, pins both peers' leaf SPKI fingerprints under TLS 1.3 mTLS (`ALPN=sidecarchy-od/3`), disables session resumption, and never falls back to unencrypted Wi-Fi or switches transports on reconnect.
- **Fail-closed revocation & bounded receiver queues:** Revoking a paired iPad requires confirmed `bye` shutdown over the control socket (reporting `stopped_active: false` if unconfirmed). Receiver-driven input queues and unknown message-type diagnostic sets are strictly bounded in memory.
- **Local-checkout packaging:** `packaging/arch/PKGBUILD` uses `source=()` and builds directly from the verified local checkout (`--locked`) rather than fetching a mutable remote git tag.
- **No root helpers:** Both the Omarchy plugin and `opendisplay-hypr` run strictly as your session user. `sudo` is used only in `pacman` package install and removal commands.
- **Owner-only local IPC:** The plugin communicates with `sidecarchy-session` over `$XDG_RUNTIME_DIR/sidecarchy/control.sock` (`0700` dir, `0600` socket), verifies `hello.pid` against systemd's `MainPID`, and gates encrypted Wi-Fi on both `--capabilities --json` and live `hello` reporting `proto: 2` + `"wifi-mtls"` (rejecting legacy `"wifi"`).

See [docs/security-audit.md](docs/security-audit.md) for static audit observations.

## Development

Run the full verification suite locally (keep `TMPDIR=/tmp` so Unix socket test paths stay within `SUN_LEN`):

```sh
omarchy plugin validate .
node --test tests/plugin/model.test.cjs tests/plugin/static.test.cjs
cargo fmt --check
cargo build --release --locked
TMPDIR=/tmp cargo test --locked
```

Additional plugin and visual test harnesses (require Quickshell and Omarchy installed):

```sh
./tests/plugin/run_ui.sh
./tests/plugin/run.sh
./tests/plugin/render_preview.sh
```

`tests/plugin/render_preview.sh` accepts an optional state (`streaming`, `idle`, `settings`, `missing`) and output path to regenerate `preview.png` or `docs/images/panel-*.png` deterministically under Omarchy's Tokyo Night palette with `JetBrainsMono Nerd Font`.

## Documentation

| Document | Audience | Contents |
|---|---|---|
| [User guide](docs/usability.md) | End users | MacBook + iPad setup, task walkthroughs, settings, keyboard navigation, and troubleshooting |
| [Implementation guide](docs/implementation.md) | Contributors | Architecture, repo map, control lifecycle, design decisions, and known limits |
| [Control protocol](docs/CONTROL-PROTOCOL.md) | Integrators | NDJSON wire format (`proto 2`), lease semantics, one-shot JSON commands, and exit codes |
| [Design contract](DESIGN.md) | UI contributors | Omarchy Quattro theme tokens, component mapping, layout rules, and non-colour state cues |
| [Validation record](docs/VALIDATION.md) | Maintainers | Hardware and automated test history across x86_64 and ARM64 |
| [Security audit](docs/security-audit.md) | Reviewers | Observed static security checks on repository files and workflows |
| [Changelog](CHANGELOG.md) | Everyone | Release history by version |

## License

[GPL-3.0-only](./LICENSE)
