# Sidecarchy

Sidecarchy is an Omarchy plugin in development for using an iPad as a second
display. The native sender is available now as `opendisplay-hypr`; the Omarchy
bar widget, panel, and controller are not shipped yet.

`opendisplay-hypr` turns an iPad running the unmodified OpenDisplay iOS app
into an extended Hyprland display. It talks OpenDisplay protocol v3 directly,
creates a Hyprland headless output, captures it over Wayland without a portal,
encodes H.264, and forwards touch input through a Wayland virtual pointer.

Physical iPad testing was done on Arch Linux with Hyprland 0.56.2, FFmpeg 9,
and an NVIDIA RTX 5080. See the [validation record](docs/VALIDATION.md) for
Hyprland 0.57.2 and ARM64 test status. The default frame
rate is conservatively capped at 30 fps until the capture and conversion bench
shows at least 55 fps with compositor headroom.

## Prerequisites

```sh
sudo pacman -S --needed hyprland ffmpeg nvidia-utils usbmuxd wayland-utils avahi
```

Arch's `usbmuxd.service` is static and is started by udev when an Apple device
is attached; do not try to enable it.

On non-NVIDIA systems use `--encoder x264`. `--encoder vaapi` is reserved for a
future hardware-frame upload path and currently fails closed rather than
silently selecting a broken encoder. Pairing is needed only if usbmuxd refuses
the app port:

```sh
idevicepair pair
```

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
cargo test
cd packaging/arch && makepkg -Csi
```

The `-git` package fetches the Sidecarchy source repository and needs access to it.

## Omarchy plugin

The planned plugin ID is `dev.shuv.sidecarchy`. The next step is the Quickshell
controller and its headless IPC tests, followed by the bar widget and panel.
See the [plugin spec](.scratch/sidecarchy/spec.md) and
[backend control protocol](docs/CONTROL-PROTOCOL.md).

Licensed under GPL-3.0-only.
