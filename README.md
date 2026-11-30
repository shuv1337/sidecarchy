# Sidecarchy

Sidecarchy is an Omarchy plugin (`dev.shuv.sidecarchy`) and native Hyprland
sender (`opendisplay-hypr`) for using an iPad as an extended display.

<img src="preview.png" alt="Sidecarchy panel streaming to an iPad Pro over Wi-Fi" width="380">

`opendisplay-hypr` turns an iPad running the unmodified OpenDisplay iOS app
into an extended Hyprland display. It talks OpenDisplay protocol v3 directly,
creates a Hyprland headless output, captures it over Wayland without a portal,
encodes H.264, and forwards touch input through a Wayland virtual pointer.

Physical iPad streaming passed over Wi-Fi and USB on Arch Linux with
Hyprland 0.56.2, FFmpeg 9, and an NVIDIA RTX 5080. An earlier revision
also built and captured on ARM64 with Hyprland 0.57.2. See the
[validation record](docs/VALIDATION.md) for test coverage. The default frame
rate stays at a conservative 30 fps until the capture and conversion bench
shows at least 55 fps with compositor headroom. 45 and 60 fps are opt-in in the
plugin settings for machines with encoder headroom; they smooth the embedded
cursor noticeably.

## Prerequisites

```sh
sudo pacman -S --needed hyprland ffmpeg nvidia-utils usbmuxd libimobiledevice systemd wayland-utils avahi
```

Core runtime dependencies are `hyprland`, `ffmpeg`, `usbmuxd`, and `systemd`
(`systemd-run --user` / `systemctl --user`); `nvidia-utils` enables NVENC
hardware encoding, `libimobiledevice` provides `idevicepair`, `avahi` provides
mDNS discovery fallback, and `wayland-utils` provides `wayland-info`.

Arch's `usbmuxd.service` is static and is started by udev when an Apple device
is attached; do not try to enable it.

On non-NVIDIA systems use `--encoder x264`. `--encoder vaapi` is reserved for a
future hardware-frame upload path and currently fails closed rather than
silently selecting a broken encoder. Pairing is needed only if usbmuxd refuses
the app port:

```sh
idevicepair pair
```

### Network & Security Model

- **Wi-Fi (`TCP:9000`) is cleartext:** OpenDisplay protocol v3 does not encrypt
  video frames or touch/control events on the network. Use Wi-Fi only on trusted
  private LANs, and prefer **USB-C (`--transport usb` / `usbmuxd`)** on shared
  or untrusted networks.
- **No privilege elevation; owner-only local IPC:** The plugin and backend run
  as the session user. The `0700` directory at `$XDG_RUNTIME_DIR/sidecarchy`
  and `0600` control socket restrict socket access to the owner. The controller
  also checks that the PID reported in the backend's `hello` matches the
  systemd user unit's `MainPID`.

## Use

Start OpenDisplay on the iPad, then run:

```sh
opendisplay-hypr --transport auto
```

Useful diagnostics:

```sh
opendisplay-hypr --list
opendisplay-hypr --host 192.0.2.10
opendisplay-hypr --transport usb
opendisplay-hypr --dry-output 2732x2048@2
opendisplay-hypr --capture-dump /tmp/frame.png
opendisplay-hypr --capture-bench
opendisplay-hypr --source testpattern --host 127.0.0.1
cargo run --example fake_receiver -- --play
```

Run `opendisplay-hypr --help` for all options. The sender places a new display
to the right of the rightmost monitor by default and remembers per-device
positions in `~/.config/opendisplay-hypr/devices.toml`.

`--capture-bench` moves the compositor's shared cursor to generate damage and
measures capture plus the production RGB-to-NV12 conversion for ten seconds.

## Troubleshooting

- A stuck output is removed on normal shutdown. On the next start, only output
  names recorded in `$XDG_STATE_HOME/opendisplay-hypr/managed-outputs.toml` are
  considered for stale cleanup. Generic `HEADLESS-*` outputs are never swept.
- A catch-all `hl.monitor` rule can claim a new output. The sender installs its
  named runtime rule before creation when Hyprland preserves requested names,
  and immediately reapplies it after `configreloaded`.
- XDG Desktop Portal and PipeWire are not involved. A share picker should never
  appear. Use `wayland-info | grep ext_image_copy_capture` to verify capture
  protocol availability.
- USB result 3 means the device is attached but port 9000 is unavailable. Open
  the iOS app first, then try `idevicepair pair` if it remains refused.
- Set `RUST_LOG=opendisplay_hypr=debug` for protocol, capture, encoder, and
  `PHONE-STATS` diagnostics.

## Build and package

```sh
cargo build --release
TMPDIR=/tmp cargo test
cd packaging/arch && makepkg -Csi
```

`TMPDIR=/tmp` keeps the Unix socket paths in `tests/controlled.rs` short
enough for the platform limit.

The `opendisplay-hypr` package fetches the corresponding Sidecarchy release
tag and needs access to the repository. It replaces `opendisplay-hypr-git`.

## Omarchy plugin

Plugin ID: `dev.shuv.sidecarchy` — targets `opendisplay-hypr` `0.1.1` (control
protocol `1..=1`). Live iPad streaming through the Omarchy panel is still
pending in the [validation record](docs/VALIDATION.md#pending-live-acceptance).

### Install

1. Build and install the native backend package from its release tag:

```sh
git clone --branch v0.1.1 --depth 1 https://github.com/shuv1337/sidecarchy && cd sidecarchy/packaging/arch && makepkg -Csi
```

   If `opendisplay-hypr-git` is installed, type `y` at pacman's prompt to
   remove it; pressing Enter accepts the default (`N`) and aborts installation.

2. Add, enable, and place the Omarchy plugin on the bar:

```sh
omarchy plugin add https://github.com/shuv1337/sidecarchy
omarchy plugin enable dev.shuv.sidecarchy
omarchy bar put dev.shuv.sidecarchy --section right
```

Left-click the bar icon to open the Sidecarchy panel; **right-click** it to
quick-toggle streaming with the active selection.

### Removal

```sh
omarchy plugin disable dev.shuv.sidecarchy
omarchy plugin remove dev.shuv.sidecarchy
```

Disabling or removing the plugin mid-stream drops the control socket without
forcibly killing the backend; the backend's 30 s lease tears down the session
and virtual output cleanly. To remove the backend package as well:

```sh
sudo pacman -Rns opendisplay-hypr
```

On older installs, use `sudo pacman -Rns opendisplay-hypr-git` instead.

### Development backend override

To test against an uninstalled build of `opendisplay-hypr`, set `backendPath` to
an absolute binary path (no spaces or shell characters) on the
`dev.shuv.sidecarchy` inline entry in `~/.config/omarchy/shell.json`, e.g.
`"backendPath": "/path/to/target/release/opendisplay-hypr"`. Leave it empty or
unset to resolve `opendisplay-hypr` from `PATH`.

### CLI, IPC, and Hyprland keybind

Panel summon on the focused monitor:

```sh
omarchy-shell shell toggle dev.shuv.sidecarchy
```

Session IPC verbs (registered on the controller service):

```sh
omarchy-shell dev.shuv.sidecarchy toggle
omarchy-shell dev.shuv.sidecarchy connect
omarchy-shell dev.shuv.sidecarchy disconnect
omarchy-shell dev.shuv.sidecarchy status
omarchy-shell dev.shuv.sidecarchy rescan
```

Optional Hyprland Lua keybind snippet (not written automatically;
`SUPER + CTRL + D` is reserved by Omarchy's built-in Display panel):

```lua
o.bind("SUPER + ALT + D", "Sidecarchy", "omarchy-shell shell toggle dev.shuv.sidecarchy")
```

See the [backend control protocol](docs/CONTROL-PROTOCOL.md) for wire details.

Regenerate the screenshot with `tests/plugin/render_preview.sh` on a machine
with Quickshell, Omarchy, and ImageMagick. Install JetBrainsMono Nerd Font
system-wide because the renderer uses a temporary `HOME`. The fixture uses
Omarchy's bundled Tokyo Night palette.

Licensed under GPL-3.0-only.
