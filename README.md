# Sidecarchy

> Use an iPad as an extended external display on Omarchy and Hyprland, like Apple Sidecar.

**TL;DR:** Sidecarchy brings Apple Sidecar to Omarchy Linux so you can use an iPad as an extended external monitor with a MacBook (or any Hyprland PC) over USB-C, with H.264 video, touch, and Apple Pencil input. Install the native `opendisplay-hypr` backend from `packaging/arch/PKGBUILD`, then run `omarchy plugin add https://github.com/shuv1337/sidecarchy`.

<!-- wtfm:revision -->
> Documents **v0.1.2** (`fa854ca+dirty`) · Doc revision **1** · Updated 2026-12-04
> Latest change: Explain Apple Sidecar for Omarchy and add multi-state UI screenshots
<!-- /wtfm:revision -->

[![CI](https://github.com/shuv1337/sidecarchy/actions/workflows/ci.yml/badge.svg)](https://github.com/shuv1337/sidecarchy/actions/workflows/ci.yml) [![Release](https://img.shields.io/github/v/release/shuv1337/sidecarchy)](https://github.com/shuv1337/sidecarchy/releases/tag/v0.1.2) [![License: GPL-3.0-only](https://img.shields.io/badge/license-GPL--3.0--only-blue.svg)](./LICENSE) [![Omarchy Marketplace](https://img.shields.io/badge/Omarchy-Marketplace-82aaff)](https://omarchyplugins.com/plugin.html?id=dev.shuv.sidecarchy)

Sidecarchy combines an Omarchy Quattro bar plugin (`dev.shuv.sidecarchy`) with a native Rust backend (`opendisplay-hypr`). It creates a real Hyprland headless display, captures frames directly over Wayland without a portal picker, encodes H.264 with NVENC or `x264`, streams over USB-C to the free [OpenDisplay](https://apps.apple.com/search?term=OpenDisplay) iPad app, and maps touch and Apple Pencil input back into Hyprland through a Wayland virtual pointer.

**Transport note:** `v0.1.2` runs over **wired USB-C only**. Unencrypted Wi-Fi streaming and automatic Wi-Fi fallback were removed so display pixels and touch input never travel over a LAN in cleartext; authenticated, encrypted Wi-Fi is tracked separately in [#6](https://github.com/shuv1337/sidecarchy/issues/6).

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
  - [1. Install OpenDisplay on your iPad](#1-install-opendisplay-on-your-ipad)
  - [2. Install Arch/Omarchy dependencies and the native backend](#2-install-archomarchy-dependencies-and-the-native-backend)
  - [3. Add and enable the Omarchy plugin](#3-add-and-enable-the-omarchy-plugin)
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
    Hypr -->|"ext-image-copy-capture\n(no portal)"| Backend
    Backend -->|"zwlr_virtual_pointer"| Hypr
    Backend <-->|"H.264 + touch\nover usbmuxd USB-C"| iPad["iPad\n(OpenDisplay app)"]
```

_Sidecarchy runs the heavy capture and H.264 encoder outside `omarchy-shell` in a transient user unit (`sidecarchy-session`), so shell reloads keep your iPad stream alive and shell shutdowns cleanly tear down the virtual monitor after a 30-second lease._

## Install

### 1. Install OpenDisplay on your iPad

Install the free unmodified **OpenDisplay** app on your iPad and open it before connecting.

### 2. Install Arch/Omarchy dependencies and the native backend

Install the runtime packages:

```sh
sudo pacman -S --needed hyprland ffmpeg nvidia-utils usbmuxd libimobiledevice systemd wayland-utils
```

Core packages are `hyprland`, `ffmpeg`, `usbmuxd`, and `systemd`. `nvidia-utils` enables NVENC hardware encoding on NVIDIA GPUs (MacBooks and non-NVIDIA systems use software `x264` automatically), `libimobiledevice` provides `idevicepair`, and `wayland-utils` provides `wayland-info`.

> **Note:** Arch's `usbmuxd.service` is static and starts automatically via udev when you plug in an Apple device. Do not run `systemctl enable usbmuxd`.

Build and install the pinned `v0.1.2` backend package:

```sh
git clone --branch v0.1.2 --depth 1 https://github.com/shuv1337/sidecarchy && cd sidecarchy/packaging/arch && makepkg -Csi
```

If an older `opendisplay-hypr-git` package is installed, answer `y` when `pacman` asks to replace it.

If `usbmuxd` refuses the iPad app port on first use, trust the computer on the iPad and pair once:

```sh
idevicepair pair
```

### 3. Add and enable the Omarchy plugin

```sh
omarchy plugin add https://github.com/shuv1337/sidecarchy
omarchy plugin enable dev.shuv.sidecarchy
omarchy bar put dev.shuv.sidecarchy --section right
```

When upgrading an existing install, rebuild `opendisplay-hypr` with `makepkg -Csi` first, then run:

```sh
omarchy plugin update dev.shuv.sidecarchy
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

1. Plug your iPad into your MacBook or PC over USB-C and open **OpenDisplay** on the iPad.
2. Left-click the Sidecarchy icon in the Omarchy bar (or summon it with IPC/keybind).
3. Select your iPad and toggle streaming on — or **right-click** the bar icon to quick-toggle streaming with your last-used iPad.

Default frame rate is a conservative `30` fps. On machines with encoder headroom (such as Apple Silicon MacBooks running Omarchy or NVIDIA desktops), select `45` or `60` fps under **Settings** for smoother cursor motion.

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
opendisplay-hypr --list --json --usb-only
```

Verified `--capabilities --json` output on `v0.1.2`:

```json
{"backend_version":"0.1.2","features":["usb"],"pid":2305638,"proto":1,"type":"hello"}
```

Common standalone commands:

| Command | Purpose |
|---|---|
| `opendisplay-hypr` | Start a wired USB-C session directly from a terminal |
| `opendisplay-hypr --list --json --usb-only` | List USB-attached iPads as JSON |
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

- **USB-C only in `v0.1.2`:** Wi-Fi discovery (`mDNS`), Wi-Fi sessions, and automatic Wi-Fi fallback are disabled until authenticated, encrypted Wi-Fi lands ([#6](https://github.com/shuv1337/sidecarchy/issues/6)).
- **No root helpers:** Both the Omarchy plugin and `opendisplay-hypr` run strictly as your session user. `sudo` is used only in `pacman` package install and removal commands.
- **Owner-only local IPC:** The plugin communicates with `sidecarchy-session` over `$XDG_RUNTIME_DIR/sidecarchy/control.sock` (`0700` dir, `0600` socket), verifies `hello.pid` against systemd's `MainPID`, and passes `--usb-only` on every scan and launch so older Wi-Fi-capable binaries fail closed.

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
| [Control protocol](docs/CONTROL-PROTOCOL.md) | Integrators | NDJSON wire format (`proto 1`), lease semantics, one-shot JSON commands, and exit codes |
| [Design contract](DESIGN.md) | UI contributors | Omarchy Quattro theme tokens, component mapping, layout rules, and non-colour state cues |
| [Validation record](docs/VALIDATION.md) | Maintainers | Hardware and automated test history across x86_64 and ARM64 |
| [Security audit](docs/security-audit.md) | Reviewers | Observed static security checks on repository files and workflows |
| [Changelog](CHANGELOG.md) | Everyone | Release history by version |

## License

[GPL-3.0-only](./LICENSE)
