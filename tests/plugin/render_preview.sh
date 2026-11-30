#!/bin/bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OMARCHY_PATH=$(realpath "${OMARCHY_PATH:-/usr/share/omarchy}")
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

THEME="$WORK/home/.local/state/omarchy/current/theme"
mkdir -p "$WORK/cfg" "$WORK/runtime" "$THEME"
chmod 700 "$WORK/runtime"
ln -s "$OMARCHY_PATH/themes/tokyo-night/colors.toml" "$THEME/colors.toml"

for item in "$OMARCHY_PATH/shell"/*; do
  base=$(basename "$item")
  [[ $base == "shell.qml" ]] || ln -s "$item" "$WORK/cfg/$base"
done

cat > "$WORK/cfg/shell.qml" <<'EOF'
import QtQuick
import Quickshell

ShellRoot {
  FloatingWindow {
    visible: true
    color: "transparent"
    implicitWidth: preview.implicitWidth
    implicitHeight: preview.implicitHeight
    Loader {
      id: preview
      anchors.fill: parent
      source: "file://" + Quickshell.env("SIDECARCHY_PREVIEW_QML")
    }
  }
}
EOF

LOG="$WORK/quickshell.log"
if ! env -u WAYLAND_DISPLAY -u DISPLAY -u QS_CONFIG_PATH -u QS_CONFIG_NAME -u QS_MANIFEST \
  HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home/.config" XDG_RUNTIME_DIR="$WORK/runtime" \
  XDG_CACHE_HOME="$WORK/home/.cache" XDG_STATE_HOME="$WORK/home/.local/state" \
  OMARCHY_PATH="$OMARCHY_PATH" SIDECARCHY_PREVIEW_QML="$ROOT/tests/plugin/harness/Preview.qml" \
  SIDECARCHY_PREVIEW_OUTPUT="$WORK/preview.png" \
  QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_QPA_PLATFORMTHEME= QT_STYLE_OVERRIDE= \
  QT_SCALE_FACTOR=1.25 timeout 20 quickshell -p "$WORK/cfg" --no-color >"$LOG" 2>&1 \
  || ! grep -q PREVIEW_SAVED "$LOG" \
  || grep -qE 'ReferenceError|TypeError|Binding loop|Unable to assign' "$LOG"; then
  cat "$LOG" >&2
  exit 1
fi

if [[ $(stat -c %s "$WORK/preview.png") -ge $((512 * 1024)) ]]; then
  echo "The preview must be under 512 KiB." >&2
  exit 1
fi
install -m 644 "$WORK/preview.png" "$ROOT/preview.png"
echo "Preview saved to $ROOT/preview.png"
