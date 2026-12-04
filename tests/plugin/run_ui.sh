#!/bin/bash
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OMARCHY_SHELL="${OMARCHY_PATH:-/usr/share/omarchy}/shell"
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT

mkdir -p "$WORK/cfg"
for item in "$OMARCHY_SHELL"/*; do
  base=$(basename "$item")
  [[ $base == "shell.qml" ]] || ln -s "$item" "$WORK/cfg/$base"
done

cat > "$WORK/cfg/shell.qml" <<EOF
import QtQuick
import Quickshell

ShellRoot {
  FloatingWindow {
    visible: true
    implicitWidth: 420
    implicitHeight: 420
    Loader {
      anchors.fill: parent
      source: "file://$ROOT/tests/plugin/tst_ui.qml"
    }
  }
}
EOF

LOG="$WORK/quickshell.log"
env -u WAYLAND_DISPLAY -u DISPLAY -u QS_CONFIG_PATH -u QS_CONFIG_NAME -u QS_MANIFEST \
  QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software QT_QPA_PLATFORMTHEME= QT_STYLE_OVERRIDE= \
  timeout 20 quickshell -p "$WORK/cfg" --no-color >"$LOG" 2>&1 || true

grep -E 'UI_TEST_OK|UI_TEST_FAIL|UI_FAILURE|UI_TESTS_PASS|UI_TESTS_FAIL' "$LOG" || true

if grep -qE 'ReferenceError|TypeError|Binding loop|Unable to assign' "$LOG"; then
  echo "QML runtime errors detected:" >&2
  cat "$LOG" >&2
  exit 1
fi

if ! grep -q 'UI_TESTS_PASS' "$LOG" || grep -q 'UI_TEST_FAIL' "$LOG"; then
  echo "UI tests did not pass:" >&2
  cat "$LOG" >&2
  exit 1
fi
