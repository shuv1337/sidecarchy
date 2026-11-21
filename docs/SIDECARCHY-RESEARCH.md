# Sidecarchy: Omarchy plugin shipping research

Research date: **2026-09-08, PDT (America/Los_Angeles)**. Research only: no plugin installation, enabling, shell reload, device session, build, publication, or system configuration changes were performed. Existing working-copy changes were preserved. This note is the only repository file added by this investigation.

## Conclusion

**Sidecarchy is a good fit for an Omarchy Quattro plugin UI over the existing Rust sender, but the sender cannot safely become a production plugin merely by wrapping its command in QML.** The two important boundaries are:

1. **Installation:** Omarchy installs a source checkout and QML entry points; it deliberately does **not** run install hooks, build Rust, install dependencies, or use sudo. Ship the backend through a separately documented, explicit package/setup path. Bundling an executable is possible, but requires marketplace review and does not solve native-library compatibility. [O1, O3, M2, M3]
2. **Lifetime:** Quickshell `Process.running = false` sends SIGTERM, while destruction of a `Process` kills its child. This sender handles SIGINT, not SIGTERM, and relies on explicit shutdown to remove its virtual output. `keepLoaded` prevents ordinary plugin hot-reload from destroying a service, but **not** disable/removal or a full shell restart. A plain process wrapper therefore has a real cleanup gap. [O1, O5, Q1, Q2, L2, L3]

**Recommended first product:** Sidecarchy-branded bar widget + details panel + one shared service/controller, one explicitly selected Wi-Fi iPad, connect/disconnect, honest status/errors, a small settings surface, existing NVENC/x264 and conservative 30-fps target. Package/lifecycle/status work belongs before publication; USB troubleshooting, 60-fps/zero-copy work, VA-API, and multi-device operation can follow. This is a recommendation, not an approved implementation design.

## Evidence labels and snapshot boundaries

**Parent-session update, 2026-09-08, 02:41 PDT:** while this research ran,
the workspace dispatch compatibility fix passed two regression tests and a
live temporary-workspace move test; the automated total is now 180 passed,
seven live tests ignored by default. USB subsequently enumerated and an
explicit USB-only sender session connected to the iPad app without running a
pairing command. The user subsequently confirmed USB video with iPad Wi-Fi
disabled and windows returning to the iPad display after wake. Both now pass
by user observation; transport deduplication and performance remain unaccepted.
The earlier USB/workspace statements below
describe the research snapshot, not the latest state; see `VALIDATION.md`.

- **Documented fact** means an official page/reference says it.
- **Source-verified fact** means inspected upstream implementation, not a live execution test.
- **Local fact** means inspected repository code or a read-only local command. Existing hardware reports are explicitly distinguished from tests repeated in this investigation.
- **Recommendation** is a proposed Sidecarchy choice, not an Omarchy requirement.
- **Unknown / needs validation** is not established by these sources.

Official starting point: [Develop a Custom Plugin](https://plugins.omarchy.org/develop.html), followed through its publishing, shell-reference, example, and submission links. Neither develop.html nor publish.html links the marketplace verification or security documents; those were reached through the marketplace repository itself. The short publishing page understates the current exact-commit approval process; the linked marketplace security/submission docs and source provide the fuller contract. [O0, M1–M5]

Upstream snapshots used for source citations:

- Omarchy `quattro`: `148945000fa5bea240864fde9ab551df49f16da6`.
- Marketplace `main`: `e559c5093931dabcc5c7ac78e075ae0646bfe98a`.
- Quickshell source: `v0.3.1`; API documentation: `v0.3.0`.

Local read-only checks found Omarchy's `version` file reporting **4.0.0.alpha**, and `quickshell --version` reporting **0.3.1**, distributed by Arch Linux. The `omarchy`, `omarchy-shell`, `quickshell`, and `qs` executables exist. This establishes available tools, **not** that the installed Omarchy checkout is identical to the cited upstream commit or that a plugin was loaded. The working copy was inspected with `jj status`; it already contained the sender, packaging, validation, and handoff files as existing work.

## 1. Plugin identity, shape, and naming

### Required contract

**Documented / source-verified facts:** a standard third-party plugin is a repository with root `manifest.json`, installed as `~/.config/omarchy/plugins/<manifest-id>/`. Supported kinds map to entry-point keys as follows. [O0–O3]

| Kind | Manifest key | Role |
|---|---|---|
| `bar-widget` | `entryPoints.barWidget` | A bar item, optionally loading its own panel |
| `service` | `entryPoints.service` | Headless singleton/controller |
| `panel` | `entryPoints.panel` | Separately summoned floating surface |
| `overlay` | `entryPoints.overlay` | Fullscreen surface |
| `menu` | `entryPoints.menu` | Summoned menu |
| `bar` | `entryPoints.bar` | Replaces the entire bar; unnecessary here |

- Shell/CLI require `schemaVersion: 1`, `id`, `name`, `version`, `kinds`, and `entryPoints`. **Marketplace validation is stricter:** `author` and `description` must also be nonempty strings, community IDs must be lowercase, supported kind values are checked, and entry paths are restricted further. Do not assume passing the local validator guarantees listing eligibility. Version is a required string in these checks; no automatic backend-version compatibility/dependency resolver was found. [O3, M6]
- CLI ID syntax is `^[A-Za-z0-9][A-Za-z0-9._-]*$`, with no `..`; marketplace community IDs must additionally be lowercase. `omarchy.*` is reserved. The marketplace recommends namespacing, requires global uniqueness, and permanently reserves retired IDs. A dot is a recommendation for namespacing, not required by that regex. [O3, M2, M6]
- Entry-point files must exist inside the plugin, using safe relative paths. Symlinks anywhere in the plugin folder are prohibited; the CLI skips `.git` internals. A symlink to the development checkout is not the supported shipping layout. Note the asymmetry: the runtime `PluginRegistry` only rejects `/` and `..`; the ID regex, symlink ban, and file-existence checks are CLI-only, so a hand-dropped folder bypasses them. Validate with the CLI, not by observing that the shell loaded it. [O3, M6]
- Multiple kinds are supported in one manifest; built-in media is `service` + `bar-widget` with `keepLoaded: true`. A bar widget's nested `Panel.qml` does **not** require an additional `panel` kind; expose `opened`, `open()`, and `close()` at the widget entry point for shell summon/hide routing (`Bar.qml findPanelWidget` requires all three). Use a `Ui/Panel.qml`-based widget such as `panels/audio` as the model: the built-in media `BarWidget.qml` defines only `close()` and `popupOpen`, so it does not itself satisfy that contract. `summon` drops its JSON payload on the bar-widget path. [O0, O2, O6, O7]

### Recommended Sidecarchy layout

**Recommendation:** use display name **Sidecarchy**, repository name `sidecarchy` if the owner chooses to rename/publish it, and permanent ID **`io.github.shuv.sidecarchy`** (owner confirmation required). Keep this ID consistent in manifest, `moduleName`, self-service lookup, commands, documentation, and settings. A source snapshot search of the marketplace registry found no `sidecarchy` occurrence; that is not a reservation or guarantee of future availability. [M2, M7]

Suggested source layout, **not created**:

```text
sidecarchy/
  manifest.json             # service + bar-widget; allowMultiple: false
  BarWidget.qml             # compact status; forwards panel open/close
  Panel.qml                 # receiver choice, connection, settings/errors
  Service.qml               # one shared controller, not one sender per monitor
  README.md
  LICENSE
  preview.png               # optional
  Cargo.toml / Cargo.lock / src/ / packaging/  # may remain in this repo
```

The root plugin requirement does not prohibit Rust sources in the same repository. Keeping them together makes backend/plugin compatibility easier to explain, but **does not cause Omarchy to build them**. Avoid shipping `target/`, generated artifacts, or development symlinks. [O1, O3, M2]

**Recommendation:** brand the UI first; retaining `opendisplay-hypr` as the executable/internal Rust crate initially is lower risk than simultaneously migrating package names and state. Preserve OpenDisplay wire identifiers such as `_opensidecar._tcp.local.`, protocol version handling, and receiver IDs. If later renaming `~/.config/opendisplay-hypr/` or the managed-output ledger, design migration explicitly: changing the path can strand cleanup history. Local Cargo metadata/license are `opendisplay-hypr` 0.1.0 / GPL-3.0-only. [L1, L4, L5]

## 2. Backend installation and distribution

### What Omarchy actually does

**Documented fact:** `omarchy plugin add <repo-url>` clones and validates files, rescans, and optionally enables the plugin. The installer does not execute plugin code, hooks, or sudo. There is no documented supported `dependencies`, `postInstall`, Rust build, binary asset download, or system-service installation mechanism in the inspected manifest/runtime. Arbitrary unknown manifest fields would not create such a facility. [O1, O3, O4]

**Source detail:** without `--enable`, an interactive add can offer to enable after cloning; `--yes` alone defaults to disabled. `--enable --yes` explicitly enables. Therefore “installed disabled for review” is the safe default workflow, not an unconditional property of every invocation. Enabling then runs the QML, with normal user permissions. [O4]

Updates fetch upstream and fast-forward the installed checkout, presenting a diff interactively. Removal unloads/disables the plugin and removes or backs up its folder according to the checkout case. It is **not** an uninstall-hook runner for an independently installed backend, package, unit, or configuration. Pinning refs is a separate checkout operation; marketplace add/update commands are not exact-SHA-bound. [O1, O4, M3, M5]

### Practical packaging choices

| Choice | Supported boundary | Sidecarchy recommendation |
|---|---|---|
| Explicit Arch backend package + ordinary plugin checkout | Package manager owns `/usr/bin` and native dependencies; Omarchy owns the QML checkout | **Preferred first distribution.** Show “backend missing/incompatible” without attempting installation at enable time |
| Explicit source build from a documented snapshot | User installs build dependencies and runs the build; not an Omarchy hook | Acceptable early/manual setup, preferably immutable source + `Cargo.lock` / `--locked`; clearly disclose prerequisites and removal |
| Executable committed inside plugin checkout | Files can be cloned and QML can execute them; marketplace detects binary capability | Possible, not prohibited, but review-required; avoid initially due architecture, FFmpeg ABI, provenance, and source/license obligations |
| Download/build/install automatically when plugin loads | Technically executable as unsandboxed user code, **not** supported installer behavior | Do not do this. It obscures consent, makes enable/reload costly, and triggers security-baseline concerns |

Package-manager, installer, privilege, remote-build, bundled-executable-binary, and service-management evidence can require maintainer review; “review-required” is not itself a ban. Pin **external** build/execute dependencies to full commits; the baseline specifically recognizes unpinned `cargo install --git` and other unpinned remote execution. Builds from the submitted repository are not automatically rejected but still require review as remote-build. Under the current `selective` enforcement mode, remote-execution findings yield `security-review-required` (maintainer-acceptable); the only hard blockers are `sudoers-dangerous-passwordless-command` and `privileged-process-control-from-shared-temp`. `Cargo.toml` is in scanned text, but `cargo-git-unpinned` pattern-matches shell commands, not `[dependencies]` git entries. Scan limits are 1,000 files / 8 MiB total / 512 KiB per file, failing closed. Do not infer an actual scan result without running the real scanner on the eventual exact commit. [M3, M8]

**Local facts:** `packaging/arch/PKGBUILD` currently describes an x86_64 `opendisplay-hypr-git` package, dependencies `hyprland`, `ffmpeg`, `usbmuxd`, optional NVIDIA/pairing/discovery/Wayland diagnostics, and build dependencies Cargo/Git/Clang. It installs the executable, README, and GPL license, **not** a plugin or service unit. `ffmpeg-next = 9.0` links the backend to native FFmpeg; it is not a portable QML-only plugin. The validation record says local staged packaging succeeded but the intended upstream repo was not published, so exact fetch/install remained untested. That is prior recorded evidence, not a package build repeated here. [L1, L6, L7]

**Recommendation:** for Wi-Fi-first packaging, reassess whether usbmuxd must remain mandatory; the current package requires it but Wi-Fi code does not use it. Verify actual Arch package names and required shared-library/build dependencies in a clean package build rather than copying README prerequisites blindly. Separately disclose matching Hyprland/FFmpeg support. No AUR availability, binary release, or marketplace eligibility has been established by this research.

## 3. Process lifecycle, hot reload, and safe removal

### Established behavior

- **Documented:** Omarchy runs one Quickshell shell per graphical session. Plugins live inside it; do not launch another Quickshell instance. Non-kept panels/overlays/menus load on demand. Enabled services load independently of a visible popup. Files under the user plugin directory trigger hot reload; `omarchy-shell shell rescanPlugins` forces it. `omarchy-restart-shell` replaces the shell process. [O0–O2]
- **Source-verified:** `keepLoaded: true` services are retained during plugin reload, receive updated manifest/facade bindings, and do not pick up their own changed QML until shell restart. Disable, removal, or loss of the service entry point destroys the service even when kept. No asynchronous “await backend cleanup before destroying this plugin” contract was found in `_syncServices`/reload handling. [O5]
- **Documented and source-verified:** `Quickshell.Io.Process` provides argument-vector execution, stdout/stderr parsers, PID, signals, and exit notifications. `running = false` means SIGTERM. In v0.3.1 its destructor calls `QProcess::kill()` on the running child. `startDetached()` avoids tracking/termination but loses `running`, output tracking, and automatic ownership. [Q1, Q2]
- **Local:** the sender listens to `tokio::signal::ctrl_c()` and normally calls `runtime.shutdown()`. There is no SIGTERM handler in inspected sender code. Drop-based best-effort cleanup cannot run after SIGKILL. Its next-start ledger sweep helps recovery, but is not immediate cleanup after disabling/removing a plugin. [L2, L3]
- **Local:** there is no process-wide singleton lock in the startup/state path. The ledger's PID is explicitly diagnostic. `plan_sweep()` removes matching recorded virtual outputs without checking whether their original sender is still alive. Launching a second sender can therefore interfere with the first before creating its own output. This matters both for bar instances on multiple monitors and an existing CLI session. [L2, L3, L5]

### Implications and recommendation

**Do not promise** that `keepLoaded`, `Component.onDestruction`, a Rust `Drop`, or sending SIGINT immediately before object destruction makes arbitrary shell teardown graceful. The destructor can kill the process before asynchronous cleanup finishes. Merely adding SIGTERM is necessary for normal stop, but does not solve SIGKILL. Two further Quickshell facts sharpen this: `running = false` only calls `terminate()` and returns, with **no timeout and no SIGTERM→SIGKILL escalation**, and `running` stays true until the child actually exits, so a backend that ignores SIGTERM runs indefinitely unless the controller applies its own stop timeout and `signal(9)`. Separately, a `FailedToStart` (missing or non-executable binary) emits `runningChanged` but **never `exited`**, so backend-absent detection cannot hang off the exit signal. [O5, Q1, Q2, L3]

1. Put control in one service under the same plugin ID, not in each visual widget. Set `allowMultiple: false`, and still guard the Rust process against duplicate starts: bars can have per-monitor instances even with one configured widget. [O6, O7]
2. Add explicit backend start/state/stop semantics and SIGTERM cleanup. Normal Disconnect should wait for confirmed shutdown/output removal before reporting success. Represent reconnecting/sleeping separately from “connected.” [L2, L3]
3. **For a local UI prototype only**, a retained QML service owning `Process` can exercise connect/status/disconnect if the user disconnects before disable/restart. Label that teardown limitation; it is not production acceptance.
4. **For a shippable plugin, prefer independent user-session backend supervision**, with a narrow same-user control/status channel and a bounded controller lease/connection-loss cleanup policy. The backend must not be an untracked forever-running detached command. A user systemd service is one candidate, not a facility Omarchy installs for the plugin. If selected, explicitly install/remove its unit, pass the correct Wayland/Hyprland session environment, and define shell-restart, disable, logout, crash, and lease-expiry behavior. This design requires an implementation/validation decision; this note does not assert that systemd alone handles plugin-disable cleanup.
5. Require a singleton lock before stale cleanup, owner-scoped runtime IPC, bounded retries/stop timeouts, and a safe recovery operation for ledger-owned virtual outputs. Retain unrelated outputs/workspaces. Backend state reconciliation after shell reconnection must precede enabling Connect.

**Unknown / needs validation:** exact desired UX on full shell restart (continue briefly and reattach, or terminate) and lease grace; graceful removal if Omarchy forcibly unloads QML; installed-build behavior under process death; service environment propagation; multi-session scope. Resolve these with lifecycle tests, not optimistic UI labels.

## 4. Settings, status, receiver discovery, and shell integration

### Available integration surface

**Documented / source-verified:** host entry points may declare `omarchyPath`, `shell`, `manifest`, `pluginRegistry`, and `barWidgetRegistry`. Third-party code receives scoped facades, not the full trusted host. An ordinary plugin can look up its **own** service and control its own lifecycle; it cannot simply ask for arbitrary built-in services. Precisely: the facade's `firstPartyServiceFor` returns the plugin's own service, or, for full replacement-bar plugins only, a narrow proxy from a fixed set (`omarchy.idle`, `omarchy.media`, `omarchy.nightlight`, `omarchy.notifications`). Third-party services are created with a `null` parent to block object-tree traversal. A third-party replacement bar further removes live-service access from hosted widgets, so assume the built-in bar for v1 and verify/degrade gracefully elsewhere. Do not copy the built-in media widget's `firstPartyServiceFor("omarchy.media")` access unchanged. [O1, O5, O6, O8]

Widgets receive `bar`, `moduleName`, and `settings`; the base widget offers `setting(name, fallback)`. Metadata includes `barWidget.defaults`, `schema`, `defaultSection`, and `allowMultiple`. Persistent widget settings live **inline** in the shell's layout entry in `~/.config/omarchy/shell.json`, not an invented `config` sub-object. Use the scoped `shell.updateEntryInline(ownId, completeSettings)` path. Source inspection shows it **replaces the non-ID entry fields**, rather than merging a partial patch; preserve the complete settings object when updating one field. Service instantiation does not inject a widget `settings` object, so explicitly pass/configure validated settings from the widget/controller rather than assuming it appears on `Service.qml`. [O1, O5, O7, O8]

Useful documented inspection/control routes (reference only; not run here): [O0, O1]

```text
omarchy plugin validate <folder>
qmllint -I "$OMARCHY_PATH/shell" <QML files>
omarchy plugin list --json
omarchy-shell shell summon <id> '{}'
omarchy-shell shell hide <id>
omarchy-shell shell call <id> <method> <arg>
qs log -p "$OMARCHY_PATH/shell" --tail 100
```

Shell plugin `enabled` status is **not** sender connection status. `call` invokes methods on an already-loaded **panel, overlay, or menu** entry point (`callIfLoaded` walks `panelLoaders` only); it does **not** reach bar widgets or services, so a `service` + `bar-widget`-only plugin is unreachable through it, and it does not supply a generic Rust process API. A plugin-specific IPC target therefore needs either a `panel` kind or a Quickshell `IpcHandler`; neither is needed just to obtain discovery data. No dedicated OpenDisplay/device-discovery host API was found in these references; backend discovery is the natural seam. [O1, L2, L4]

### Current sender versus required UI contract

| Concern | Local fact | Recommendation |
|---|---|---|
| Discovery | `--list` prints tab-delimited Wi-Fi and USB rows, plus tracing diagnostics; errors can be logged while list returns success. Wi-Fi browse uses `mdns-sd`, then `avahi-browse` fallback | Add bounded, versioned `--list --json` or equivalent API, separate diagnostics from data, preserve per-transport error/empty distinction |
| Selection | `--host` can explicitly select an address; auto mode tries USB first, then the first discovered Wi-Fi socket; `--usb-udid` exists | Require explicit receiver choice for v1; pass an argument vector, not interpolated shell text; do not silently switch receiver on reconnect |
| Identity | Discovery TXT ID/pv are optional; human name is display-only; USB/install-ID association is recorded only after observing `hello.id` | Display identity/address/protocol clearly; do not treat an mDNS name or TXT UUID as authentication; verify post-hello identity against selection |
| Status | CLI tracing, internal session states, encoder/PHONE-STATS diagnostics exist; no public structured status/control endpoint | Emit a stable machine protocol with starting/discovering/connecting/streaming/sleeping/retrying/stopping/error, selected identity, output, encoder, dimensions, and last error |
| Settings | CLI has transport, host/port, encoder, fps, scale, position/alignment, bitrate, cursor, USB UDID; backend persists per-device layout | Expose selected receiver, position/scale, auto/NVENC/x264 and modest fps/bitrate controls; define whether shell overrides or backend remembered layout wins; preserve standalone CLI behavior |
| Stop | SIGINT is supported; SIGTERM is not; no `status`/`stop` command | Add supervised graceful stop and readiness/readback; do not parse “receiver connected” as proof frames were delivered |

Sources: [L2–L5, L8].

**Recommendation:** keep last-used non-secret preferences in shell settings, ephemeral connection/status outside `shell.json`, and backend-owned layout/output recovery in its existing state store until a deliberate migration. Render peer names/errors as plain text and validate lengths. Scans should be on demand or bounded, not continuously launched from every monitor widget. Audit timeout cleanup of discovery subprocesses before frequent polling: `browse_avahi()` times out `wait_with_output()` without an explicit kill-on-drop setting; a timeout must not be assumed to terminate the child. [L4]

## 5. Publication requirements and security boundaries

### Submission/distribution checklist

**Documented / source-verified requirements:** [M1–M6]

- Public GitHub repository root, one root plugin manifest, root README with install/removal instructions, license, documented external dependencies and setup.
- Globally unique permanent lowercase ID outside `omarchy.*`; no symlinks; valid safe entry points; include `author` and `description` even though the local CLI is more permissive.
- Owner has rights to code and preview assets; no overwriting user config without explicit consent.
- One category, one to three allowed tags. **Recommendation:** category `Hardware`, tags `bar`, `hyprland`, `quickshell` (all currently allowed).
- Optional root preview `png`, `jpg`, `jpeg`, `webp`, or `avif`; current limits 50 MB / 40 megapixels; marketplace strips metadata and optimizes it.
- Exact-commit compatibility validation + static Automated Security Baseline; current bot report followed by explicit authorized-maintainer `approved-and-verified` approval and a fresh matching scan. A basic “listing approved” claim is insufficient.
- Dependency/service/manual setup must be disclosed by the author through the checklist item and the free-form maintainer notes. `manual-setup` is a **maintainer-applied** label (read by `approve-submission.yml`, written to the catalog as `installation.mode: "manual"`), not an author obligation; no active registry entry carried manual mode at the snapshot. Do not advertise plain plugin-add as completing backend installation.
- Updates to the verified snapshot use the newer-upstream verification/update workflow and an exact full SHA. Merely pushing a tag/branch does not confer verification on new code.

**Critical distribution distinction:** the listing's approved SHA and the installed checkout are separate. Current Omarchy add/update commands obtain mutable upstream HEAD and do not accept the marketplace's exact commit. Verify the installed revision before enabling; neither a marketplace badge nor a release tag closes that gap automatically. [M3, M5]

No repository, release, issue, listing, or pull request was published by this investigation. Future submission requires explicit owner approval; this research authorization is not submission authorization.

### Security specifics for Sidecarchy

1. **Unsandboxed shell code.** Facades reduce accidental direct access to privileged host services, but do not make plugins a sandbox. Visual QML shares a reachable scene hierarchy. Marketplace checks are neither a security audit nor a safety guarantee. Keep capture/encoding/native crashes in the external Rust process; QML should be small and nonblocking. [O1, O8, M3]
2. **Sensitive display/input access.** Local sender creates virtual outputs over Hyprland IPC, captures with Wayland rather than portal consent, and injects virtual-pointer input. Installing this plugin should explicitly explain desktop video exposure and remote input. Do not describe it as a harmless status-only widget. [L1–L3, L8]
3. **Network trust is not pairing.** Inspected Wi-Fi code dials plain TCP; there is no TLS wrapper or peer-authentication handshake in the examined transport/session path. mDNS discovery is not authenticated. An explicit selected receiver reduces accidental connection but does not cryptographically authenticate it. Limit v1 guidance to trusted networks and do not promise confidential/authenticated Wi-Fi transport without receiver-compatible protocol changes. USB pairing with iOS is a different boundary. [L2, L4, L8]
4. **No routine root runtime.** Run as the graphical-session user; never introduce broad sudoers, privileged PID handling, or automatic root installers. A narrow backend control socket should be under an owner-only `$XDG_RUNTIME_DIR` location, not a predictable shared `/tmp` PID file. No need for a new network-facing control server. [M3; recommendation]
5. **Review includes native code.** Current marketplace scanner's recognized text extensions do **not** include `.rs`; ordinary non-executable `src/*.rs` files are not automatically covered unless forced by another scope rule. It includes `.toml`, QML/scripts, extensionless/executable files and manifest entry points. Thus a baseline result cannot substitute for Rust code/security review. Bundled ELF/PE/Mach-O detection records a review capability, not a review of binary behavior. [M3, M8]
6. **Supply chain and licensing.** Preserve GPL-3.0-only licensing and corresponding-source obligations when distributing backend binaries; audit copied QML/assets for their own license compatibility and credit. Pin external build inputs, document native ABI expectations, and do not use download-to-shell setup. GPL packaging here is a source observation/recommendation, not a legal compliance audit. [L1, L6, M2, M3]

## 6. Concrete gaps and proposed scope boundary

### Before calling it shippable

| Gap | Why it is release-relevant | Evidence |
|---|---|---|
| No manifest/QML/plugin lifecycle today | Current project is a Rust CLI, not yet an Omarchy plugin | Repository inventory; [L1, L2] |
| No backend package/source installation completed through the intended published URL | Plugin-add cannot build/install the binary; fresh-user installation is not established | [O1, L6, L7] |
| SIGTERM/SIGKILL teardown mismatch | Disable/reload can leave an output and interrupt capture without normal cleanup | [Q1, Q2, L2, L3] |
| No singleton guard before stale sweep | A second sender may remove the first sender's managed virtual output | [L2, L5] |
| No stable discovery/status/control API | UI cannot reliably distinguish discovery failure, connecting, streaming, sleep, error, or clean stop | [L2, L4, L8] |
| First-advertisement auto-selection | Wrong-device/privacy risk; reconnect may select another discovered endpoint | [L2, L4] |
| No proven production reload/disable/remove matrix | Prior sender acceptance is not plugin acceptance | [O0, L7] |
| Backend/Omarchy version compatibility not specified | This code targets Hyprland 0.56.2's Lua monitor rules and FFmpeg 9; “any Omarchy” is not established | [L1, L3, L6] |

### Minimal useful release (recommendation)

- Existing OpenDisplay iOS app unchanged; one Wi-Fi receiver, explicitly selected; no default auto-connect or automatic receiver substitution.
- Sidecarchy UI in the built-in Omarchy bar, themed via Omarchy components, compact status + panel; one retained controller, not another Quickshell process.
- Explicit separate backend installation, compatibility check, structured discovery/status and graceful supervised connection lifecycle.
- Existing output placement, scale, rotation and pointer behavior; NVENC/x264 only, 30-fps default/target, no 60-fps claim. Start with a small settings surface rather than every diagnostic CLI flag.
- Preserve existing state paths and wire compatibility; establish clean disconnect, duplicate-start protection, shell restart/reload/disable/removal recovery and safe failure if backend absent.
- Manual setup is acceptable if accurately documented and reviewed. It is preferable to a misleading “one-command install” that hides a native build or root changes.

### Later, not blockers for a clearly Wi-Fi-first release

- USB attach detection, usbmuxd lifecycle, pairing diagnostics, app-port refusal guidance, USB/Wi-Fi identity deduplication and promotion. Local validation says USB was blocked **before** app-port testing because no Apple USB device appeared, usbmuxd was inactive, and the socket absent; it is not a proven USB sender failure or success. [L7]
- Performance work: GPU/zero-copy capture/conversion and higher sustained frame rates, not merely raising a setting. Prior benchmark reports **26.3 fps** capture + production conversion at 2732×2048 despite requesting 60 fps, below the project's ≥55-fps promotion threshold. This is historical local benchmark evidence, not a measurement repeated here, and a 30-fps cap is not a guarantee of 30 delivered fps. [L7]
- VA-API hardware-frame upload, multi-device sessions, unattended auto-connect, custom replacement-bar compatibility, broad non-NVIDIA hardware certification, and authentication/encryption requiring receiver support. [L1, L2, O1; recommendations]

### Acceptance still needed

Validate future QML/manifest without loading first, then test with explicit user consent: click/Escape/summon/hide, multiple monitors without duplicate sender, missing/incompatible backend, bad receiver, disconnect during startup, receiver sleep/reconnect/closing, shell hot reload, full restart, disable/re-enable, removal while connected, SIGTERM and forced-death recovery, and clean package installation/removal. Confirm monitor/workspace identity/geometry and ledger state before/after; do not use process exit alone as success. [O0; recommendation]

**Existing evidence, not re-tested here:** `docs/VALIDATION.md` records real Wi-Fi display delivery and user-observed rotation, touch/drag alignment, Pencil, and lock/wake resume, with 178 automated tests passing after the capture-worker fix. Scrolling/performance acceptance and workspace restoration across lock/wake remained unverified. Do not promote those observations into instrumented latency, USB, or packaged-plugin acceptance. [L7]

## Validation addendum — 2026-09-08, PDT

Every citation above was re-checked against the pinned commits and the local
tree by an independent pass. Read-only: no plugin, shell, or system state was
changed. All pinned commits resolved directly with no fallback. Marketplace
`main` had advanced to `9d4c133` (~37 min after the snapshot) but every cited
file was byte-identical. Local environment re-confirmed: Omarchy
`4.0.0.alpha`, Quickshell `0.3.1` (Arch), `omarchy` / `omarchy-shell` /
`quickshell` / `qs` present.

| Source group | Claims checked | Confirmed | Partial | Contradicted |
|---|---|---|---|---|
| Omarchy shell [O0–O8] @ `1489450` | 16 | 14 | 2 | 0 |
| Marketplace [M1–M8] @ `e559c50` | 15 | 14 | 1 | 0 |
| Quickshell [Q1–Q2] | 6 | 6 | 0 | 0 |
| Local repository [L1–L8] | ~25 | 25 | 0 | 0 |

Corrections applied in place during this pass:

1. develop.html/publish.html do not link the verification or security
   documents (§Evidence labels).
2. The built-in media `BarWidget.qml` does not implement the
   `opened`/`open()`/`close()` summon contract; `panels/audio` does (§1).
3. `omarchy-shell shell call` reaches panel/overlay/menu loaders only, not
   bar widgets or services (§4).
4. `manual-setup` is a maintainer-applied label, not an author disclosure
   step (§5).

Nuances added: Quickshell has no stop timeout or SIGTERM→SIGKILL escalation
and `FailedToStart` never emits `exited` (§3); runtime-vs-CLI validation
asymmetry (§1); exact facade `firstPartyServiceFor` boundary and `null`
service parent (§4); marketplace selective-enforcement hard-block set,
`Cargo.toml` scan scope, and scan limits (§2).

Trivia not changed: preview limit is 50 MiB in code; `omarchy plugin remove`
has three cases (symlink unlink, `.git` removal, backup); nearest registry ID
is `io.github.mtolhuys.sidecar`; no `sidecarchy` or `opendisplay` occurrence.

Local re-verification highlights: SIGINT-only handling at `main.rs`
168/194/222/238; no lock/singleton/pidfile in `state.rs`, `runtime.rs`, or
`main.rs`; `sweep_stale` runs before `Runtime::start`; `browse_avahi` has no
`kill_on_drop(true)`; USB↔install-ID association recorded only in `on_hello`
(`runtime.rs:556`); no TLS crate in `Cargo.toml`; `select_backend` keeps
VA-API fail-closed; `VALIDATION.md` figures (178→180 tests, 26.3 fps at a
requested 60, ≥55 threshold, USB blocked pre-app-port, PKGBUILD staged but
unpublished) match verbatim.

## Sources

### Official Omarchy references and inspected source

- **[O0]** [Develop a Custom Plugin](https://plugins.omarchy.org/develop.html), official entry point (page updated 2026-08-13).
- **[O1]** [Omarchy shell README, pinned](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/README.md): manifest, install, trust, IPC, persisted state, reload.
- **[O2]** [Plugin reference, pinned](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/plugins/README.md): kinds, service/media examples, discovery and menu integration.
- **[O3]** [CLI validator](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/bin/omarchy-plugin-validate) and [PluginRegistry.qml](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/services/PluginRegistry.qml): exact validation/enable/path behavior.
- **[O4]** Installer source: [add](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/bin/omarchy-plugin-add), [update](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/bin/omarchy-plugin-update), [remove](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/bin/omarchy-plugin-remove).
- **[O5]** [shell.qml](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/shell.qml): `ensureService`, `_syncServices`, `serviceKeepLoaded`, `unloadPluginServices`, `pluginShellFor`, `updateEntryInline`.
- **[O6]** Media example: [manifest](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/plugins/services/media/manifest.json), [widget](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/plugins/services/media/BarWidget.qml).
- **[O7]** [Bar README](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/plugins/bar/README.md) and [BarWidget.qml base](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/Ui/BarWidget.qml): settings, theme, per-monitor widgets.
- **[O8]** Scoped APIs: [PluginShellApi.qml](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/services/PluginShellApi.qml), [PluginRegistryApi.qml](https://github.com/omacom/omarchy/blob/148945000fa5bea240864fde9ab551df49f16da6/shell/services/PluginRegistryApi.qml).

### Marketplace policy, distribution, and validation

- **[M1]** [Publish your plugin](https://plugins.omarchy.org/publish.html), official summary (page updated 2026-08-20).
- **[M2]** [SUBMISSION.md, pinned](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/SUBMISSION.md): repository/identity/metadata requirements and owner approval.
- **[M3]** [SECURITY.md, pinned](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/SECURITY.md): exact-commit baseline, findings, capabilities, limits, selective enforcement, mutable installation boundary.
- **[M4]** [Marketplace README, pinned](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/README.md): links to authoritative submission/security/verification guides and notices.
- **[M5]** [VERIFICATION.md, pinned](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/VERIFICATION.md): new/update approval, verification status, manual setup presentation, installation trust boundary.
- **[M6]** [build-catalog.mjs](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/scripts/build-catalog.mjs), `validateManifest` / `validateManifestFiles`; [validate-submission.mjs](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/scripts/validate-submission.mjs), ID uniqueness and snapshot metadata.
- **[M7]** [registry.json, pinned](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/registry.json): active/history/retired identity snapshot searched for Sidecarchy.
- **[M8]** [security-baseline-scope.mjs](https://github.com/omacom/omarchy-plugin-marketplace/blob/e559c5093931dabcc5c7ac78e075ae0646bfe98a/scripts/security-baseline-scope.mjs): `scannedExtensions`, exclusions, executable/forced-entry scope.

### Quickshell process contract

- **[Q1]** [Process API v0.3.0](https://quickshell.org/docs/v0.3.0/types/Quickshell.Io/Process/): command arrays, signals, output, detached lifetime.
- **[Q2]** [Process source v0.3.1](https://github.com/quickshell-mirror/quickshell/blob/v0.3.1/src/io/process.cpp): destructor kills child; `setRunning(false)` terminates; detached execution loses tracking.

### Local repository evidence (relative to this note)

- **[L1]** [Cargo.toml](../Cargo.toml), [README.md](../README.md), [LICENSE](../LICENSE): package/dependencies/branding, documented targets, current user setup.
- **[L2]** [src/main.rs](../src/main.rs): `list_receivers`, `dial_once`, `run_session_loop`, `main`; [src/config.rs](../src/config.rs): options and device preferences.
- **[L3]** [src/runtime.rs](../src/runtime.rs): shutdown/capture/output/sweep; [src/compositor/hypr/mod.rs](../src/compositor/hypr/mod.rs): output guard; [src/compositor/hypr/ctl.rs](../src/compositor/hypr/ctl.rs): session environment and monitor IPC.
- **[L4]** [src/transport/mdns.rs](../src/transport/mdns.rs), [tcp.rs](../src/transport/tcp.rs), [usbmux.rs](../src/transport/usbmux.rs): discovery, plain transport, USB/list/name handling.
- **[L5]** [src/state.rs](../src/state.rs): output ledger, diagnostic PID, `plan_sweep`, observed device associations; [src/config.rs](../src/config.rs): per-device preferences path.
- **[L6]** [packaging/arch/PKGBUILD](../packaging/arch/PKGBUILD), [.github/workflows/ci.yml](../.github/workflows/ci.yml): current package and CI surface.
- **[L7]** [docs/VALIDATION.md](VALIDATION.md): existing automated, physical Wi-Fi, performance, USB, and packaging evidence; not rerun here.
- **[L8]** [src/session.rs](../src/session.rs), [src/telemetry.rs](../src/telemetry.rs), [src/input/pointer.rs](../src/input/pointer.rs): internal state/telemetry and virtual input.
