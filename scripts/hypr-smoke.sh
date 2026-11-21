#!/usr/bin/env bash
#
# hypr-smoke.sh — prove the Hyprland output-lifecycle assumptions this project
# depends on, on whatever Hyprland is actually running (PLAN M2).
#
# It answers, in order:
#
#   1. Does `hyprctl output create headless <name>` preserve the requested name?
#      (The local `output --help` omits the optional name argument even though
#      the documentation includes it. Everything else in M2 branches on this.)
#   2. Does a pre-create `hl.monitor` rule beat the user's catch-all rule?
#   3. Does `hl.monitor` change the mode in place, i.e. is rotation a resize
#      rather than a destroy/recreate?
#   4. Does `hyprctl reload` move the output? (Runtime rules do not survive a
#      reload, so this is expected to fail until the daemon re-applies.)
#   5. Which workspaces does the compositor migrate when the output is removed?
#      (M7 restore depends on the answer.)
#
# It is read-mostly: the only thing it creates is one headless output with a
# clearly-marked name, and it removes that output on every exit path.
#
# Usage:
#   scripts/hypr-smoke.sh              # run every check
#   scripts/hypr-smoke.sh --keep       # leave the output behind for poking at
#   scripts/hypr-smoke.sh --no-reload  # skip the `hyprctl reload` check
#
# Exit status is 0 when every check produced a definite answer, 1 otherwise.
# A FAIL on check 4 is expected and reported as informational.

set -uo pipefail

NAME="OD-smoke"
MODE_W=2732
MODE_H=2048
SCALE=2
KEEP=0
DO_RELOAD=1
FAILURES=0

for arg in "$@"; do
  case "$arg" in
    --keep) KEEP=1 ;;
    --no-reload) DO_RELOAD=0 ;;
    -h|--help) sed -n '2,30p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done

bold() { printf '\033[1m%s\033[0m\n' "$*"; }
pass() { printf '  \033[32mPASS\033[0m %s\n' "$*"; }
fail() { printf '  \033[31mFAIL\033[0m %s\n' "$*"; FAILURES=$((FAILURES + 1)); }
info() { printf '  \033[36mINFO\033[0m %s\n' "$*"; }

need() {
  command -v "$1" >/dev/null 2>&1 || { echo "missing required command: $1" >&2; exit 2; }
}
need hyprctl
need python3

if [[ -z "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]]; then
  echo "HYPRLAND_INSTANCE_SIGNATURE is unset; run this inside a Hyprland session" >&2
  exit 2
fi

SOCK2="${XDG_RUNTIME_DIR}/hypr/${HYPRLAND_INSTANCE_SIGNATURE}/.socket2.sock"
WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/hypr-smoke.XXXXXX")"

cleanup() {
  if [[ $KEEP -eq 0 ]]; then
    hyprctl output remove "$NAME" >/dev/null 2>&1 || true
    # If the name was not preserved, remove whatever we actually created.
    if [[ -n "${CREATED_NAME:-}" && "${CREATED_NAME}" != "$NAME" ]]; then
      hyprctl output remove "$CREATED_NAME" >/dev/null 2>&1 || true
    fi
  else
    info "left ${CREATED_NAME:-$NAME} in place (--keep)"
  fi
  rm -rf "$WORKDIR"
}
trap cleanup EXIT INT TERM

# --- helpers ----------------------------------------------------------------

# names: one monitor name per line
names() { hyprctl -j monitors all | python3 -c '
import json,sys
for m in json.load(sys.stdin): print(m["name"])'; }

# geom <name> -> "WxH@X,Y scale S transform T" or "missing"
geom() { hyprctl -j monitors all | python3 -c '
import json,sys
want=sys.argv[1]
for m in json.load(sys.stdin):
    if m["name"]==want:
        print("%dx%d@%d,%d scale %g transform %d" % (
            m["width"], m["height"], m["x"], m["y"], m["scale"], m["transform"]))
        break
else:
    print("missing")' "$1"; }

# workspaces_on <name> -> space separated workspace names
workspaces_on() { hyprctl -j workspaces | python3 -c '
import json,sys
want=sys.argv[1]
print(" ".join(w["name"] for w in json.load(sys.stdin) if w["monitor"]==want))' "$1"; }

rule() {
  local out="$1" mode="$2" pos="$3" scale="$4"
  hyprctl eval "hl.monitor({output=\"${out}\", mode=\"${mode}\", position=\"${pos}\", scale=${scale}})"
}

# Rightmost logical edge of the current layout, for a plausible position.
right_edge() { hyprctl -j monitors all | python3 -c '
import json,sys
mons=[m for m in json.load(sys.stdin) if not m.get("disabled")]
print(max((m["x"]+round(m["width"]/m["scale"]) for m in mons), default=0))'; }

# --- 0. environment ---------------------------------------------------------

bold "0. Environment"
info "$(hyprctl version | head -1)"
if hyprctl output --help 2>&1 | grep -q 'create <backend>'; then
  info "local 'hyprctl output --help' documents: $(hyprctl output --help 2>&1 | grep -m1 usage:)"
fi
if hyprctl -j monitors all | grep -q "\"name\": \"$NAME\""; then
  info "a stale $NAME exists; removing it first"
  hyprctl output remove "$NAME" >/dev/null 2>&1 || true
  sleep 0.5
fi

POS_X="$(right_edge)"
POS="${POS_X}x0"
info "planned position: $POS (right of the current layout)"

# Start the event recorder before touching anything.
if [[ -S "$SOCK2" ]]; then
  python3 - "$SOCK2" "$WORKDIR/events.txt" <<'PY' &
import socket, sys
sock, out = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX)
s.connect(sock)
with open(out, "wb", buffering=0) as f:
    while True:
        data = s.recv(65536)
        if not data:
            break
        f.write(data)
PY
  EV_PID=$!
  trap 'kill $EV_PID 2>/dev/null; cleanup' EXIT INT TERM
  sleep 0.3
  info "recording events from .socket2.sock"
else
  EV_PID=""
  info "no event socket at $SOCK2; skipping event assertions"
fi

BEFORE="$(names)"

# --- 1. name preservation ---------------------------------------------------

bold "1. Does 'output create headless <name>' preserve the name?"
rule "$NAME" "${MODE_W}x${MODE_H}@60" "$POS" "$SCALE" >/dev/null
if ! hyprctl output create headless "$NAME" | grep -qi '^ok'; then
  fail "hyprctl output create headless $NAME did not answer ok"
  exit 1
fi
sleep 1

AFTER="$(names)"
NEW="$(comm -13 <(echo "$BEFORE" | sort) <(echo "$AFTER" | sort) | tr '\n' ' ' | xargs || true)"
if echo "$AFTER" | grep -qx "$NAME"; then
  CREATED_NAME="$NAME"
  pass "requested name preserved (created: $NAME)"
  info "the daemon can rely on the OD-* naming path"
elif [[ -n "$NEW" ]]; then
  CREATED_NAME="$(echo "$NEW" | awk '{print $1}')"
  fail "name NOT preserved; compositor assigned '$CREATED_NAME'"
  info "the daemon must use the monitor-set-diff fallback and accept one reflow"
  rule "$CREATED_NAME" "${MODE_W}x${MODE_H}@60" "$POS" "$SCALE" >/dev/null
  sleep 0.5
else
  fail "no new monitor appeared at all"
  exit 1
fi

# --- 2. pre-create rule beats the catch-all ---------------------------------

bold "2. Did the pre-create rule beat any catch-all monitor rule?"
GEOM="$(geom "$CREATED_NAME")"
info "readback: $GEOM"
if [[ "$GEOM" == "${MODE_W}x${MODE_H}@${POS_X},0 scale ${SCALE}"* ]]; then
  pass "mode, position and scale are exactly as requested"
else
  fail "readback does not match the requested rule (a catch-all rule may have claimed it)"
fi

# --- 3. rotation is an in-place resize --------------------------------------

bold "3. Does hl.monitor rotate in place without recreating the output?"
ID_BEFORE="$(hyprctl -j monitors all | python3 -c '
import json,sys
want=sys.argv[1]
print(next((m["id"] for m in json.load(sys.stdin) if m["name"]==want), "?"))' "$CREATED_NAME")"
rule "$CREATED_NAME" "${MODE_H}x${MODE_W}@60" "$POS" "$SCALE" >/dev/null
sleep 1
GEOM_R="$(geom "$CREATED_NAME")"
ID_AFTER="$(hyprctl -j monitors all | python3 -c '
import json,sys
want=sys.argv[1]
print(next((m["id"] for m in json.load(sys.stdin) if m["name"]==want), "?"))' "$CREATED_NAME")"
info "rotated readback: $GEOM_R"
if [[ "$GEOM_R" == "${MODE_H}x${MODE_W}@"* && "$ID_BEFORE" == "$ID_AFTER" ]]; then
  pass "mode changed in place, monitor id unchanged ($ID_AFTER)"
else
  fail "rotation did not apply in place (id $ID_BEFORE -> $ID_AFTER)"
fi
rule "$CREATED_NAME" "${MODE_W}x${MODE_H}@60" "$POS" "$SCALE" >/dev/null
sleep 0.5

# --- 4. survival of a config reload -----------------------------------------

if [[ $DO_RELOAD -eq 1 ]]; then
  bold "4. Does the runtime rule survive 'hyprctl reload'?"
  hyprctl reload >/dev/null
  sleep 1.5
  GEOM_AFTER_RELOAD="$(geom "$CREATED_NAME")"
  info "post-reload readback: $GEOM_AFTER_RELOAD"
  if [[ "$GEOM_AFTER_RELOAD" == "$GEOM" ]]; then
    info "the rule survived; the daemon's configreloaded re-apply is belt-and-braces"
  else
    info "the rule did NOT survive (expected): the daemon MUST re-apply on configreloaded"
  fi
  rule "$CREATED_NAME" "${MODE_W}x${MODE_H}@60" "$POS" "$SCALE" >/dev/null
  sleep 0.5
  if [[ "$(geom "$CREATED_NAME")" == "$GEOM" ]]; then
    pass "re-applying the rule restores the geometry"
  else
    fail "re-applying the rule did not restore the geometry"
  fi
else
  bold "4. Config reload check skipped (--no-reload)"
fi

# --- 5. workspace migration on removal --------------------------------------

bold "5. Which workspaces migrate when the output is removed?"
WS_BEFORE="$(workspaces_on "$CREATED_NAME")"
info "workspaces on $CREATED_NAME before removal: ${WS_BEFORE:-<none>}"
if [[ $KEEP -eq 0 ]]; then
  hyprctl output remove "$CREATED_NAME" >/dev/null
  sleep 1
  if names | grep -qx "$CREATED_NAME"; then
    fail "$CREATED_NAME still present after 'output remove'"
  else
    pass "output removed cleanly"
    CREATED_NAME=""
  fi
else
  info "skipping removal (--keep)"
fi

# --- events -----------------------------------------------------------------

if [[ -n "$EV_PID" ]]; then
  sleep 0.5
  kill "$EV_PID" 2>/dev/null || true
  wait "$EV_PID" 2>/dev/null || true
  bold "Events observed"
  if [[ -s "$WORKDIR/events.txt" ]]; then
    grep -E '^(monitoradded|monitorremoved|configreloaded|moveworkspace)>>' "$WORKDIR/events.txt" \
      | sed 's/^/  /' || true
    for want in monitoradded monitorremoved; do
      if grep -q "^${want}>>" "$WORKDIR/events.txt"; then
        pass "saw $want"
      elif [[ $KEEP -eq 1 && "$want" == "monitorremoved" ]]; then
        info "no monitorremoved (--keep)"
      else
        fail "never saw $want on the event socket"
      fi
    done
    if grep -q '^moveworkspace>>' "$WORKDIR/events.txt"; then
      info "the compositor migrated workspaces; M7 restore is required"
    fi
  else
    fail "no events were recorded"
  fi
fi

# --- summary ----------------------------------------------------------------

bold "Summary"
if [[ $FAILURES -eq 0 ]]; then
  pass "every check produced the expected answer"
  exit 0
fi
fail "$FAILURES check(s) failed — see above before relying on the OD-* naming path"
exit 1
