# Standalone Hyprland sender — validation handoff

This is a historical handoff. The fragmented-frame bug below was fixed in
`da14dce`. See the [validation record](docs/VALIDATION.md) for current results
and the [Sidecarchy spec](.scratch/sidecarchy/spec.md) for the plugin work.

Updated: 2026-09-08, 02:28 PDT (America/Los_Angeles).

## Latest: physical iPad follow-up (02:22–02:27 PDT)

**Wi-Fi discovery and handshake now work, but successful video delivery is not accepted by this child session. USB still does not enumerate on this Linux host. A second, independently reproduced framing bug remains open.**

- Refreshed jj at entry: `qtquxqur` / `a49aed3f`. During testing another session changed `src/runtime.rs` and `docs/VALIDATION.md`; these edits were preserved, not authored here. The scope statements below describe this child's edits only, not the concurrent session's work.
- `timeout 12s target/release/opendisplay-hypr --list` discovered an iPad advertising protocol v3 over Wi-Fi. A separate bounded TCP probe received a valid length-prefixed `hello` with 2732×2048 pixels and scale 2. The app was therefore actively accepting connections at that time, not merely assumed open because the user connected Wi-Fi.
- Read-only USB checks: no Apple device in `lsusb`; `systemctl show usbmuxd.service -p ActiveState -p SubState -p UnitFileState` returned inactive/dead/static; `/var/run/usbmuxd` remained absent. No installation, pairing, service start/enable, or configuration change was attempted. Ask the user to verify a **data-capable cable directly into this Linux PC**, unlock the iPad, and keep OpenDisplay foreground. Cable/device/host attachment is not yet established; pairing is not the next automatic step.
- A 20-second `--source testpattern --transport wifi --host <discovered-address>:9000` run logged only a TCP connection and exited 0 on SIGINT. No encoder or PHONE-STATS evidence appeared, so this is **not a video-stream pass**; the reason for that run's missing progress is unresolved.
- A subsequent 12-second real-capture run (`--transport wifi --host <discovered-address>:9000`) used isolated XDG state/config directories. It created `OD-f77a0ed0` at 2732×2048, logical position 5120×0, scale 2; allocated the Wayland capture buffer; selected h264_nvenc; then its encoder thread panicked: `there is no reactor running, must be called from the context of a Tokio 1.x runtime`. The tested binary constructed `tokio::time::timeout` before entering `Runtime::block_on` on a plain thread. It still exited 0 on SIGINT—process exit alone masks the worker failure.
- That child's real-capture run removed its own output on shutdown. Before/after comparisons verified original monitor identities/geometry and workspace ID/name/monitor mappings unchanged. No touch/Pencil or synthetic pointer events were sent by this child.
- Concurrent work subsequently introduced `wait_for_capture` with timer construction inside an async block, plus `capture_wait_enters_runtime_on_plain_thread`. This child independently ran `cargo test --locked capture_wait_enters_runtime_on_plain_thread -- --nocapture` (1 passed) and `cargo build --release --locked` (passed). It did **not** claim authorship or rerun full acceptance for that fix. Consult the concurrent entry in `docs/VALIDATION.md` and `/tmp/opencode/hypr-ipad-ses_f7fac2105ffe/` for the other session's evidence.
- At 02:26 PDT another session had an active real sender and `OD-f77a0ed0`. This child deliberately did not interrupt or remove them and stopped issuing physical receiver connections. Do not sweep that output as stale without checking its owner and current process state. This child's cleanup assertions refer to its completed run, not the later concurrent run.
- Final read-only check at 02:28 PDT found no sender process and only the original `HDMI-A-1` / `DP-1` monitor names. The concurrent retry had finished; this child did not perform its cleanup or independently verify its video result.

### New minimal red case: fragmented control frames

Reproduction, entirely loopback and outside the repo:

```sh
python3 /tmp/opencode/hypr-validation-ses_f7fb4c292ffe/ipad/fragment-probe.py
```

The probe starts its own synthetic sender, sends the same valid hello either together or as a four-byte length followed 150 ms later by JSON, and checks for welcome:

- Coalesced frame: received welcome (140 received bytes in the latest run).
- Split frame: connection reset before welcome, sender exit 1; sender log reports `payload length 2065855609 outside 1..=1048575`.
- `2065855609` is the beginning of the JSON body interpreted as a new length. `Session::read_loop` selects a fresh `read_frame` future against a 50 ms ticker (`src/session.rs`); `read_frame` keeps its header/body progress in local variables (`src/wire/frame.rs`). When the timer wins after the header was consumed, cancellation discards progress; the next read interprets body bytes as a header. High-confidence root cause for this deterministic loopback failure. Its contribution to the first silent iPad attempt is **not established**.
- The coalesced probe also sometimes failed to exit within five seconds after peer closure plus SIGINT. The probe terminates only its owned process on that timeout; latest coalesced exit was -15 after this fallback. Shutdown behavior is an additional observation, not a diagnosed root cause. No other session's sender was terminated.
- No production fix was made for framing or shutdown by this child. Preserve this red case, add a cancellation-aware regression, and fix the read boundary before declaring Wi-Fi robust. Existing split-read unit tests do not exercise cancellation by the session ticker.

Fresh evidence: `/tmp/opencode/hypr-validation-ses_f7fb4c292ffe/ipad/` contains `discovery.log`, `hello-probe.json`, `wifi-pattern.log`, `wifi-display.log`, monitor/workspace snapshots, isolated state/config, `fragment-probe.py`, `fragment-probe.log`, and `{coalesced,split}-sender.log`. Logs/probe contain local receiver identifiers; do not publish them without review. SHark progress and blockers were sent.

**Immediate next steps:** coordinate with the active sibling/parent session before another physical retry; address the reproducible framing failure; obtain user visual confirmation plus receiver telemetry on a bounded stream; then proceed to rotation/input/lock-wake tests only with coordination. For USB, verify the cable reaches this host and repeat enumeration before considering service or pairing changes.

## Scope and repository state

- Work here: `/home/shuv/repos/opendisplay-hypr`. This child session explicitly moved itself here; the parent session was not moved.
- Read global `/home/shuv/AGENTS.md`; no repository-local AGENTS.md or existing handoff.md was found.
- Initial `jj status` / `jj log -n 5`: change `qtquxqur`, commit snapshot `d6b07609`, description `feat: implement native Hyprland sender`, directly above the empty root. The entire implementation is existing added working-copy content, not a clean published baseline. Preserve it. Adding this handoff changes the snapshot ID; use the stable jj change ID to orient.
- No implementation, dependency, configuration, or historical validation-document edits were made. This handoff is the only repository file added by this validation session. Build artifacts and evidence were generated; no commit, push, PR, package installation, pairing, or service/configuration change was performed.
- The originating plan is `/home/shuv/repos/opendisplay/PLAN-hyprland-sender.md`; its validation matrix and M8/M9 acceptance criteria were read. The reported prior push `9045c8a3` was not independently verified.

## Freshly verified results

Evidence directory: `/tmp/opencode/hypr-validation-ses_f7fb4c292ffe/` (local temporary evidence, not committed).

| Check | Command / setup | Result |
|---|---|---|
| Formatting | `cargo fmt --check` | Pass |
| Strict lint | `cargo clippy --locked --all-targets --all-features -- -D warnings` | Pass |
| Non-live suite | `cargo test --locked --all-targets` | 177 passed, 0 failed, 6 live tests ignored |
| Release binary | `cargo build --release --locked` | Pass; CLI help also works |
| Live compositor | `timeout 60s cargo test --locked --lib compositor::hypr::tests::live_ -- --ignored --test-threads=1 --nocapture` | 3 passed: lifecycle/in-place rotation/reapply, output events, ledger-scoped stale sweep |
| Real capture | `XDG_STATE_HOME=/tmp/opencode/hypr-validation-ses_f7fb4c292ffe/state timeout -s INT 20s target/release/opendisplay-hypr --capture-dump /tmp/opencode/hypr-validation-ses_f7fb4c292ffe/capture.png` | ext-image-copy-capture-v1 produced a 2732×2048 RGB PNG; file format/dimensions verified, visual correctness not reviewed |
| Encoder/wire loopback | Built `cargo build --locked --example fake_receiver`; ran the recipe below for x264 and NVENC | Both passed protocol-v3 welcome, telemetry, picture/start-code/NAL assertions and three repeated keyframe requests; sender exited 0 on SIGINT |
| Discovery | `timeout 10s target/release/opendisplay-hypr --list` | No receiver listed; mDNS found no peers and tried Avahi; USB warning: `/var/run/usbmuxd` absent. Exit 0 does **not** establish transport readiness |
| Package metadata | From `packaging/arch`: `makepkg --printsrcinfo` | Pass; generated SRCINFO saved with evidence. Initial attempt using `-p packaging/arch/PKGBUILD` from repo root failed because makepkg requires the PKGBUILD in its working directory; rerun from the package directory succeeded |

The actual running compositor is Hyprland 0.56.2. Before/after JSON snapshots verified both original monitor identities and geometry unchanged, no test outputs remaining, and workspace ID/name/monitor mappings unchanged after the three live compositor tests. Capture cleanup again left monitor identities/geometry unchanged. Its isolated managed-output ledger has an empty `[outputs]` table. Tests briefly created headless outputs and runtime monitor rules; absence of residual runtime rules was not separately checked.

### Repeat the encoder check

Choose an unused TCP port, run these in two terminals, and stop both when finished:

```sh
cargo build --locked --example fake_receiver
target/debug/examples/fake_receiver --port <PORT> \
  --pixels-wide 1280 --pixels-high 800 --kf-every 2
target/release/opendisplay-hypr --source testpattern \
  --host 127.0.0.1:<PORT> --encoder x264
# Repeat with --encoder nvenc.
```

This session used a Python subprocess supervisor, separate ephemeral ports, seven seconds per encoder, log assertions, and SIGINT cleanup. Both receiver logs showed three `sent kf` messages and no `session ended:` assertion errors. The first five-second receiver reports were approximately 30 fps for x264 and 27 fps for NVENC (including startup); these short 1280×800 synthetic runs are **not** full-resolution capture performance acceptance. The existing fake receiver binds all interfaces, so use only on an appropriate trusted network; no desktop capture was sent through it here.

Logs: `automated.log`, `live-compositor.log`, `capture.log`, `discovery.log`, `x264-{receiver,sender}.log`, `nvenc-{receiver,sender}.log`, `SRCINFO`, plus monitor/workspace snapshots and `capture.png`.

## Outstanding acceptance and limitations

1. **Physical iPad now reachable over Wi-Fi:** discovery and a valid hello were verified in the latest follow-up above. USB remains unavailable: no Apple USB enumeration and no usbmuxd socket on this host.
2. **Real Wi-Fi video session:** handshake/display creation passed, but the child's first real run hit the encoder-thread panic. A concurrent fix has a passing targeted regression/build; video delivery, orientation changes, iPad performance overlay/PHONE-STATS and end-to-end latency still require acceptance. Resolve the separately reproduced fragmented-frame failure as well.
3. **Real input:** touch, Pencil fallback, native/reduced-resolution scrolling, output mapping, and shared-cursor behavior still require user/device observation.
4. **Lifecycle:** lock/wake workspace restoration, receiver `closing`, static-screen reconnect, and Wi-Fi/USB deduplication remain physically unaccepted. Unit tests are not substitutes.
5. **USB:** app-port access before/after pairing, USB-only stream with iPad Wi-Fi disabled, and auto transport preference/deduplication remain outstanding. Do not pair automatically or enable the static usbmuxd service; consult README and inspect udev/service status after attachment.
6. **Packaging:** exact `makepkg -Csi` plus a fresh-shell receiver session was not run. `docs/VALIDATION.md` reports a successful staged-source build/check/package and says the PKGBUILD's intended GitHub source was not published; neither claim nor current remote availability was reverified here. Confirm a fetchable authorized source before install acceptance. Publication/push and installation require further authorization.
7. **Performance:** `docs/VALIDATION.md` historically reports 26.3 fps for animated 2732×2048 capture plus conversion at requested 60 fps. This was not rerun, does not meet the ≥55 fps promotion threshold, and also warrants checking sustained 30 fps/headroom explicitly. Keep the default at 30; do not claim full-performance acceptance.
8. **VA-API:** documented as unsupported by the current CPU-frame path; not accepted in v1. This session validated x264 and NVENC only.

Historical claims in `docs/VALIDATION.md` remain clearly separate from fresh evidence: all six ignored tests passing, both capture backends, full reload smoke, visual PNG correctness, full-resolution performance, receiver restart/redial and reconnect-grace timing, and staged package building were not all repeated here. This session reran only three of six ignored tests and the ext-image-copy CLI capture. Pointer-moving tests/benchmark, wlr-screencopy capture, and `scripts/hypr-smoke.sh` were deferred to avoid unnecessary shared-desktop effects and fixed-path PNG overwrites/config reload. No historical claim is upgraded merely by this handoff.

## Concrete next steps

1. Read `jj status`, this handoff, `README.md`, and `docs/VALIDATION.md`; preserve the existing implementation change. Use jj, not routine git mutations.
2. Coordinate an iPad acceptance window. Start with `target/release/opendisplay-hypr --list`; obtain a visible receiver before running a real capture stream. Record each physical acceptance item above as pass/fail with evidence, not as inferred success.
3. With consent for shared-cursor movement/config reload, rerun the remaining live capture/pointer tests serially and the full smoke/animated conversion benchmark. Preflight fixed test output names and PNG paths so existing work is not removed/overwritten. Snapshot monitor/workspace/cursor state and verify cleanup afterward.
4. Check current source availability for the PKGBUILD, then request approval for any publication or package installation needed to complete fresh-shell acceptance. Do not push or create a PR without further authorization.
5. Update the durable validation record only with observed results and retain unresolved hardware/performance limitations.

## Suggested skills

- `shark`: required progress/completion notifications; authenticated trusted `sharkctl` worked for this session.
- `handoff`: continuation-document conventions (this file is in the repo because the user explicitly requested this path).
- `diagnose`: if a new reproducible failure appears; establish the cause before changing code.
- `omarchy`: required before any end-user Hyprland/system configuration edits; none were made here.
