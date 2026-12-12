#!/usr/bin/env python3
"""File-scripted subprocesses and Unix socket peer for the isolated Seam 3 harness."""
import json
import os
import signal
import socket
import sys
import time
from pathlib import Path


STAGING = Path(os.environ["SIDECARCHY_TEST_DIR"])
SOCKET = Path(os.environ["XDG_RUNTIME_DIR"]) / "sidecarchy/control.sock"
CLEAN_EXIT = "Result=success\nExecMainCode=1\nExecMainStatus=0\n"
TEST_PAIR_URI = (
    "sidecarchy://pair?v=1&sid=test-sender-01"
    "&sfp=xqRfj6KFR_jWV771835IYLqcI7eJFiraxeqGyxH7WG0"
    "&tok=AAECAwQFBgcICQoLDA0ODw"
)


def event(kind, value):
    with (STAGING / "events").open("a") as log:
        log.write(json.dumps([kind, value]) + "\n")


def config():
    return json.loads((STAGING / "config.json").read_text())


def file_text(name, default=None):
    try:
        return (STAGING / name).read_text()
    except FileNotFoundError:
        return default


def emit(doc):
    print(json.dumps(doc), flush=True)
    return 0


def wait_for_gate(path, seconds):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if path.exists():
            return True
        time.sleep(0.01)
    return False


def hello(proto=1, features=None):
    features = ["usb"] if features is None else features
    version = "0.1.1-test" if "wifi" in features else "0.2.0-test"
    return dict(type="hello", proto=proto, backend_version=version, pid=os.getpid(), features=features)


def backend(args):
    settings = config()
    if args == ["--capabilities", "--json"]:
        if settings.get("caps") == "broken":
            print("not-json")
            return 0
        if settings.get("caps") == "nonzero":
            emit(hello())
            return 2
        if settings.get("caps") == "blocked":
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            time.sleep(60)
        if settings.get("caps") == "overflow":
            signal.signal(signal.SIGTERM, signal.SIG_IGN)
            print("x" * 150000, flush=True)
            time.sleep(60)
        return emit(hello(settings.get("proto", 1), settings.get("caps_features")))
    if args[:2] == ["--list", "--json"]:
        if "wifi" in (settings.get("caps_features") or []):
            # A Wi-Fi-capable (0.1.1) binary rejects --usb-only during argument parsing.
            print("error: unexpected argument '--usb-only' found", file=sys.stderr)
            return 2
        wifi = settings.get("proto") == 2 and "wifi-mtls" in settings.get("caps_features", [])
        if args != ["--list", "--json", "--wifi-mtls" if wifi else "--usb-only"]:
            raise SystemExit(f"unexpected backend arguments: {args}")
        if settings.get("scan_gate"):
            event("scan-blocked", None)
            if not wait_for_gate(STAGING / "scan-release", 7):
                return 1
        doc = dict(schema=1, receivers=settings.get("receivers", []),
                   errors=dict(wifi=settings.get("wifi_error"), usb=None))
        if settings.get("split_list_ascii"):
            raw = (json.dumps(doc, ensure_ascii=True) + "\n").encode("ascii")
            token = b"\\u00e9" if b"\\u00e9" in raw else b"\\u2019"
            cut = raw.index(token) + 3
            sys.stdout.buffer.write(raw[:cut])
            sys.stdout.buffer.flush()
            time.sleep(0.05)
            sys.stdout.buffer.write(raw[cut:])
            sys.stdout.buffer.flush()
            return 0
        return emit(doc)
    if args == ["--recover", "--json"]:
        if settings.get("recover_exit", 0):
            return settings["recover_exit"]
        return emit(dict(schema=1, **(dict(removed=[], forgotten=[], skipped=[]) | settings.get("recover", {}))))
    if args[:1] == ["marker"]:
        return marker(args[1:])
    if args == ["pair", "--list", "--json"]:
        return emit(dict(schema=1, receivers=settings.get("paired", [])))
    if args == ["pair", "--qr", "--json"]:
        return interactive_pair()
    if args[:2] in (["pair", "--set-host"], ["pair", "--revoke"]):
        return emit(dict(status="ok"))
    raise SystemExit(f"unexpected backend arguments: {args}")


def interactive_pair():
    tx = "a1000000-0000-4000-8000-000000000001"
    event("pair-child", os.getpid())
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
    emit(dict(type="ready", tx_id=tx, qr_matrix=[[1]*21 for _ in range(21)],
              sender_fp_short="ABCD-EF01", expires_in_s=120, qr_uri=TEST_PAIR_URI))
    for line in sys.stdin:
        cmd = json.loads(line)
        if cmd.get("tx_id") != tx:
            return 2
        event("pair-command", cmd["type"])
        if cmd["type"] == "dial_manual":
            terminal_status = config().get("pair_terminal_on_dial")
            if terminal_status:
                emit(dict(type="terminal", tx_id=tx, status=terminal_status))
                sys.stdin.read()
                return 0
            emit(dict(type="candidate", tx_id=tx, receiver_id="ipad", name="Test iPad",
                      peer_fp="sha256:" + "A"*43, peer_fp_short="0000-0000", address=cmd["address"]))
        elif cmd["type"] == "confirm":
            emit(dict(type="terminal", tx_id=tx, status="paired"))
            # A real helper may need EOF to exit after terminal.
            sys.stdin.read()
            return 0
        elif cmd["type"] == "cancel":
            return 0
    return 0


def marker(args):
    action = args[0] if args else ""
    base = os.environ.get("XDG_RUNTIME_DIR", "")
    for arg in args[1:]:
        if arg.startswith("--runtime-dir="):
            base = arg.split("=", 1)[1]
    if not base:
        return 1
    marker_dir = Path(base) / "sidecarchy"
    marker_file = marker_dir / "controller.json"
    if action == "read":
        if marker_file.is_symlink() or config().get("marker_read_error"):
            return 1
        if not marker_file.exists():
            return 0
        raw = marker_file.read_bytes()
        if len(raw) > 2048:
            return 14
        try:
            doc = json.loads(raw)
        except ValueError:
            return 14
        if not isinstance(doc, dict):
            return 14
        print(json.dumps(doc))
        return 0
    if action == "write":
        raw = sys.stdin.readline().strip()
        doc = json.loads(raw)
        if not isinstance(doc, dict):
            return 1
        if "rejected" in doc and config().get("hold_rejection"):
            event("rejection-blocked", time.monotonic())
            if not wait_for_gate(STAGING / "release-rejection", 5):
                return 1
        marker_dir.mkdir(mode=0o700, parents=True, exist_ok=True)
        tmp = marker_dir / f"controller.json.tmp.{os.getpid()}"
        tmp.write_text(json.dumps(doc) + "\n")
        os.chmod(tmp, 0o600)
        tmp.replace(marker_file)
        if "rejected" in doc:
            event("rejection-written", time.monotonic())
        return 0
    if action == "clear":
        marker_file.unlink(missing_ok=True)
        return 0
    raise SystemExit(f"unexpected marker arguments: {args}")


def systemctl(args):
    if args == ["--user", "is-active", "sidecarchy-session"]:
        status = file_text("unit", "inactive")
        gate = STAGING / "hold-unit-poll"
        if gate.exists():
            gate.unlink()
            event("unit-poll-blocked", status)
            if not wait_for_gate(STAGING / "release-unit-poll", 3):
                return 1
        print(status)
        return 0 if status == "active" else 3
    if args == ["--user", "show", "--property=MainPID", "--property=ExecMainStartTimestampMonotonic",
                "sidecarchy-session"]:
        if config().get("exit_during_show"):
            (STAGING / "unit").write_text("inactive")
        pid = file_text("unit-pid", "1") if file_text("unit", "inactive") == "active" else "0"
        print(f"MainPID={pid}")
        print("ExecMainStartTimestampMonotonic=" + file_text("unit-start", "123456"))
        return 0
    if args == ["--user", "stop", "sidecarchy-session"]:
        settings = config()
        if settings.get("systemctl_stop_fails"):
            return 1
        if "fallback_exit_evidence" in settings:
            (STAGING / "unit-result").write_text(settings["fallback_exit_evidence"])
        (STAGING / "unit").write_text("inactive")
        (STAGING / "unit-stop").touch()
        return 0
    if args == ["--user", "show", "--property=Result", "--property=ExecMainCode", "--property=ExecMainStatus",
                "sidecarchy-session"]:
        result = file_text("unit-result")
        if result is None:
            return 1  # The transient unit was already collected.
        print(result)
        return 0
    raise SystemExit(f"unexpected systemctl arguments: {args}")


def wl_copy(args):
    stdin = sys.stdin.read()
    event("wl-copy-stdin", dict(argv=args, stdin=stdin))
    return config().get("wl_copy_exit", 0)


def systemd_run(args):
    code = config().get("launch_exit", 0)
    if code == 0:
        (STAGING / "unit").write_text("active")
    return code


def encode(doc):
    return (json.dumps(doc) + "\n").encode()


def state(settings):
    name = settings.get("name", "Test iPad")
    phase = settings.get("wire_state", "streaming")
    return dict(type="state", state=phase, since_ms=int(time.time() * 1000),
                receiver=dict(transport=settings.get("live_transport", "usb"), name=name, address=None, udid="test-usb",
                              install_id="test-install", protocol_version=3),
                output=dict(name="OD-test", width=2732, height=2048, scale=2, position=dict(x=1920, y=0))
                if phase == "streaming" else None,
                encoder=dict(backend="libx264", fps_target=24, bitrate=12000000),
                lease=dict(attached=True, grace_s=30), last_error=None, attempt=None, next_retry_ms=None)


def send_bye(peer, session, reason):
    output = session["output"] if reason == "error" else None
    ended = session | dict(state="ended", reason=reason, output=output, since_ms=int(time.time() * 1000))
    (STAGING / "unit").write_text("inactive")
    peer.sendall(encode(ended) + encode(dict(type="bye", reason=reason, last_error=None)))


def serve():
    settings = config()
    SOCKET.parent.mkdir(mode=0o700, exist_ok=True)
    SOCKET.unlink(missing_ok=True)
    try:
        with socket.socket(socket.AF_UNIX) as server:
            server.bind(str(SOCKET))
            server.listen()
            server.settimeout(0.1)
            event("listening", os.getpid())
            disconnected = None
            while not (STAGING / "unit-stop").exists():
                if disconnected is not None and time.monotonic() - disconnected >= settings.get("grace", 30):
                    (STAGING / "unit").write_text("inactive")
                    event("lease-expired-offline", time.monotonic())
                    return 0
                try:
                    peer, _ = server.accept()
                except TimeoutError:
                    continue
                with peer:
                    event("accept", os.getpid())
                    peer.settimeout(0.075)
                    try:
                        if serve_peer(peer, settings):
                            return 0
                    except (BrokenPipeError, ConnectionResetError):
                        pass
                    disconnected = time.monotonic()
                    event("peer-closed", disconnected)
    finally:
        SOCKET.unlink(missing_ok=True)
    return 0


def serve_peer(peer, settings):
    session = state(settings)
    if not settings.get("silent"):
        if settings.get("invalid_lines"):
            peer.sendall(b'{"type":"bye","reason":"error","last_error":"' + (b"x" * 65536) + b'"}\n')
            peer.sendall(b'{"type":"hello", garbage\n')
        peer.sendall(encode(hello(settings.get("live_proto", 1), settings.get("live_features"))) + encode(session))
        if settings.get("invalid_lines"):
            peer.sendall(b'{"type":"bye","reason":"error","last_error":"' + (b"x" * 65536) + b'"}\n')
            peer.sendall(b'{"type":"bye","reason":"stopped"\n')
    read = b""
    next_stats = 0
    while not (STAGING / "unit-stop").exists():
        reason = file_text("bye")
        if reason:
            send_bye(peer, session, reason)
            return True
        if settings.get("oversize_gate") and (STAGING / "start-oversize").exists():
            (STAGING / "start-oversize").unlink()
            # Deliberately cross 64 KiB without a newline. The next chunk's
            # bye-looking suffix is still part of the dropped line.
            peer.sendall(b"x" * (128 * 1024))
            event("oversize-partial-sent", None)
        if settings.get("oversize_gate") and (STAGING / "end-oversize").exists():
            (STAGING / "end-oversize").unlink()
            peer.sendall(encode(dict(type="bye", reason="stopped"))
                         + encode(session | {"receiver": session["receiver"] | {"name": "After overflow"}})
                         + encode(dict(type="stats", fps=29)))
        if settings.get("split_utf8") and (STAGING / "send-split-utf8").exists():
            (STAGING / "send-split-utf8").unlink()
            updated = session | {"receiver": session["receiver"] | {"name": "Café — Studio’s iPad"}}
            raw = (json.dumps(updated, ensure_ascii=True) + "\n").encode("ascii")
            cut1 = raw.index(b"\\u00e9") + 3
            cut2 = raw.index(b"\\u2019") + 4
            peer.sendall(raw[:cut1])
            time.sleep(0.05)
            peer.sendall(raw[cut1:cut2])
            time.sleep(0.05)
            peer.sendall(raw[cut2:])
            event("split-utf8-sent", None)
        now = time.monotonic()
        if not settings.get("silent") and not settings.get("no_stats") and now >= next_stats:
            peer.sendall(encode(dict(type="stats", fps=24, phone=dict(fps=23.5))))
            next_stats = now + 1
        try:
            data = peer.recv(4096)
        except TimeoutError:
            continue
        if not data:
            return False
        read += data
        while b"\n" in read:
            line, read = read.split(b"\n", 1)
            cmd = json.loads(line)
            event("socket", cmd)
            if cmd == {"type": "stop"} and not settings.get("ignore_stop"):
                if settings.get("no_stop_bye"):
                    (STAGING / "unit-result").write_text(CLEAN_EXIT)
                    (STAGING / "unit").write_text("inactive")
                else:
                    send_bye(peer, session, "stopped")
                return True
            if cmd == {"type": "status"} and not settings.get("silent") and not settings.get("ignore_status"):
                peer.sendall(encode(session))
    return True


if __name__ == "__main__":
    kind, *argv = sys.argv[1:]
    event(kind, argv if kind != "serve" else os.getpid())
    if kind != "serve":
        event("process", os.getpid())
    functions = dict(backend=backend, systemctl=systemctl)
    functions.update({"systemd-run": systemd_run, "notify-send": lambda _: 0, "wl-copy": wl_copy, "serve": lambda _: serve()})
    raise SystemExit(functions[kind](argv))
