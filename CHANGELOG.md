# Changelog

All notable changes to this project are listed here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.2.3] - 2026-12-20

### Fixed

- When the iPad connection drops, Sidecarchy releases any held mouse button and discards queued touch and Apple Pencil input so it cannot carry over when the iPad reconnects. ([#24](https://github.com/shuv1337/sidecarchy/pull/24))

## [0.2.2] - 2026-12-12

### Fixed

- A dropped touch release or Pencil up no longer leaves the mouse button held when either input queue fills up.

## [0.2.1] - 2026-12-12

### Fixed

- **Display position:** `Left`, `Right`, `Above` and `Below` now place the iPad on the chosen side when the primary monitor uses Hyprland's `auto` position (the Omarchy laptop default). With start or center alignment, relative placements use Hyprland's `auto-*` keywords instead of fixed coordinates, which had pushed the laptop display to the far side of the iPad. End alignment and manual `X,Y` positions still send fixed coordinates.
- Restarting Omarchy Shell during an upgrade no longer renews a rejected legacy session’s 30-second lease.

## [0.2.0] - 2026-12-07

### Added

- **Encrypted Wi-Fi (mTLS):** Mutually authenticated TLS 1.3 Wi-Fi streaming (`ALPN=sidecarchy-od/3`, control `proto: 2`, `features: ["usb", "wifi-mtls"]`), QR pairing with `Copy Pairing URI` (`wl-copy --sensitive`), Bonjour `_sidecarchy._tcp` discovery, manual/Tailscale host overrides, and live receiver revocation.
- **Companion iPad app support:** Full wired USB-C and encrypted Wi-Fi compatibility with the MIT-licensed companion [Sidecarchy](https://github.com/shuv1337/sidecarchy-ipad) iPad receiver, while keeping wired USB-C compatibility with OpenDisplay.
- **Low-latency capture and encode pipeline:** `/dev/udmabuf` DMA-BUF capture (`~58.8 FPS` at native `2732×2048`), request-start frame pacing, zero-copy multi-threaded RGBX-to-NV12 conversion, and low-latency `libx264` tuning.

### Fixed

- **Security hardening (`omacom/omarchy-plugin-marketplace#16852`):**
  - Fail closed in `stop_revoked` when the control socket closes before reporting active `state` or confirming revoked session shutdown with `bye`.
  - Bound receiver-driven input queues (`Runtime` bounded input/lifecycle channels and bounded `VirtualPointer` queue preserving `reconfigure` and `release_all` delivery) and cap unknown receiver message-type diagnostic sets at 64 entries.
  - Build `packaging/arch/PKGBUILD` strictly from the verified local checkout (`source=()`) and point `Service.qml` / docs install and upgrade commands at the local plugin checkout instead of a mutable remote git tag.

## [0.1.2] - 2026-12-02

### Changed

- Clear a legacy marker only when it belongs to the rejected unit (`70697ae`)
- Require --usb-only on scan and launch; reject malformed live hellos (`e6bac08`)
- Enforce USB-only Sidecarchy upgrades (`569832f`)
- Verify USB-only capabilities and discovery at the process boundary (`d0e88e6`)
- Keep Sidecarchy sessions on wired USB (`6e498a9`)

## [0.1.1] - 2026-12-01

### Added

- **plugin:** Offer opt-in 45 and 60 fps settings (`34f1b84`)

### Fixed

- **plugin:** Fit streaming and notice text at the shipped width (`7043d17`)
- **plugin:** Wrap text at word boundaries and render a neutral preview (`f88c50a`)

## [0.1.0] - 2026-11-28

### Added

- **plugin:** Harden subprocess/marker/socket I/O, host text, right-click toggle, and marketplace assets (`19734dc`)
- Add Sidecarchy bar widget, panel UI, static checks, CI, and docs (`3c2bd88`)
- Add the Sidecarchy service and headless controller tests (`495d980`)
- Add Controlled mode to the backend (`ca07be3`)
- Implement native Hyprland sender (`41aead9`)

### Fixed

- **encode:** Check sws_scale return rows against destination height (`e1a2b1d`)
- **test:** Trigger rescan and guard null scan in split-listing seam3 test (`c5381e2`)
- Address cross-family review findings (swscale padding, ASCII CLI JSON, 800ms layer timeout, PKGBUILD tag) (`11dc01e`)
- Preserve split UTF-8 across socket reads and avoid 1 Hz scroll snap-back (`70e0412`)
- Address Sidecarchy controller review findings (`8e609c1`)
- Address Slice 2 review findings (B1-B5, UI polish, and UI tests) (`62953ed`)
- Support Hyprland 0.57 workspace and monitor IPC (`634e31c`)
- Make the session frame reader cancellation-safe (`da14dce`)
