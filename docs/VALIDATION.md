# Validation record

Original hardware target: Arch Linux, Hyprland 0.56.2, FFmpeg 9.

## Hyprland 0.57.2 follow-up

- On an ARM64 laptop (Arch Linux ARM, FFmpeg 9.1), an earlier revision built
  natively and captured a 2732×2048 PNG using `ext-image-copy-capture-v1`. The temporary
  output was removed with no change to existing monitor geometry or workspace
  mappings.
- An intermediate compatibility build passed 203 automated tests and the
  live numbered-workspace move check. The final follow-up handles renamed
  numbered workspaces and distinguishes the built-in DRM panel from headless
  outputs using Hyprland's backend metadata. It passed 204 automated tests
  locally; SSH dropped before that revision could be verified on the ARM64 laptop.
- No real iPad session was recorded in this 0.57.2 follow-up. The Wi-Fi video
  check is superseded by USB-only acceptance in v0.1.2: verify USB video,
  rotation, touch, lock/wake with a window on the iPad workspace, and clean
  disconnect on the ARM64 laptop.

## Automated

Run before packaging. `TMPDIR=/tmp` keeps the Unix socket paths used by
`tests/controlled.rs` within the platform limit.

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
TMPDIR=/tmp cargo test --all-targets
cargo build --release --locked
```

## Target-machine smoke results

- Installed `usbmuxd` 1.1.1 and `wayland-utils` 1.3.0 from Arch repositories.
- `wayland-info` advertises `ext_image_copy_capture_manager_v1` v1,
  `ext_output_image_capture_source_manager_v1` v1, and
  `zwlr_screencopy_manager_v1` v3.
- `hyprctl output create headless OD-test` preserves the requested `OD-test`
  name on Hyprland 0.56.2. The temporary output was removed after readback.
- The default catch-all monitor rule placed the unconfigured smoke output at
  `5120x0`, confirming that the production path must evaluate the named rule
  before output creation.
- The installed NVENC driver rejects a 64x64 encoder probe as below its minimum
  dimensions. The sender probes with 256x256 to avoid a false x264 fallback.
- All 177 non-hardware unit/integration tests pass. All six ignored live tests
  pass serially against Hyprland, including both capture backends and mapped
  pointer input.
- `scripts/hypr-smoke.sh` passes requested-name, rule-before-create, in-place
  rotation, reload/reapply, socket2-event, and clean-removal checks.
- `--capture-dump` produced a correct 2732x2048 RGB PNG via
  `ext-image-copy-capture-v1`; the monitor set and managed-output ledger were
  unchanged after cleanup.
- Release-mode 2732x2048 capture plus production swscale RGB-to-NV12 conversion,
  animated by the embedded cursor, sustained 26.3 fps at a requested 60 fps
  (`convert_p50=7.60ms`, `convert_p95=8.34ms`, 589 MB/s copy throughput).
  This does not meet the >=55 fps promotion threshold, so the default remains
  30 fps.
- Real loopback streams through both libx264 and NVENC produced protocol-v3
  telemetry-prefixed access units and passed hard fake-receiver assertions after
  repeated `kf` messages: one picture per wire frame, four-byte start codes,
  no AUD/filler, `SPS,PPS,IDR` ordering, and an IDR as the first frame after
  each request.
- Killing and restarting the fake receiver produced a successful redial and a
  fresh `welcome`/IDR on the second connection.
- With the receiver kept down, a previously connected synthetic session exited
  with the documented reconnect-grace error after 11 seconds.

## Hardware-dependent acceptance

### Physical iPad continuation — 2026-09-08, 02:26 PDT

- Wi-Fi mDNS discovered the physical iPad on port 9000 with protocol v3.
  A direct Wi-Fi connection created a managed output at 2732×2048, scale 2,
  to the right of the existing monitors, and selected NVENC at 18 Mbps.
- The first real capture session exposed a panic in `od-encoder`: the Tokio
  timeout was constructed on a plain thread before entering `Runtime::block_on`.
  Synthetic loopback did not exercise this capture-worker path. Extracted the
  wait operation and reproduced the same panic in a plain-thread regression
  test, then moved timer construction inside the runtime's async block.
- After the fix: formatting, strict all-target/all-feature Clippy, all-target
  tests (178 passed, six live tests ignored), and locked release build pass.
  Both the first session and the fixed 90-second physical Wi-Fi retry exited 0
  on SIGINT. The retry logged no panic and removed its headless output;
  before/after monitor identity and geometry and workspace ID/name/monitor
  mappings match, and the isolated output ledger is empty. No PHONE-STATS
  appeared in the retry log. The user confirmed seeing the desktop on the
  iPad, establishing real Wi-Fi video delivery. Rotation and touch were not
  attempted in that retry. In the subsequent five-minute interaction session,
  the user reported that all requested checks worked: portrait/landscape
  rotation, touch tapping and dragging, and touch alignment after rotation.
  These are user-observed passes, not instrumented latency or performance
  measurements. The user additionally confirmed Pencil input and lock/wake
  resume work. Scrolling and performance acceptance remain outstanding.
- The five-minute interaction session exited 0 and removed its output. Original
  monitor identities/geometry and numbered workspace mappings match the
  pre-session snapshot; `special:scratchpad` moved from DP-1 to HDMI-A-1
  during the interactive window (cause not established). The isolated managed
  output ledger is empty. Logs revealed a separate workspace-restoration
  failure on reconnect: Hyprland rejected legacy `/dispatch
  moveworkspacetomonitor` requests for workspaces 7, 8, and 9 with Lua syntax
  errors. Thus visible lock/wake resume passes by user observation, but full
  workspace restoration did not pass in that run. See the fix validation below.
- USB was initially blocked before app-port testing: `lsusb` showed no Apple device,
  usbmuxd was inactive, and `/var/run/usbmuxd` was absent despite the reported
  cable connection. No pairing, installation, or service changes were made.
- Local evidence included discovery and sender logs, failing
  regression output, validation output, and monitor/workspace snapshots.

### Workspace dispatch fix and USB — 2026-09-08, 02:40 PDT

- Research against the installed version's upstream source confirms that
  [`dispatchRequest`](https://github.com/hyprwm/Hyprland/blob/v0.56.2/src/debug/HyprCtl.cpp#L1126-L1140)
  wraps `/dispatch` arguments in `hl.dispatch(...)` when using Lua configuration.
  The old `moveworkspacetomonitor 7 OD-...` text is therefore invalid Lua, not
  a missing-output or reconnect timing issue.
- [`hlWorkspaceMove`](https://github.com/hyprwm/Hyprland/blob/v0.56.2/src/config/lua/bindings/LuaBindingsDispatchers.cpp#L1312-L1329)
  is registered as `hl.dsp.workspace.move` and accepts a table with `workspace`
  and `monitor`. The control client now sends that expression via `/dispatch`,
  uses `name:` to identify literal workspace names, escapes quotes, backslashes
  and control characters, and retains strict rejection of non-`ok` replies.
- Two fake-socket regression tests failed with the original command and pass
  with the fix. They exercise the real control-client method, including named
  workspaces and warning replies. A new ignored live test successfully moved
  a temporary output's empty workspace to a second temporary output, verified
  its destination, and removed both outputs. External before/after snapshots
  confirm original monitor geometry and workspace mappings unchanged.
- Fresh checks pass: formatting, strict all-target/all-feature Clippy,
  all-target tests (180 passed, seven live tests ignored), and locked release
  build. The new live test was separately run and passed. The user subsequently
  confirmed that windows return to the iPad display after wake with the fixed
  binary, establishing a physical, user-observed workspace-restoration pass.
- After the user reattached USB, `lsusb` enumerated the Apple iPad, the usbmuxd
  socket existed, and discovery listed the USB device. A five-minute session
  using explicit `--transport usb` connected to the app, created the full-size
  output, and selected NVENC. No pairing command or service changes were
  needed. The user confirmed USB streaming works with iPad Wi-Fi disabled.
  Cable-only visual delivery therefore passes by user observation; transport
  auto-preference/deduplication and sustained performance are not inferred.
  The five-minute USB session exited 0 on SIGINT and removed its output.
  Logs contain no warnings, errors, or panics, including across the observed
  reconnect. Original monitor identities/geometry and all pre-existing
  workspace mappings match the before snapshot. Workspace 7 remains on
  HDMI-A-1 after the interactive window test; the complete workspace set is
  therefore not identical. The isolated output/parked ledgers are empty and
  the USB-to-install-ID association was recorded. Association recording alone
  does not establish automatic transport deduplication acceptance.
- Local regression and validation logs, workspace snapshots, and the USB sender
  log were not published.

These checks require the iPad/OpenDisplay receiver or prolonged visual
observation and must not be inferred from unit tests:

- Wi-Fi discovery and stream, rotation, reported end-to-end latency.
- Touch, Pencil fallback, reduced-resolution scrolling, and output mapping.
- Lock/wake workspace restoration and receiver `closing` behavior.
- USB app-port access before/after pairing and transport deduplication.
- `makepkg -Csic` followed by a fresh-shell receiver session.

The original `-git` package was validated with `makepkg --printsrcinfo` and
with a locally staged source tree using `makepkg --noextract -f --noconfirm`.
A fresh `makepkg -Csic` from the Sidecarchy repository has not been validated.
VA-API is likewise not accepted in v1: the current CPU-frame encoder path has
no VAAPI hardware-frame upload context, so auto-selection skips it and explicit
selection fails closed. NVENC and x264 are validated on the target machine.

## Omarchy plugin automated verification — 2026-11-27

Verified on `batch/sidecarchy-1` (`dev.shuv.sidecarchy`, Slice 1 controller + Slice 2 bar widget and panel UI, including review-fix rounds `fix/sidecarchy-service-review` and `fix/sidecarchy-ui-review`):

- **Unit and static safety checks** (`node --test tests/plugin/*.test.cjs`): 23/23 passed on `batch/sidecarchy-1` (16 `model.test.cjs` + 7 `static.test.cjs`, updated to 24/24 including 8 static checks on `batch/sidecarchy-2`, covering chunked UTF-8 line framing, unit exit-evidence classification, markup neutralization, single-pass placeholder formatting, option/systemd injection rejection, prototype-key safety, view derivation matrix, `Text.PlainText` enforcement, zero `IpcHandler`/`ShellIpc` in UI, zero `?.`/`??`, zero hardcoded hex colors, zero symlinks, and manifest/catalog schema).
- **Offscreen Quickshell UI behavioral suite** (`tests/plugin/run_ui.sh` driving `tests/plugin/tst_ui.qml` against real `/usr/share/omarchy/shell/{Commons,Ui}`): 4/4 test groups passed with zero QML runtime errors (`ProgressLine` stops animating when `opened: false`, `SettingsBlock` Position `Dropdown` re-syncs across receiver switches after imperative writes and closes on panel close, `PanelContent` clears cursor when a focused stop vanishes while preserving stop identity across insertions and excluding disabled header / ambiguous rows, and `PanelContent` scrolls `Flickable` to keep the keyboard cursor in view). Note: standalone `/usr/lib/qt6/bin/qmltestrunner` cannot load Omarchy's `qs.Commons` because `quickshell-coreplugin` is statically linked into `/usr/bin/quickshell`, so `run_ui.sh` runs `tst_ui.qml` inside offscreen `quickshell`.
- **Seam-3 headless Quickshell controller suite** (`tests/plugin/run.sh`): 24/24 passed under `QT_QPA_PLATFORM=offscreen` (all spawned processes reaped), including socket reconnect-by-recreate wedge regression, silent-hello unresponsive escalation, `connecting` state-reply watchdog without false unresponsive, queued `checkUnit` across overlapping transitions, skipped-stop-recovery two-session non-poisoning, fallback stop exit-evidence verification, teardown `bye{error}` marker retention + manual recovery, split multi-byte UTF-8 across socket reads alongside oversized >64 KiB line rejection, crash auto-recover + single notification, markup-neutralized `notify-send` body, hot-reload lease preservation, deterministic scan coalescing, and single-target IPC verification.
- **Clean-archive Rust suite** (run locally because GitHub Actions billing limits prevented hosted runners from starting): `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, 193/193 unit tests, and 11/11 `tests/controlled.rs` integration tests (with `TMPDIR=/tmp`) all passed; `batch/sidecarchy-1` did not modify Rust files.
- **Qt 6 `qmllint`**: exited 0 across `Service.qml`, `BarWidget.qml`, `lib/OneShot.qml`, `ui/*.qml`, `tests/plugin/harness/shell.qml`, and `tests/plugin/tst_ui.qml` (zero syntax, shadowing, attached-property, or block-scope warnings).
- **Manifest and layout validation** (`omarchy plugin validate`): exited 0 on both the working tree and a clean `git archive` export of `HEAD`.
- **Bar widget slot visual render** (`omarchy agent look plugin`): renders the bar widget slot only (not the open popup panel); rendered cleanly at `32x30` in the Omarchy bar strip with zero QML warnings or errors, visually inspected (`󰍹` dim idle glyph centered in the right-aligned bar slot).

## Pre-publish hardening and upgrades (`batch/sidecarchy-2`, 2026-11-28)

Verified on `batch/sidecarchy-2` (x86_64 Arch Linux workstation with NVIDIA graphics):

- **Clean-archive Rust suite** (`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --all-targets` with `TMPDIR=/tmp`): 198 unit tests passed (7 live compositor/capture tests ignored) + 13 `tests/controlled.rs` tests passed (including ASCII-escaped control/CLI JSON and `opendisplay-hypr marker {read,write,clear}` symlink/oversize/round-trip checks; `BandedScaler` trailing padding, 1-band vs 4-band byte-identical NV12, and vertical downscale/upscale checks; and `Hyprctl` fake-socket `cursor_pos`/`move_cursor`/`layer_counts` checks).
- **Plugin static, model, UI, Seam-3, `qmllint`, and marketplace packaging checks**: 24/24 Node model/static checks, 4/4 offscreen `run_ui.sh` behavioral checks, 25/25 Seam-3 headless Quickshell IPC tests, Qt 6 `qmllint` exit 0, `omarchy plugin validate` on both working tree and clean `git archive` export, and `omarchy agent look plugin` passed after replacing `StdioCollector` in `lib/OneShot.qml`, removing runtime `FileView` and `rm -f` in `Service.qml` in favor of `opendisplay-hypr marker`, restoring pre-newline bounded `SplitParser { splitMarker: "" }` + `Model.frameChunk`, adding `TextSafety.hostText` on host-owned sinks, adding bar right-click toggle and `manifest.json` license, pinning `PKGBUILD` `#tag=v0.1.0`, removing `.scratch/`, and generating root `preview.png`.
- **Historical v0.1.0 release checklist:** push annotated tag `v0.1.0` on the merged `master` commit so that version's `PKGBUILD`, README, and `Service.qml` resolve against an immutable release tag.

### Pending live acceptance

The following live hardware and compositor checks remain pending on the ARM64
laptop with Hyprland 0.57.2 and a physical iPad:

- Live Hyprland 0.57.2 `omarchy-shell` panel interaction (mouse + full keyboard navigation, `Dropdown`, `ButtonGroup`, `ToggleSwitch`, RTL mirroring, `prefers-reduced-motion`).
- A physical iPad USB session on v0.1.2 via the panel (discovery, explicit selection, Connect, streaming telemetry, iPad lock/wake workspace restoration, retrying, Disconnect readback confirmation, crash recovery, and shell restart within/beyond the 30 s lease).
- Fresh `makepkg -Csic` from `https://github.com/shuv1337/sidecarchy` followed by `omarchy plugin add` / `enable` / `bar put` / `remove`.

## v0.1.1 release prep

- Clean-archive checks for PR #4: formatting, strict locked Clippy,
  198 Rust library tests (7 live tests ignored), 13 controlled integration tests,
  and a locked release build with zero Rust warnings.
- Node model/static checks passed 25/25, offscreen UI groups 4/4, and headless
  controller tests 25/25 with no leftover processes. Qt 6 `qmllint` exited
  successfully for all 13 QML files. Omarchy manifest validation and
  `makepkg --printsrcinfo` passed.
- The 2× preview reproduced byte-for-byte from the clean archive despite an
  inherited screen scale and non-English language setting. The 380-wide
  streaming panel and long-name notice were visually checked. The bar widget
  was rendered in an isolated Wayland compositor.
- Push annotated `v0.1.1` on the merge commit to make the pinned source and
  install commands available.

## v0.1.2 release prep (USB only)

Marketplace review of v0.1.1 flagged that Wi-Fi carries display frames and
touch input in cleartext and that a failed USB connection could fall back to
Wi-Fi. v0.1.2 removes Wi-Fi discovery, Wi-Fi sessions and that fallback;
`--transport auto` now means USB.

- PR #8 review round, from a clean `git archive HEAD` export: formatting,
  strict locked Clippy, 199 Rust library tests passed (7 live tests ignored),
  15 controlled integration tests passed, and the locked release build passed.
  The fake `usbmuxd` advertises a USB and a network device. After a simulated
  USB disconnect, it explicitly refuses each redial; the backend reports
  `receiver_refused` after three USB refusals.
- Node model/static checks passed 26/26, offscreen UI groups 4/4, and headless
  controller tests 28/28 with all spawned processes reaped. The controller
  rejected a Wi-Fi-capable executable before scanning, closed a legacy live
  unit's socket and let its lease expire, and copied saved Wi-Fi settings only
  after explicit selection of matching USB hardware without USB settings.
- Qt 6 `qmllint` exited 0 on all 13 QML files with static warnings for dynamic
  Omarchy properties. Omarchy manifest validation and `makepkg --printsrcinfo`
  passed. The USB preview reproduced byte-for-byte.
- Marketplace baseline v3 (`omacom/omarchy-plugin-marketplace` at `3366124`):
  18 files scanned, `review-required`, zero findings, no automatic block.
  Capabilities reported: privilege and package management in the README's
  install/removal commands, user-service management, and remote source build
  via `makepkg`.
- Fix-check round: every `--list` and launch now passes `--usb-only`, which
  0.1.1 rejects during argument parsing, so an executable replaced after the
  capability probe cannot scan or launch. A live `hello` with missing or
  malformed `features` is rejected once instead of retried. When a released
  legacy unit exits, its leftover controller marker is cleared so the panel
  shows the Wi-Fi-off notice rather than "shell was away". Clean export: fmt,
  Clippy, 199 library + 15 controlled tests, release build, Node 26/26, UI 4/4,
  headless controller 31/31 (reaped), Omarchy validation and `makepkg
  --printsrcinfo` passed.
- Known limit: the plugin remembers a rejected legacy unit only in memory. A
  shell restart during the one-time 30 s upgrade window reconnects once and
  restarts that grace period, so an already-running legacy Wi-Fi stream keeps
  going to its receiver for another 30 s (repeated restarts less than 30 s
  apart extend it further). No new Wi-Fi session can be launched. The marker
  clear above applies only when the marker's PID is the rejected unit's.
- Not yet run: a physical iPad session over USB on this revision.
- Push annotated `v0.1.2` on the merge commit to make the pinned source and
  install commands available.

## v0.2.0 release prep (encrypted mTLS Wi-Fi, DMA-BUF capture, and `#16852` hardening)

- **Rust formatting, strict locked Clippy, and tests** (`cargo fmt --check`,
  `cargo clippy --all-targets --locked -- -D warnings`,
  `TMPDIR=/tmp cargo test --all-targets --locked`):
  - `src/lib.rs`: 217 passed, 0 failed, 7 live compositor/capture tests ignored
    (including new unit tests for `stop_revoked` fail-closed EOF handling,
    bounded `unknown_types` / `unknown` sets, bounded `Runtime` input/lifecycle
    channels, and bounded `VirtualPointer` queue preserving `reconfigure` and
    `release_all` under flood).
  - `tests/controlled.rs`: 15/15 passed.
  - `tests/phase0_mtls.rs`: 15/15 passed.
  - `tests/phase1_wifi_backend.rs`: 12/12 passed.
- **Plugin & packaging verification**:
  - Node model/static checks (`node --test tests/plugin/*.test.cjs`): 32/32 passed.
  - Offscreen UI tests (`./tests/plugin/run_ui.sh`): 7/7 passed.
  - Seam-3 headless Quickshell controller suite (`./tests/plugin/run.sh`): 35/35
    passed with all spawned processes exited and reaped.
  - Qt 6 `qmllint` (`/usr/lib/qt6/bin/qmllint BarWidget.qml Service.qml lib/*.qml ui/*.qml`):
    exited 0.
  - `omarchy plugin validate .`: exited 0.
  - `makepkg --printsrcinfo` (from `packaging/arch`): exited 0 with `source=()`
    and `options = !debug` (local-checkout build, no mutable git tag or `SKIP`).
  - Re-rendered `preview.png` (57 KiB, < 512 KiB) and `docs/images/panel-*.png`
    with `./tests/plugin/render_preview.sh`; `docs/images/panel-setup.png`
    reflects the local-checkout install command.
  - Trademark scrub check across the repository: 0 matches.
