# Backend distribution and backend-missing UX

Type: grilling
Status: resolved
Blocked by: 04
Map: ../map.md

## Question

How does a fresh user get the backend, given Omarchy will not build or install it? Options: Arch package (local PKGBUILD now; AUR later, out of scope), documented `cargo build --locked` from a pinned snapshot, or a bundled binary (review-required, ABI-fragile). Decide the v1 path, whether `usbmuxd` stays a hard dependency, whether a `systemd --user` unit (if chosen in supervision) is installed by the package or by a documented command, how the plugin detects "backend missing" or "backend version incompatible" (version handshake?), and exactly what the README must say for marketplace disclosure.

## Answer

Resolved 2026-09-08 (PDT) in one native Plannotator interview round — [grilling/07-round-1.interview.json](../grilling/07-round-1.interview.json) / [07-round-1.result.json](../grilling/07-round-1.result.json). Six recommendations accepted; disclosure narrowed by the user.

1. **Distribution path — Arch package from the repo PKGBUILD.** README documents `git clone … && cd packaging/arch && makepkg -si` (optionally wrapped by `scripts/install-backend.sh` that runs exactly that; no sudo beyond pacman's own prompt). The plugin is added with `omarchy plugin add <repo>`. No bundled binary, no `cargo install --git`, no unit file to install (transient unit, per *Backend supervision model*). AUR publication stays out of scope.
2. **usbmuxd is a hard dependency.** `depends=(hyprland ffmpeg usbmuxd)`; `optdepends`: `nvidia-utils` (NVENC), `libimobiledevice` (pairing diagnostics), `avahi-utils` (mDNS fallback). Arch's `usbmuxd.service` is udev-activated — nothing to enable.
3. **Repo layout — one repo.** `manifest.json`, `BarWidget.qml`, `Panel.qml`, `Service.qml`, `README.md`, `LICENSE`, optional `preview.png` at the root; Rust `src/`, `packaging/`, `docs/`, `scripts/` alongside. `target/` stays gitignored. Backend and plugin version together.
4. **Backend detection.** At Controller load and on every panel open, run `opendisplay-hypr --capabilities --json` as a Controller-owned `Process` with a 5 s timeout. Outcomes: `FailedToStart` or timeout → **backend missing**; non-zero exit or unparseable output → **backend broken**; `proto` outside `[minProto, maxProto]` → **backend incompatible** (has proto X, plugin needs N). Panel shows the condition, the install/upgrade command from the README, and a *Re-check* action; widget shows a muted glyph; Connect disabled. The plugin never attempts installation.
5. **Compatibility contract — `proto` range only.** The plugin declares `minProto`/`maxProto`; any Backend version in range works. README records the Backend version each plugin release was tested with. No exact-version lockstep.
6. **Binary lookup — PATH plus override.** `opendisplay-hypr` resolved via PATH by default; optional `backendPath` widget setting (absolute path) for development builds. The path is passed as an argv element to `systemd-run`, never through a shell.
7. **README disclosure — install/removal only** *(user choice; narrower than recommended)*. The README must carry backend install/upgrade/removal commands and plugin add/remove. Native dependencies are carried implicitly by the PKGBUILD the install command uses; the license is the root `LICENSE` file. The Wi-Fi plain-TCP warning, state-path list, "no sudo at runtime" statement, tested-version matrix, and "what it does" description are **not** required README content by this decision. Note for the spec: the marketplace checklist item "documented … any external dependencies" should be satisfied by pointing at the PKGBUILD; revisit if a reviewer objects.

Consequences: *UI surface* needs the missing/broken/incompatible conditions and a Re-check action. The spec's package section is the existing PKGBUILD with the dependency edits above. *Compatibility disclosure* fog collapses to "README lists the tested Backend version" — cleared from the map.
