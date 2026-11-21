# Omarchy session environment and user-service launch path

Type: research
Status: resolved
Blocked by: —
Map: ../map.md

## Question

How does Omarchy Quattro (pinned `148945000fa5bea240864fde9ab551df49f16da6`) launch its shell and make `HYPRLAND_INSTANCE_SIGNATURE`, `WAYLAND_DISPLAY`, and `XDG_RUNTIME_DIR` available: is there a `dbus-update-activation-environment` / `systemctl --user import-environment` step, and where? Would a `systemd --user` unit started by the shell inherit a usable Hyprland environment? What does Omarchy itself do for any first-party background helpers (e.g. idle, notifications)? Also note the local machine's Hyprland and FFmpeg package versions (read-only `pacman -Q`) for the compatibility disclosure.

Findings go to `research/02-omarchy-session-env.md`.

## Answer

Full findings with per-claim cites: [../research/02-omarchy-session-env.md](../research/02-omarchy-session-env.md)

1. **Shell launch:** SDDM → `uwsm start … Hyprland` (`wayland-wm@hyprland.desktop.service`) → `default/hypr/autostart.lua` `hl.exec_cmd("omarchy-launch-shell")` (bare, *not* `o.launch`/`uwsm-app`) → `systemd-cat -t omarchy-shell -- quickshell -n -p "$OMARCHY_PATH/shell"` in a bash relaunch loop. Verified locally: quickshell's cgroup is the compositor's `wayland-wm@hyprland.desktop.service`; it is a plain Hyprland child with no unit of its own.
2. **Env export:** two redundant steps — Hyprland core (`Compositor.cpp` v0.56.2 `startCompositor`: `systemctl --user import-environment … WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE …` + `dbus-update-activation-environment`, disabled only by `HYPRLAND_NO_SD_VARS`) and Omarchy's `autostart.lua` L3–4 (`import-environment $(env | cut -d= -f1)` + `dbus-update-activation-environment --systemd --all`). `XDG_RUNTIME_DIR` is manager-defined. Local `systemctl --user show-environment`: `HYPRLAND_INSTANCE_SIGNATURE`, `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR` all present. Hyprland runs `unset-environment` on exit.
3. **First-party helpers:** idle, lock, notifications, polkit, battery, media, nightlight are in-process Quickshell `service` plugins (`shell/plugins/README.md`); `autostart.lua` execs `monitor-watch`/`udiskie` via `uwsm-app`; display-needing daemons are user units with `WantedBy=/PartOf=graphical-session.target` + `ConditionEnvironment=WAYLAND_DISPLAY` (`omarchy-sleep-lock`, `omarchy-crash-watch`, `omarchy-fcitx5`, `bt-agent`, …, enabled by `install/user/first-run/enable-user-units.sh`); one-shot GUI spawns use `systemd-run --user … uwsm-app --` (`omarchy-launch-browser`).
4. **`systemd-run --user` from the shell:** service mode gets the *manager's* env block, not the caller's (`systemd-run(1)`: "clean and detached execution environment"; only `--scope` inherits the caller). On Omarchy that block already holds the three vars, so the transient sees them; shell-local vars need `--setenv`.
5. **Local:** hyprland 0.56.2-1, ffmpeg 2:9.0.1-4, quickshell 0.3.1-1, usbmuxd 1.1.1-4 (also uwsm 0.26.7-1, systemd 261.2-1); `/usr/share/omarchy/version` = `4.0.0.alpha` (package `omarchy-dev 4.0.0.r2004.gb71dcad-1`; `autostart.lua` and `omarchy-launch-shell` diff-identical to the pinned commit).
