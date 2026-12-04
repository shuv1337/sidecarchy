# Sidecarchy User Guide

**TL;DR:** Connect an iPad running the free OpenDisplay app to your MacBook (or any Hyprland PC) running Omarchy over USB-C, click the Sidecarchy icon in the top bar, and use the iPad as an extended display with touch and Apple Pencil input.

<!-- wtfm:revision -->
> Documents **v0.1.2** (`fa854ca+dirty`) · Doc revision **1** · Updated 2026-12-04
> Latest change: Add end-user iPad setup, workflow, and troubleshooting guide
<!-- /wtfm:revision -->

## What you can do

- Extend your Hyprland desktop onto an iPad over USB-C without a Wayland screen-share portal picker.
- Position the iPad to the left, right, above, or below your laptop screen and pick `1×` or `2×` scaling.
- Tap, drag, scroll, and draw with Apple Pencil directly on the iPad screen.
- Switch between `15`, `24`, `30`, `45`, and `60` fps and `8`, `12`, or `18` Mbps per iPad.
- Lock or rotate your iPad mid-session; Sidecarchy parks and restores your Hyprland workspaces automatically.
- Toggle streaming in one click from the Omarchy bar (right-click) or via a Hyprland keybind.

## Before you start

- **Host computer:** Arch Linux / Omarchy running Hyprland (tested on x86_64 with NVIDIA NVENC and on Apple Silicon MacBooks running ARM64 Omarchy with `x264`).
- **iPad:** Any iPad running the free unmodified **OpenDisplay** app from the App Store.
- **Cable:** A USB-C (or USB-C to Lightning) data cable.
  - Wired USB-C is the only supported transport in `v0.1.2`. Unencrypted Wi-Fi was removed for security; encrypted Wi-Fi is tracked in [#6](https://github.com/shuv1337/sidecarchy/issues/6).
- **Packages:** `hyprland`, `ffmpeg`, `usbmuxd`, `systemd`, plus optional `nvidia-utils` (NVENC), `libimobiledevice` (`idevicepair`), and `wayland-utils` (`wayland-info`).

## Getting started

1. Install OpenDisplay on your iPad and launch it.
2. Install the runtime packages on Omarchy:

   ```sh
   sudo pacman -S --needed hyprland ffmpeg nvidia-utils usbmuxd libimobiledevice systemd wayland-utils
   ```

3. Build and install the `v0.1.2` native backend:

   ```sh
   git clone --branch v0.1.2 --depth 1 https://github.com/shuv1337/sidecarchy && cd sidecarchy/packaging/arch && makepkg -Csi
   ```

4. Add, enable, and place the plugin on your Omarchy bar:

   ```sh
   omarchy plugin add https://github.com/shuv1337/sidecarchy
   omarchy plugin enable dev.shuv.sidecarchy
   omarchy bar put dev.shuv.sidecarchy --section right
   ```

5. Plug your iPad in over USB-C, unlock it, and tap **Trust** if iOS prompts you.
6. Left-click the Sidecarchy icon in the Omarchy bar, choose your iPad, and click **Connect**.

**Expected result:** Hyprland creates a new monitor next to your existing display, and your desktop appears on the iPad.

## Screens and flows

```mermaid
flowchart LR
    Plug["1. Plug iPad via USB-C\n& open OpenDisplay"] --> Open["2. Click Sidecarchy\nbar icon"]
    Open --> Pick["3. Select iPad\n& click Connect"]
    Pick --> Stream["4. Extended Hyprland\nmonitor active"]
    Stream --> Stop["5. Right-click icon\nor toggle off to stop"]
```

_Everyday flow from plugging in the cable to cleanly removing the virtual monitor._

### Bar icon

![Sidecarchy icon in the Omarchy top bar](images/bar-widget.png)

- **Left-click:** Opens or closes the Sidecarchy panel.
- **Right-click:** Starts or stops streaming immediately with your selected iPad (opens the panel if no iPad is selected yet).

### Choosing an iPad and starting a session

<img src="images/panel-idle.png" alt="Sidecarchy panel showing discovered USB iPads" width="380">

1. Open the panel to scan for USB-connected iPads automatically.
2. Click **Select** on a new iPad, or click **Connect** (or flip the top-right switch) on the highlighted `Last used` iPad.
3. Click **Rescan** if you plugged the cable in after opening the panel.

### Monitoring a live session

<img src="images/panel-streaming.png" alt="Sidecarchy panel actively streaming to an iPad Pro" width="380">

- **State & Receiver:** Confirms `Streaming` and shows `Verified` once the iPad's install ID matches your selection (or `Unverified` if the receiver did not report an install ID).
- **Output:** Shows the Hyprland virtual output name, pixel mode, scale, and logical coordinates.
- **Encoder:** Shows the active encoder (`nvenc` or `x264`), target fps, delivered fps reported by the iPad, and bitrate.
- **Open logs:** Opens a terminal following `journalctl --user -u sidecarchy-session -f`.

### Adjusting display settings

<img src="images/panel-settings.png" alt="Sidecarchy expanded settings for an iPad" width="380">

1. Click **Settings · `<iPad>`** at the bottom of the panel to expand per-device options.
2. Pick **Position** (`Auto`, `Right`, `Left`, `Above`, `Below`), **Scale** (`Auto`, `1×`, `2×`), **Encoder** (`Auto`, `NVENC`, `x264`), **Frame rate** (`15`, `24`, `30`, `45`, `60`), **Bitrate** (`Auto`, `8`, `12`, `18` Mbps), and **Show cursor**.
3. Settings apply on the next connection and are saved per iPad in `~/.config/omarchy/shell.json`.

### First-run backend notice

<img src="images/panel-setup.png" alt="Sidecarchy notice when opendisplay-hypr is not installed" width="380">

- If `opendisplay-hypr` is missing or older than `0.1.2`, the panel disables Connect and shows the exact build command with **Copy command**, **Re-check**, and **Open logs**.

## Task guides

### Quick-toggle with a Hyprland keybind

1. Add this binding to your Hyprland Lua config (`SUPER + CTRL + D` is reserved by Omarchy's Display panel):

   ```lua
   o.bind("SUPER + ALT + D", "Sidecarchy", "omarchy-shell shell toggle dev.shuv.sidecarchy")
   ```

2. Reload Hyprland config.
3. Press `SUPER + ALT + D` to open or close the Sidecarchy panel on the focused monitor.

### Upgrade from an earlier Wi-Fi version (`0.1.1` or older)

1. Build and install `opendisplay-hypr` `v0.1.2` via `makepkg -Csi` first.
2. Run `omarchy plugin update dev.shuv.sidecarchy`.
3. If you had a saved Wi-Fi selection, Sidecarchy shows a **Wi-Fi streaming is off** notice. Plug your iPad in over USB-C and select it explicitly; if its install ID matches, your previous position/scale/FPS settings carry over automatically.

## Common problems

| Symptom | Cause | Fix |
|---|---|---|
| Panel shows **Backend not installed** | `opendisplay-hypr` is not in `PATH` | Click **Copy command**, build `packaging/arch/PKGBUILD`, then click **Re-check** |
| USB result `3` / connection refused | OpenDisplay iOS app is not open, or iPad is not paired with `usbmuxd` | Open OpenDisplay on the iPad, unlock the screen, and run `idevicepair pair` if still refused |
| `usbmuxd` socket missing | `usbmuxd` is not installed or no Apple device is plugged in | Install `usbmuxd` and replug the USB-C cable (`usbmuxd.service` starts automatically via udev) |
| Wrong monitor position after `hyprctl reload` | Catch-all `hl.monitor` rule claimed the output | Sidecarchy reapplies its named runtime rule automatically on `configreloaded`; check logs with `Open logs` |
| Stale virtual display left after a crash | Backend process died before cleanup | Open the panel and click **Recover**, or run `opendisplay-hypr --recover --json` (only Sidecarchy-managed outputs are touched) |
| `vaapi` encoder fails | VA-API hardware-frame upload is not implemented yet | Leave **Encoder** on `Auto` (uses NVENC on NVIDIA, `x264` elsewhere) or choose `x264` |

## Accessibility and compatibility

- **Keyboard navigation:** Full arrow-key navigation, `Enter` to activate, `Esc` to close (via Omarchy's `KeyboardPanel`).
- **Reduced motion & theme:** Follows Omarchy's live theme tokens, `prefers-reduced-motion`, and right-to-left (`LayoutMirroring`) layouts. Every session state uses both an icon/glyph and text, never color alone.
- **Platforms:** Arch Linux / Omarchy with Hyprland (`ext-image-copy-capture-v1` or `wlr-screencopy-unstable-v1` + `zwlr_virtual_pointer_manager_v1`), tested on x86_64 and ARM64 (Apple Silicon MacBooks running Omarchy).

## Where to get help

Open an issue at [github.com/shuv1337/sidecarchy/issues](https://github.com/shuv1337/sidecarchy/issues) and attach logs from `journalctl --user -u sidecarchy-session` (or run with `RUST_LOG=opendisplay_hypr=debug`).
