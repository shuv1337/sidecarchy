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


def hello(proto=1):
    return dict(type="hello", proto=proto, backend_version="0.1.0-test", pid=os.getpid(), features=["wifi", "usb"])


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
        return emit(hello(settings.get("proto", 1)))
    if args == ["--list", "--json"]:
        time.sleep(settings.get("scan_delay", 0))
        return emit(dict(schema=1, receivers=settings.get("receivers", []), errors=dict(wifi=None, usb=None)))
    if args == ["--recover", "--json"]:
        if settings.get("recover_exit", 0):
            return settings["recover_exit"]
        return emit(dict(schema=1, **(dict(removed=[], forgotten=[], skipped=[]) | settings.get("recover", {}))))
    raise SystemExit(f"unexpected backend arguments: {args}")


def systemctl(args):
    if args == ["--user", "is-active", "sidecarchy-session"]:
        status = file_text("unit", "inactive")
        print(status)
        return 0 if status == "active" else 3
    if args == ["--user", "show", "--property=MainPID", "--value", "sidecarchy-session"]:
        print(file_text("unit-pid", "1") if file_text("unit", "inactive") == "active" else "0")
        return 0
    if args == ["--user", "stop", "sidecarchy-session"]:
        if config().get("systemctl_stop_fails"):
            return 1
        (STAGING / "unit").write_text("inactive")
        (STAGING / "unit-stop").touch()
        return 0
    if args == ["--user", "show", "--property=Result", "--property=ExecMainCode", "--property=ExecMainStatus",
                "sidecarchy-session"]:
        print(file_text("unit-result", ""))
        return 0
    raise SystemExit(f"unexpected systemctl arguments: {args}")


def systemd_run(args):
    code = config().get("launch_exit", 0)
    if code == 0:
        (STAGING / "unit").write_text("active")
    return code


def encode(doc):
    return (json.dumps(doc) + "\n").encode()


def state(settings):
    name = settings.get("name", "Test iPad")
    return dict(type="state", state="streaming", since_ms=int(time.time() * 1000),
                receiver=dict(transport="wifi", name=name, address="192.0.2.22:9000", udid=None,
                              install_id="test-install", protocol_version=3),
                output=dict(name="OD-test", width=2732, height=2048, scale=2, position=dict(x=1920, y=0)),
                encoder=dict(backend="libx264", fps_target=24, bitrate=12000000),
                lease=dict(attached=True, grace_s=30), last_error=None, attempt=None, next_retry_ms=None)


def send_bye(peer, session, reason):
    ended = session | dict(state="ended", reason=reason, output=None, since_ms=int(time.time() * 1000))
    peer.sendall(encode(ended) + encode(dict(type="bye", reason=reason, last_error=None)))
    (STAGING / "unit").write_text("inactive")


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
                    event("lease-expired-offline", None)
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
                    event("peer-closed", os.getpid())
                    disconnected = time.monotonic()
    finally:
        SOCKET.unlink(missing_ok=True)
    return 0


def serve_peer(peer, settings):
    session = state(settings)
    if not settings.get("silent"):
        if settings.get("invalid_lines"):
            peer.sendall(b'{"type":"bye","reason":"error","last_error":"' + (b"x" * 65536) + b'"}\n')
            peer.sendall(b'{"type":"hello", garbage\n')
        peer.sendall(encode(hello()) + encode(session))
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
                    (STAGING / "unit-result").write_text("Result=success\nExecMainCode=1\nExecMainStatus=0\n")
                    (STAGING / "unit").write_text("inactive")
                else:
                    send_bye(peer, session, "stopped")
                return True
            if cmd == {"type": "status"} and not settings.get("silent"):
                peer.sendall(encode(session))
    return True


if __name__ == "__main__":
    kind, *argv = sys.argv[1:]
    event(kind, argv if kind != "serve" else os.getpid())
    if kind != "serve":
        event("process", os.getpid())
    functions = dict(backend=backend, systemctl=systemctl)
    functions.update({"systemd-run": systemd_run, "notify-send": lambda _: 0, "serve": lambda _: serve()})
    raise SystemExit(functions[kind](argv))
