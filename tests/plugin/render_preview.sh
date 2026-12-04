#!/bin/bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
STATE="${1:-streaming}"
OUT="${2:-$ROOT/preview.png}"
OMARCHY_PATH=$(realpath "${OMARCHY_PATH:-/usr/share/omarchy}")
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

THEME="$WORK/home/.local/state/omarchy/current/theme"
mkdir -p "$WORK/cfg" "$WORK/runtime" "$THEME"
chmod 700 "$WORK/runtime"
ln -s "$OMARCHY_PATH/themes/tokyo-night/colors.toml" "$THEME/colors.toml"
printf 'en\n' > "$WORK/language"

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
if ! env -u WAYLAND_DISPLAY -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS \
  -u QS_CONFIG_PATH -u QS_CONFIG_NAME -u QS_MANIFEST \
  -u QT_SCREEN_SCALE_FACTORS -u QT_AUTO_SCREEN_SCALE_FACTOR -u QT_DEVICE_PIXEL_RATIO \
  -u QT_ENABLE_HIGHDPI_SCALING -u QT_SCALE_FACTOR_ROUNDING_POLICY -u QT_FONT_DPI \
  HOME="$WORK/home" XDG_CONFIG_HOME="$WORK/home/.config" XDG_RUNTIME_DIR="$WORK/runtime" \
  XDG_CACHE_HOME="$WORK/home/.cache" XDG_STATE_HOME="$WORK/home/.local/state" XDG_DATA_HOME="$WORK/home/.local/share" \
  OMARCHY_PATH="$OMARCHY_PATH" OMARCHY_LANGUAGE_FILE="$WORK/language" \
  SIDECARCHY_PREVIEW_QML="$ROOT/tests/plugin/harness/Preview.qml" \
  SIDECARCHY_PREVIEW_STATE="$STATE" \
  SIDECARCHY_PREVIEW_OUTPUT="$WORK/preview.png" \
  QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_QPA_PLATFORMTHEME= QT_STYLE_OVERRIDE= \
  QT_SCALE_FACTOR=2 timeout 20 quickshell -p "$WORK/cfg" --no-color >"$LOG" 2>&1 \
  || ! grep -q PREVIEW_SAVED "$LOG" \
  || grep -qE 'ReferenceError|TypeError|Binding loop|Unable to assign' "$LOG"; then
  cat "$LOG" >&2
  exit 1
fi

read -r width height < <(sed -nE 's/^.*PREVIEW_SAVED ([0-9]+ [0-9]+)$/\1/p' "$LOG")
expected="$((width * 2))x$((height * 2))"
actual=$(magick identify -format '%wx%h' "$WORK/preview.png")
if [[ $actual != "$expected" ]]; then
  echo "Expected a 2× preview ($expected), got $actual." >&2
  exit 1
fi

if [[ $(stat -c %s "$WORK/preview.png") -ge $((512 * 1024)) ]]; then
  echo "The preview must be under 512 KiB." >&2
  exit 1
fi
mkdir -p "$(dirname "$OUT")"
install -m 644 "$WORK/preview.png" "$OUT"
echo "Preview ($STATE) saved to $OUT"
