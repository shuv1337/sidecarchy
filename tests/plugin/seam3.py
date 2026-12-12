#!/usr/bin/env python3
"""Behavior tests through the real Quickshell IPC and a fake user unit/backend."""
import json
import os
import re
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path


HERE = Path(__file__).resolve().parent
PLUGIN = "dev.shuv.sidecarchy"
HARNESS = "sidecarchy.harness"
CLEAN_EXIT = "Result=success\nExecMainCode=1\nExecMainStatus=0\n"
TEST_PAIR_URI = (
    "sidecarchy://pair?v=1&sid=test-sender-01"
    "&sfp=xqRfj6KFR_jWV771835IYLqcI7eJFiraxeqGyxH7WG0"
    "&tok=AAECAwQFBgcICQoLDA0ODw"
)
TEST_PAIR_TOK = "AAECAwQFBgcICQoLDA0ODw"


def receiver(udid="test-usb"):
    return dict(transport="usb", key=f"udid:{udid}", name="Test iPad", install_id="test-install",
                protocol_version=None, wifi=None, usb=dict(udid=udid, paired_name=True), known=True)


def await_value(probe, description, seconds=6):
    until = time.monotonic() + seconds
    while True:
        result = probe()
        if result:
            return result
        if time.monotonic() >= until:
            raise AssertionError(f"timed out waiting for {description}")
        time.sleep(0.08)


class Rig:
    def __init__(self, testcase, *, missing=False, no_selection=False, entry=None, **settings):
        self.temp = tempfile.TemporaryDirectory(prefix="sc", dir="/tmp")
        self.path = Path(self.temp.name)
        testcase.addCleanup(self.close)
        self.procs = []
        self.log = self.path / "quickshell.log"
        self.shell = None
        self.server = None
        self.settings = {"receivers": [receiver()]}
        self.update(**settings)
        self.env = os.environ | {
            "XDG_RUNTIME_DIR": str(self.path),
            "QT_QPA_PLATFORM": "offscreen",
            "PATH": str(HERE / "fake") + os.pathsep + os.environ["PATH"],
            "SIDECARCHY_TEST_DIR": str(self.path),
            "RUSTUP_AUTO_INSTALL": "0",
        }
        for key in ("WAYLAND_DISPLAY", "DISPLAY", "QS_CONFIG_PATH", "QS_CONFIG_NAME", "QS_MANIFEST"):
            self.env.pop(key, None)
        if missing:
            self.env["SIDECARCHY_TEST_BACKEND"] = str(self.path / "not-installed")
        if no_selection:
            self.env["SIDECARCHY_TEST_NO_SELECTION"] = "1"
        if entry is not None:
            self.env["SIDECARCHY_TEST_ENTRY"] = json.dumps(entry)

    @property
    def marker(self):
        return self.path / "sidecarchy/controller.json"

    def update(self, **values):
        self.settings |= values
        temp = self.path / "config.next"
        temp.write_text(json.dumps(self.settings))
        temp.replace(self.path / "config.json")

    def write(self, filename, value):
        (self.path / filename).write_text(value)

    def events(self, kind):
        path = self.path / "events"
        if not path.exists():
            return []
        lines = path.read_text().splitlines(keepends=True)
        events = [json.loads(line) for line in lines if line.endswith("\n")]
        return [value for name, value in events if name == kind]

    def system_stops(self):
        return [row for row in self.events("systemctl") if row[:2] == ["--user", "stop"]]

    def unit_checks(self):
        return self.events("systemctl").count(["--user", "is-active", "sidecarchy-session"])

    def stop_evidence_checks(self):
        return self.events("systemctl").count(["--user", "show", "--property=Result", "--property=ExecMainCode",
                                               "--property=ExecMainStatus", "sidecarchy-session"])

    def calls(self, verb):
        return sum(1 for args in self.events("backend") if args[:2] == [verb, "--json"])

    def spawn(self, *argv):
        with self.log.open("ab") as log:
            proc = subprocess.Popen(argv, env=self.env, stdout=log, stderr=log, start_new_session=True)
        self.procs.append(proc)
        return proc

    def start_shell(self):
        self.shell = self.spawn("quickshell", "-p", str(HERE / "harness"))
        return self

    def start_server(self, active=True, external=False):
        if active:
            self.write("unit", "active")
        before = len(self.events("listening"))
        self.server = self.spawn(sys.executable, str(HERE / "fake/fake_backend.py"), "serve")
        if not external:
            self.write("unit-pid", str(self.server.pid))
        await_value(lambda: len(self.events("listening")) > before, "fake socket listen")
        return self

    def stop_shell(self):
        self.stop_proc(self.shell)
        self.shell = None

    def stop_server(self, inactive=False):
        if inactive:
            self.write("unit", "failed")
        self.stop_proc(self.server)
        self.server = None
        (self.path / "sidecarchy/control.sock").unlink(missing_ok=True)

    @staticmethod
    def stop_proc(proc):
        if proc is None or proc.poll() is not None:
            return
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait(timeout=3)

    def ipc(self, verb, *args, target=PLUGIN, optional=False):
        assert self.shell is not None
        result = subprocess.run(["qs", "ipc", "--pid", str(self.shell.pid), "call",
                                 target, verb, *args],
                                env=self.env, capture_output=True, text=True, timeout=3)
        if result.returncode != 0:
            if optional:
                return None
            raise AssertionError(f"IPC {verb}: {result.stderr or result.stdout}")
        return result.stdout.strip()

    def harness(self, verb, *args):
        return self.ipc(verb, *args, target=HARNESS)

    def status(self):
        raw = self.ipc("status", optional=True)
        return json.loads(raw) if raw else {}

    def wait_status(self, phase=None, state=None, reason=None, has_stats=False, seconds=6):
        def matches():
            doc = self.status()
            if phase is not None and doc.get("phase") != phase:
                return None
            if state is not None and doc.get("state") != state:
                return None
            if reason is not None and (doc.get("notice") or {}).get("reason") != reason:
                return None
            if has_stats and not doc.get("stats"):
                return None
            return doc
        try:
            return await_value(matches, (phase, state, reason, has_stats), seconds)
        except AssertionError as error:
            raise AssertionError(f"{error}; last status {self.status()}; logs:\n{self.log.read_text()}") from error

    def streaming(self):
        return self.wait_status("attached", "streaming", has_stats=True)

    def close(self):
        try:
            for proc in reversed(self.procs):
                self.stop_proc(proc)
            pids = set(self.events("process")) | set(self.events("serve")) | {proc.pid for proc in self.procs}
            await_value(lambda: not [pid for pid in pids if Path(f"/proc/{pid}").exists()],
                        "all spawned processes to exit and be reaped", 4)
            if self.log.exists():
                log = self.log.read_text()
                assert not re.search(r"(ReferenceError|TypeError|Binding loop|Unable to assign|QIODevice::write)", log), log
        finally:
            self.temp.cleanup()


class ControllerTests(unittest.TestCase):
    def rig(self, **settings):
        return Rig(self, **settings)

    def test_capability_classification(self):
        for opts, phase in [({"missing": True}, "missing"), ({"caps": "broken"}, "broken"),
                            ({"caps": "nonzero"}, "broken"), ({"proto": 0}, "incompatible"),
                            ({"proto": 3}, "incompatible"), ({"caps": "overflow"}, "broken"),
                            ({"caps": "blocked"}, "missing")]:
            with self.subTest(opts=opts):
                rig = self.rig(**opts).start_shell()
                rig.wait_status(phase, seconds=7)
                self.assertEqual(rig.events("systemd-run"), [])
                self.assertEqual(rig.ipc("connect"), phase)
                rig.stop_shell()

    def test_active_unit_attaches_and_ipc_exposes_only_five_methods(self):
        rig = self.rig().start_server().start_shell()
        doc = rig.streaming()
        self.assertEqual(doc["stats"]["phone"]["fps"], 23.5)
        self.assertEqual(doc["receiver"]["name"], "Test iPad")
        self.assertEqual(rig.calls("--recover"), 0)
        self.assertEqual(rig.events("systemd-run"), [])
        sig = subprocess.check_output(["qs", "ipc", "--pid", str(rig.shell.pid), "show"],
                                      env=rig.env, text=True)
        self.assertEqual(sig.count("target dev.shuv.sidecarchy"), 1, sig)
        block = re.search(r"(?m)^target dev\.shuv\.sidecarchy\n((?: +[^\n]+\n)+)", sig)
        self.assertTrue(block, sig)
        self.assertCountEqual([line.strip() for line in block[1].splitlines()],
                              ["function connect(): string", "function disconnect(): string",
                                "function toggle(): string", "function status(): string", "function rescan(): void"], sig)

    def test_wifi_capable_executable_never_scans_or_checks_the_unit(self):
        rig = self.rig(caps_features=["wifi", "usb"]).start_shell()
        doc = rig.wait_status("incompatible", reason="incompatible")
        self.assertIn("omarchy plugin update dev.shuv.sidecarchy", doc["notice"]["command"])
        self.assertIn("makepkg -Csic", doc["notice"]["command"])
        self.assertNotIn("git clone", doc["notice"]["command"])
        self.assertNotIn("git checkout", doc["notice"]["command"])
        rig.ipc("rescan")
        rig.harness("panelOpened")
        await_value(lambda: rig.calls("--capabilities") == 2, "panel re-probe")
        rig.wait_status("incompatible", reason="incompatible")
        self.assertEqual(rig.ipc("connect"), "incompatible")
        self.assertEqual(rig.calls("--list"), 0)
        self.assertEqual(rig.unit_checks(), 0)
        self.assertEqual(rig.events("systemd-run"), [])

    def test_encrypted_discovery_and_wifi_launch_require_both_handshakes(self):
        selection = dict(transport="wifi", key="ipad", name="Test iPad")
        row = selection | dict(key="wifi:ipad", install_id="ipad", paired=True, encrypted=True,
                               wifi=dict(address="100.64.0.2", addresses=["100.64.0.2"], port=9443))
        rig = self.rig(proto=2, caps_features=["usb", "wifi-mtls"], receivers=[row, receiver()],
                       entry=dict(selection=selection)).start_shell()
        rig.wait_status("idle")
        self.assertEqual(rig.ipc("connect"), "ok")
        args = await_value(lambda: rig.events("systemd-run"), "paired launch")[0]
        self.assertIn(["--list", "--json", "--wifi-mtls"], rig.events("backend"))
        self.assertNotIn("--usb-only", args)
        self.assertEqual(args[args.index("--wifi-mtls"):][:3],
                         ["--wifi-mtls", "--transport=wifi", "--paired-id=ipad"])
        self.assertFalse(any(a.startswith(("--host=", "--port=")) for a in args))
        rig.start_server()  # USB-only proto 1 live hello cannot admit a Wi-Fi launch.
        rig.wait_status("incompatible", reason="legacy_session")
        self.assertIsNone(json.loads(rig.harness("view"))["liveSecurityMode"])

    def test_pair_child_interactive_commands_exit_cancel_and_reload(self):
        rig = self.rig(proto=2, caps_features=["usb", "wifi-mtls"]).start_shell()
        rig.wait_status("idle")
        for finish in ["cancel", "confirm", "reload"]:
            self.assertEqual(rig.harness("pair"), "true")
            await_value(lambda: rig.harness("pairState") == "qr", "incremental ready")
            self.assertEqual(rig.harness("dial"), "true")
            await_value(lambda: rig.harness("pairState") == "candidate", "incremental candidate")
            pid = rig.events("pair-child")[-1]
            rig.harness(finish)
            await_value(lambda: not Path(f"/proc/{pid}").exists(), "pair child reaped")
            if finish == "reload":
                rig.wait_status("idle")
            expected = "done" if finish == "confirm" else "idle"
            await_value(lambda: rig.harness("pairState") == expected, expected)
            leaked_surfaces = rig.ipc("status") + rig.harness("writes") + rig.log.read_text()
            self.assertNotIn(TEST_PAIR_URI, leaked_surfaces)
            self.assertNotIn(TEST_PAIR_TOK, leaked_surfaces)
            self.assertNotIn("qr_uri", rig.ipc("status") + rig.harness("writes"))
            self.assertNotIn("qr_matrix", rig.ipc("status") + rig.harness("writes"))
        self.assertEqual(rig.events("pair-command").count("confirm"), 1)
        self.assertIn("cancel", rig.events("pair-command"))

    def test_copy_pairing_uri_uses_stdin_only_and_clears_after_qr(self):
        expected_argv = ["--sensitive", "--type", "text/plain"]
        rig = self.rig(proto=2, caps_features=["usb", "wifi-mtls"]).start_shell()
        rig.wait_status("idle")
        self.assertEqual(rig.harness("pairHasUri"), "false")
        self.assertEqual(rig.harness("copyPairingUri"), "false")
        self.assertEqual(rig.events("wl-copy"), [])

        self.assertEqual(rig.harness("pair"), "true")
        await_value(lambda: rig.harness("pairState") == "qr", "pairing ready")
        self.assertEqual(rig.harness("pairHasUri"), "true")
        self.assertEqual(rig.harness("pairUriCopied"), "false")

        # Missing wl-copy binary (FailedToStart) must NOT set pairUriCopied or lock out later copies.
        rig.harness("setSystemBinDir", str(rig.path / "no-such-bin"))
        self.assertEqual(rig.harness("copyPairingUri"), "true")
        time.sleep(0.2)
        self.assertEqual(rig.harness("pairUriCopied"), "false")
        self.assertEqual(rig.events("wl-copy"), [])
        rig.harness("setSystemBinDir", "")

        # Failing wl-copy (non-zero exit) must NOT set pairUriCopied.
        rig.update(wl_copy_exit=1)
        self.assertEqual(rig.harness("copyPairingUri"), "true")
        fail_copies = await_value(lambda: rig.events("wl-copy-stdin"), "failing wl-copy stdin capture")
        self.assertEqual(fail_copies[0]["argv"], expected_argv)
        self.assertEqual(fail_copies[0]["stdin"], TEST_PAIR_URI)
        fail_pid = rig.events("process")[-1]
        await_value(lambda: not Path(f"/proc/{fail_pid}").exists(), "failing wl-copy exited")
        time.sleep(0.1)
        self.assertEqual(rig.harness("pairUriCopied"), "false")

        # Successful wl-copy passes --sensitive, delivers URI only via stdin, and sets pairUriCopied on exit 0.
        rig.update(wl_copy_exit=0)
        await_value(lambda: rig.harness("copyPairingUri") == "true", "copy after failing wl-copy exits")
        copies = await_value(lambda: rig.events("wl-copy-stdin") if len(rig.events("wl-copy-stdin")) == 2 else None,
                             "wl-copy stdin capture")
        self.assertEqual(copies[1]["argv"], expected_argv)
        self.assertEqual(copies[1]["stdin"], TEST_PAIR_URI)
        self.assertNotIn(TEST_PAIR_TOK, " ".join(copies[1]["argv"]))
        self.assertEqual(rig.events("wl-copy"), [expected_argv, expected_argv])
        await_value(lambda: rig.harness("pairUriCopied") == "true", "copied indicator after wl-copy exits 0")

        # Wait for wl-copy process to finish, then verify a second successful copy works too.
        await_value(lambda: rig.harness("copyPairingUri") == "true", "second copy after first wl-copy exits")
        copies2 = await_value(lambda: rig.events("wl-copy-stdin") if len(rig.events("wl-copy-stdin")) == 3 else None,
                              "second wl-copy stdin capture")
        self.assertEqual(copies2[2]["argv"], expected_argv)
        self.assertEqual(copies2[2]["stdin"], TEST_PAIR_URI)
        await_value(lambda: rig.harness("pairUriCopied") == "true", "copied indicator after second wl-copy")

        # Transitioning to candidate must immediately wipe the URI and disallow copying.
        self.assertEqual(rig.harness("dial"), "true")
        await_value(lambda: rig.harness("pairState") == "candidate", "candidate transition")
        self.assertEqual(rig.harness("pairHasUri"), "false")
        self.assertEqual(rig.harness("pairUriCopied"), "false")
        self.assertEqual(rig.harness("copyPairingUri"), "false")
        self.assertEqual(len(rig.events("wl-copy")), 3)

        pid = rig.events("pair-child")[-1]
        rig.harness("cancel")
        await_value(lambda: not Path(f"/proc/{pid}").exists(), "pair child reaped after cancel")
        await_value(lambda: rig.harness("pairState") == "idle", "idle after cancel")
        self.assertEqual(rig.harness("pairHasUri"), "false")
        self.assertEqual(rig.harness("copyPairingUri"), "false")

        # Direct cancel from qr stage also wipes the URI and disallows copying.
        self.assertEqual(rig.harness("pair"), "true")
        await_value(lambda: rig.harness("pairState") == "qr", "second pairing ready")
        self.assertEqual(rig.harness("pairHasUri"), "true")
        pid2 = rig.events("pair-child")[-1]
        rig.harness("cancel")
        await_value(lambda: not Path(f"/proc/{pid2}").exists(), "second pair child reaped")
        await_value(lambda: rig.harness("pairState") == "idle", "idle after direct cancel")
        self.assertEqual(rig.harness("pairHasUri"), "false")
        self.assertEqual(rig.harness("pairUriCopied"), "false")
        self.assertEqual(rig.harness("copyPairingUri"), "false")

        # Expired pairing (both local deadline and backend terminal:expired) disallows copying.
        self.assertEqual(rig.harness("pair"), "true")
        await_value(lambda: rig.harness("pairState") == "qr", "third pairing ready")
        self.assertEqual(rig.harness("pairHasUri"), "true")
        rig.harness("expirePairing")
        self.assertEqual(rig.harness("copyPairingUri"), "false")
        self.assertEqual(len(rig.events("wl-copy")), 3)
        rig.update(pair_terminal_on_dial="expired")
        # Restore expiry momentarily so dialManualPairing can trigger backend terminal:expired.
        pid3 = rig.events("pair-child")[-1]
        rig.harness("cancel")
        await_value(lambda: not Path(f"/proc/{pid3}").exists(), "third pair child reaped")
        self.assertEqual(rig.harness("pair"), "true")
        await_value(lambda: rig.harness("pairState") == "qr", "fourth pairing ready")
        pid4 = rig.events("pair-child")[-1]
        self.assertEqual(rig.harness("dial"), "true")
        await_value(lambda: rig.harness("pairState") == "error", "terminal expired state")
        await_value(lambda: not Path(f"/proc/{pid4}").exists(), "expired pair child reaped")
        self.assertEqual(rig.harness("pairHasUri"), "false")
        self.assertEqual(rig.harness("pairUriCopied"), "false")
        self.assertEqual(rig.harness("copyPairingUri"), "false")
        self.assertEqual(len(rig.events("wl-copy")), 3)

        leaked_surfaces = rig.ipc("status") + rig.harness("writes") + rig.harness("view") + rig.log.read_text()
        self.assertNotIn(TEST_PAIR_URI, leaked_surfaces)
        self.assertNotIn(TEST_PAIR_TOK, leaked_surfaces)
        self.assertNotIn("qr_uri", rig.ipc("status") + rig.harness("writes") + rig.harness("view"))

    def test_offline_pair_management_uses_trust_store_and_argv(self):
        rig = self.rig(proto=2, caps_features=["usb", "wifi-mtls"], receivers=[],
                       paired=[dict(id="ipad", name="Test iPad", manual_host=None)]).start_shell()
        rig.wait_status("idle")
        rig.ipc("rescan")
        await_value(lambda: rig.harness("pairedCount") == "1", "offline pairing listed")
        self.assertEqual(rig.harness("setHost", "100.64.0.2:65536"), "false")
        for index, host in enumerate(["100.64.0.2:9443", "clear"], start=2):
            self.assertEqual(rig.harness("setHost", host), "true")
            await_value(lambda: rig.calls("--list") >= index, "updated discovery after set-host")
            self.assertIn(["pair", "--set-host", "ipad", host, "--json"], rig.events("backend"))
        self.assertEqual(rig.harness("unpair"), "true")
        await_value(lambda: ["pair", "--revoke", "ipad", "--json"] in rig.events("backend"), "unpaired")
        self.assertEqual(rig.harness("writes"), "[]")

    def test_usb_only_executable_rejects_legacy_live_unit_without_holding_lease(self):
        rig = self.rig(live_features=["wifi", "usb"], grace=2.5).start_server().start_shell()
        doc = rig.wait_status("incompatible", reason="legacy_session")
        self.assertEqual(doc["backend"]["hello"]["features"], ["usb"])
        self.assertEqual(doc["notice"]["titleKey"], "notice.legacy_session.title")
        self.assertIsNone(doc["receiver"])
        await_value(lambda: rig.events("peer-closed"), "legacy peer released")
        self.assertEqual(json.loads(rig.marker.read_text()),
                         dict(schema=1, rejected=dict(pid=rig.server.pid, startUsec=123456)))
        self.assertEqual(rig.marker.stat().st_mode & 0o777, 0o600)
        self.assertEqual(rig.ipc("connect"), "incompatible")
        rig.ipc("rescan")
        rig.harness("recheck")
        await_value(lambda: rig.unit_checks() == 2, "unit recheck")
        rig.wait_status("incompatible", reason="legacy_session")
        await_value(lambda: rig.events("lease-expired-offline"), "legacy unit lease expiry")
        self.assertEqual(len(rig.events("accept")), 1)
        self.assertEqual(rig.calls("--list"), 0)
        self.assertEqual(rig.events("socket"), [])
        self.assertEqual(rig.events("systemd-run"), [])
        self.assertEqual(rig.system_stops(), [])
        rig.harness("recheck")
        rig.wait_status("idle")
        self.assertEqual(rig.ipc("connect"), "ok")
        launched = await_value(lambda: rig.events("systemd-run"), "USB launch after expiry")
        self.assertIn("--transport=usb", launched[0])

    def test_shell_restart_does_not_renew_rejected_legacy_lease(self):
        grace = 2.5
        rig = self.rig(live_features=["wifi", "usb"], grace=grace, hold_rejection=True).start_server().start_shell()
        await_value(lambda: rig.events("rejection-blocked"), "rejection write waiting")
        self.assertFalse(rig.marker.exists())
        self.assertEqual(rig.events("peer-closed"), [])
        rig.write("release-rejection", "")
        closed = await_value(lambda: rig.events("peer-closed"), "legacy peer released")[0]
        self.assertLessEqual(rig.events("rejection-written")[0], closed)
        rig.stop_shell()
        rig.start_shell().wait_status("incompatible", reason="legacy_session")
        self.assertLess(time.monotonic() - closed, grace)
        expired = await_value(lambda: rig.events("lease-expired-offline"), "original lease expiry")[0]
        self.assertEqual(rig.events("accept"), [rig.server.pid])
        self.assertAlmostEqual(expired - closed, grace, delta=0.5)
        self.assertEqual(rig.events("socket"), [])
        self.assertEqual(rig.system_stops(), [])
        rig.harness("recheck")
        rig.wait_status("idle")
        await_value(lambda: not rig.marker.exists(), "rejection removed after expiry")

    def test_rejection_write_timeout_releases_peer_and_remembers_in_memory(self):
        rig = self.rig(live_features=["wifi", "usb"], hold_rejection=True).start_server().start_shell()
        blocked = await_value(lambda: rig.events("rejection-blocked"), "rejection write waiting")[0]
        closed = await_value(lambda: rig.events("peer-closed"), "release on timeout", 3)[0]
        self.assertGreater(closed, blocked)
        self.assertLess(closed - blocked, 2.5)
        rig.wait_status("incompatible", reason="legacy_session")
        rig.harness("recheck")
        await_value(lambda: rig.unit_checks() == 2, "in-memory rejection recheck")
        rig.wait_status("incompatible", reason="legacy_session")
        self.assertFalse(rig.marker.exists())
        self.assertEqual(rig.events("accept"), [rig.server.pid])
        self.assertEqual(rig.events("socket"), [])
        self.assertIn("could not write", rig.log.read_text())

    def test_unreadable_marker_survives_attachment_and_cleanup(self):
        rig = self.rig(marker_read_error=True).start_server()
        original = json.dumps(dict(schema=1, rejected=dict(pid=rig.server.pid, startUsec=123456)))
        rig.marker.write_text(original)
        rig.start_shell().streaming()
        self.assertEqual(rig.ipc("disconnect"), "ok")
        rig.wait_status("ended", reason="stopped")
        self.assertEqual(rig.marker.read_text(), original)
        self.assertEqual([args[1] for args in rig.events("backend") if args[0] == "marker"], ["read"])
        self.assertIn("could not read", rig.log.read_text())

    def test_rejected_unit_exits_between_active_and_identity_checks(self):
        rig = self.rig(exit_during_show=True).start_server()
        rig.marker.write_text(json.dumps(dict(schema=1, rejected=dict(pid=rig.server.pid, startUsec=123456))))
        rig.start_shell().wait_status("idle")
        self.assertEqual(rig.unit_checks(), 2)
        self.assertEqual(rig.events("accept"), [])
        await_value(lambda: not rig.marker.exists(), "expired rejection removed")

    def test_state_rejection_preserves_unrelated_recovery_marker(self):
        rig = self.rig(live_transport="wifi", grace=1).start_server()
        rig.marker.write_text(json.dumps(dict(schema=1, pid=4190001, startedMs=int(time.time() * 1000) - 5000)))
        rig.start_shell().wait_status("incompatible", reason="legacy_session")
        rig.stop_shell()
        await_value(lambda: rig.events("lease-expired-offline"), "legacy unit lease expiry")
        rig.start_shell().wait_status("ended", reason="shell_was_away")
        self.assertEqual(rig.events("accept"), [rig.server.pid])

    def test_rejection_from_state_supersedes_pending_hello_marker(self):
        rig = self.rig(live_transport="wifi").start_server().start_shell()
        rig.wait_status("incompatible", reason="legacy_session")
        rig.stop_shell()
        rig.start_shell().wait_status("incompatible", reason="legacy_session")
        self.assertEqual(rig.events("accept"), [rig.server.pid])
        self.assertEqual(rig.events("socket"), [])

    def test_rejected_identity_must_match_both_pid_and_start_time(self):
        for reused_pid in (True, False):
            with self.subTest(reused_pid=reused_pid):
                rig = self.rig().start_server()
                rejected = dict(pid=rig.server.pid, startUsec=123456)
                if reused_pid:
                    rig.write("unit-start", "123457")
                else:
                    rejected["pid"] += 1
                rig.marker.write_text(json.dumps(dict(schema=1, rejected=rejected)))
                rig.start_shell().streaming()
                await_value(lambda: rig.marker.exists() and "rejected" not in json.loads(rig.marker.read_text()),
                            "replacement unit marker")
                self.assertEqual(rig.events("accept"), [rig.server.pid])

    def test_invalid_rejection_is_removed_before_any_hello(self):
        for bad in ("{", '{"schema":1,"rejected":{"pid":1,"startUsec":"123456"}}', " " * 2048 + "{}"):
            with self.subTest(size=len(bad)):
                rig = self.rig(silent=True).start_server()
                rig.marker.write_text(bad)
                rig.start_shell()
                await_value(lambda: rig.events("accept"), "connection despite invalid marker")
                await_value(lambda: not rig.marker.exists(), "malformed marker removed")

    def test_released_legacy_unit_clears_only_its_own_marker(self):
        selection = dict(transport="wifi", key="test-install", name="Test iPad")
        for own in (True, False):
            with self.subTest(marker_from_rejected_unit=own):
                rig = self.rig(entry=dict(selection=selection, receiverSettings=[]),
                               live_features=["wifi", "usb"], grace=2.5).start_server()
                rig.marker.parent.mkdir(mode=0o700, exist_ok=True)
                pid = rig.server.pid if own else 4190001
                rig.marker.write_text(json.dumps(dict(schema=1, pid=pid, startedMs=int(time.time() * 1000) - 5000,
                                                      expectedId="test-install")))
                rig.start_shell()
                rig.wait_status("incompatible", reason="legacy_session")
                rig.stop_shell()
                await_value(lambda: rig.events("lease-expired-offline"), "legacy unit lease expiry")
                rig.start_shell()
                if own:
                    doc = rig.wait_status("idle", reason="not_found")
                    self.assertEqual(doc["notice"]["titleKey"], "notice.wifi_disabled.title")
                    await_value(lambda: not rig.marker.exists(), "legacy marker removed")
                else:
                    # An earlier USB session's marker still reports that it ended while the shell was away.
                    rig.wait_status("ended", reason="shell_was_away")
                self.assertEqual(len(rig.events("accept")), 1)
                self.assertEqual(rig.events("systemd-run"), [])

    def test_malformed_live_hello_features_are_rejected_once(self):
        rig = self.rig(live_features="usb").start_server().start_shell()
        rig.wait_status("incompatible", reason="legacy_session")
        await_value(lambda: rig.events("peer-closed"), "malformed peer released")
        time.sleep(1.5)
        self.assertEqual(len(rig.events("accept")), 1)
        self.assertEqual(rig.status()["phase"], "incompatible")

    def test_executable_downgraded_after_probe_cannot_scan_or_launch(self):
        rig = self.rig().start_shell()
        rig.wait_status("idle")
        rig.ipc("rescan")
        await_value(lambda: rig.calls("--list") == 1 and rig.status().get("scan", {}).get("count") == 1, "USB scan")
        rig.update(caps_features=["wifi", "usb"])
        rig.ipc("rescan")
        rig.wait_status("idle", reason="scan_failed")
        self.assertEqual(rig.ipc("connect"), "ok")
        await_value(lambda: rig.calls("--list") == 3, "connect scan attempt")
        rig.wait_status("idle")
        self.assertEqual(rig.calls("--capabilities"), 1)
        self.assertTrue(all(args == ["--list", "--json", "--usb-only"]
                            for args in rig.events("backend") if args[:1] == ["--list"]))
        self.assertEqual(rig.events("systemd-run"), [])

    def test_initial_failed_connect_and_peer_close_then_failed_reconnect(self):
        rig = self.rig()
        rig.write("unit", "active")
        rig.start_shell()
        rig.wait_status("attaching")
        await_value(lambda: rig.unit_checks() >= 2, "failed initial socket attempt")
        rig.start_server()
        rig.streaming()
        queries = rig.unit_checks()
        rig.stop_server()
        rig.wait_status("attaching")
        await_value(lambda: rig.unit_checks() >= queries + 2, "failed reconnect after peer close")
        rig.start_server()
        rig.streaming()
        self.assertEqual(len(rig.events("accept")), 2)
        self.assertEqual(rig.system_stops(), [])

    def test_silent_hello_times_out_ten_times_then_explicit_stop(self):
        rig = self.rig(silent=True, fallback_exit_evidence=CLEAN_EXIT).start_server().start_shell()
        rig.wait_status("unresponsive", reason="unresponsive", seconds=59)
        self.assertEqual(len(rig.events("accept")), 10)
        self.assertEqual(rig.system_stops(), [])
        self.assertEqual(rig.ipc("toggle"), "unresponsive")
        rig.harness("stopUnresponsive")
        rig.wait_status("ended", reason="stopped")
        self.assertEqual(len(rig.system_stops()), 1)
        self.assertEqual(rig.events("notify-send"), [])

    def test_connecting_accepts_state_replies_without_stats_but_times_out_if_ignored(self):
        for ignore in (False, True):
            with self.subTest(ignore_status=ignore):
                rig = self.rig(wire_state="connecting", no_stats=True, ignore_status=ignore).start_server().start_shell()
                rig.wait_status("attached", "connecting")
                if ignore:
                    rig.wait_status("unresponsive", reason="unresponsive", seconds=14)
                    self.assertEqual(rig.events("socket"), [{"type": "status"}])
                else:
                    await_value(lambda: rig.events("socket").count({"type": "status"}) >= 2,
                                "second state probe after first was answered", 14)
                    doc = rig.status()
                    self.assertEqual(doc["phase"], "attached")
                    self.assertEqual(doc["state"], "connecting")
                    self.assertIsNone(doc["stats"])
                self.assertEqual(rig.system_stops(), [])
                rig.stop_shell()

    def test_stats_silence_probes_status_then_offers_stop_without_killing_unit(self):
        rig = self.rig(no_stats=True).start_server().start_shell()
        rig.wait_status("attached", "streaming")
        await_value(lambda: {"type": "status"} in rig.events("socket"), "status probe", 8)
        rig.wait_status("unresponsive", reason="unresponsive", seconds=8)
        self.assertEqual(rig.events("socket"), [{"type": "status"}])
        self.assertEqual(rig.system_stops(), [])
        self.assertIsNone(rig.server.poll())

    def test_auto_recovery_removed_skipped_external_and_explicit_recover(self):
        for opts, phase, reason in [
            ({"recover": {"removed": ["OD-test"]}}, "ended", "crashed"),
            ({"recover": {"skipped": ["OD-test"]}}, "stale", "stale"),
            ({"recover_exit": 10}, "external", "external"),
        ]:
            with self.subTest(opts=opts):
                rig = self.rig(**opts).start_shell()
                doc = rig.wait_status(phase, reason=reason)
                self.assertEqual(rig.calls("--recover"), 1)
                if reason == "crashed":
                    self.assertEqual(doc["notice"]["titleKey"], "end.crash_removed.title")
                    await_value(lambda: rig.events("notify-send"), "startup crash notice")
                elif reason == "stale":
                    self.assertIn("recover", doc["notice"]["actions"])
                    rig.update(recover={})
                    rig.harness("recover")
                    rig.wait_status("idle", reason="recovered")
                else:
                    self.assertEqual(rig.ipc("toggle"), "external")
                    self.assertEqual(rig.ipc("disconnect"), "external")
                self.assertEqual(rig.system_stops(), [])

    def test_connect_launch_argv_usb_settings_and_graceful_disconnect(self):
        rig = self.rig(receivers=[receiver()]).start_shell()
        rig.wait_status("idle")
        self.assertEqual(rig.ipc("toggle"), "ok")
        launched = await_value(lambda: rig.events("systemd-run"), "systemd-run")[0]
        self.assertEqual(launched, [
            "--user", "--unit=sidecarchy-session", "--collect", "-p", "BindsTo=graphical-session.target",
            "-p", "After=graphical-session.target", "-p", "TimeoutStopSec=10", "--", "opendisplay-hypr",
            f"--control-socket={rig.path}/sidecarchy/control.sock", "--usb-only", "--transport=usb", "--usb-udid=test-usb",
            "--expect-id=test-install", "--position=left", "--scale=2", "--encoder=x264", "--fps=24",
            "--bitrate=12000000", "--hidden-cursor",
        ])
        rig.start_server()
        rig.streaming()
        self.assertTrue(json.loads(rig.harness("view"))["verified"])
        writes = json.loads(rig.harness("writes"))
        self.assertEqual(len(writes), 1)
        self.assertEqual(writes[0]["unknownKey"], {"keep": "intact"})
        self.assertGreater(writes[0]["receiverSettings"][0]["lastUsedMs"], 0)
        rig.harness("adoptCurrent")
        self.assertEqual(json.loads(rig.harness("writes")), writes)
        rig.harness("saveReceiverSettings")
        new = json.loads(rig.harness("writes"))[-1]
        self.assertEqual(new["receiverSettings"][0]["position"], "above")
        self.assertEqual(new["receiverSettings"][0]["lastUsedMs"], writes[0]["receiverSettings"][0]["lastUsedMs"])
        self.assertEqual(new["unknownKey"], writes[0]["unknownKey"])
        self.assertEqual(rig.ipc("toggle"), "ok")
        ended = rig.wait_status("ended", reason="stopped")
        self.assertEqual(ended["reason"], "stopped")
        self.assertIsNone(ended["output"])
        self.assertEqual(ended["receiver"]["name"], "Test iPad")
        await_value(lambda: not rig.marker.exists(), "clean marker removal")
        self.assertEqual(rig.system_stops(), [])
        self.assertEqual(rig.events("socket"), [{"type": "stop"}])
        self.assertEqual(rig.events("notify-send"), [])

    def test_selection_not_found_never_substitutes_and_allows_explicit_reselection(self):
        rig = self.rig(receivers=[receiver(udid="a-different-ipad")]).start_shell()
        rig.wait_status("idle")
        self.assertEqual(rig.ipc("connect"), "ok")
        status = rig.wait_status("idle", reason="not_found")
        self.assertEqual(status["scan"]["count"], 1)
        self.assertEqual(status["selection"]["key"], "udid:test-usb")
        self.assertEqual(rig.events("systemd-run"), [])
        self.assertEqual(rig.harness("selectReceiver", "0"), "true")
        self.assertEqual(rig.status()["selection"]["key"], "udid:a-different-ipad")
        self.assertEqual(len(json.loads(rig.harness("writes"))), 1)

    def test_no_selection_and_never_connects_on_load(self):
        rig = self.rig(no_selection=True).start_shell()
        rig.wait_status("idle")
        self.assertEqual(rig.ipc("toggle"), "no-selection")
        self.assertEqual(rig.ipc("disconnect"), "not-running")
        self.assertEqual(rig.events("systemd-run"), [])
        self.assertEqual(rig.calls("--list"), 0)

    def test_saved_wifi_selection_requires_explicit_usb_choice_and_preserves_settings(self):
        selection = dict(transport="wifi", key="test-install", name="Test iPad")
        wifi = selection | dict(install_id="test-install", wifi=dict(address="192.0.2.10:9000", port=9000))
        prefs = dict(position="left", scale=2, encoder="x264", fps=24, bitrate=12000000, showCursor=False)
        for existing in (False, True):
            with self.subTest(existing_usb_settings=existing):
                saved = [selection | prefs]
                if existing:
                    saved.append(dict(transport="usb", key="udid:test-usb", position="above", fps=15))
                rig = self.rig(entry=dict(selection=selection, receiverSettings=saved),
                               receivers=[wifi, receiver()], wifi_error="legacy Wi-Fi error").start_shell()
                startup = rig.wait_status("idle", reason="not_found")
                self.assertEqual(startup["notice"]["titleKey"], "notice.wifi_disabled.title")
                self.assertFalse(json.loads(rig.harness("view"))["toggleEnabled"])
                self.assertEqual(rig.ipc("connect"), "ok")
                scanned = rig.wait_status("idle", reason="not_found")
                self.assertEqual(scanned["scan"]["count"], 1)
                self.assertIsNone(scanned["scan"]["errors"]["wifi"])
                self.assertEqual(scanned["notice"]["bodyKey"], "notice.wifi_disabled.body")
                self.assertEqual(scanned["selection"], selection)
                self.assertEqual(rig.events("systemd-run"), [])
                self.assertEqual(rig.harness("writes"), "[]")
                self.assertEqual(rig.harness("selectReceiver", "0"), "true")
                self.assertIsNone(rig.status()["notice"])
                writes = json.loads(rig.harness("writes"))
                self.assertEqual(len(writes), 1)
                self.assertEqual(writes[0]["selection"]["key"], "udid:test-usb")
                self.assertEqual(rig.ipc("connect"), "ok")
                args = await_value(lambda: rig.events("systemd-run"), "USB launch with saved settings")[0]
                expected = ["--transport=usb", "--usb-udid=test-usb", "--expect-id=test-install"]
                expected += (["--position=above", "--encoder=auto", "--fps=15"] if existing else
                             ["--position=left", "--scale=2", "--encoder=x264", "--fps=24",
                              "--bitrate=12000000", "--hidden-cursor"])
                self.assertEqual(args[args.index("--transport=usb"):], expected)

    def test_disconnect_unit_inactive_with_confirmed_clean_exit_does_not_escalate(self):
        rig = self.rig(no_stop_bye=True).start_server().start_shell()
        rig.streaming()
        self.assertEqual(rig.ipc("disconnect"), "ok")
        rig.wait_status("ended", reason="stopped")
        self.assertEqual(rig.events("socket"), [{"type": "stop"}])
        self.assertEqual(rig.system_stops(), [])
        self.assertEqual(rig.stop_evidence_checks(), 1)
        self.assertEqual(rig.events("notify-send"), [])

    def test_disconnect_stop_timeout_falls_back_to_systemctl(self):
        cases = [("stopped", {"fallback_exit_evidence": CLEAN_EXIT}),
                 ("stop_unconfirmed", {"recover": {"removed": ["OD-test"]}}),
                 ("crashed", {"fallback_exit_evidence": "Result=timeout\nExecMainCode=2\nExecMainStatus=9\n"})]
        for reason, opts in cases:
            with self.subTest(reason=reason):
                rig = self.rig(ignore_stop=True, **opts).start_server().start_shell()
                session = rig.streaming()
                now = time.monotonic()
                self.assertEqual(rig.ipc("disconnect"), "ok")
                pending = rig.wait_status("stopping", "streaming")
                self.assertEqual(pending["output"], session["output"])
                self.assertEqual(pending["receiver"], session["receiver"])
                ended = rig.wait_status("ended", reason=reason, seconds=16)
                self.assertGreaterEqual(time.monotonic() - now, 9)
                self.assertIsNone(ended["output"])
                self.assertEqual(rig.events("socket"), [{"type": "stop"}])
                self.assertEqual(len(rig.system_stops()), 1)
                self.assertEqual(rig.stop_evidence_checks(), 1)
                await_value(lambda: not rig.marker.exists(), "marker cleared after verified cleanup")
                if reason == "crashed":
                    self.assertEqual(len(await_value(lambda: rig.events("notify-send"), "crash notice")), 1)
                else:
                    self.assertEqual(rig.events("notify-send"), [])
                if reason == "stop_unconfirmed":
                    self.assertEqual(ended["notice"]["tone"], "dim")
                    self.assertEqual(ended["notice"]["actions"], ["reconnect", "openLogs"])

    def test_skipped_stop_recovery_does_not_poison_next_session(self):
        rig = self.rig(no_stop_bye=True, recover={"skipped": ["OD-test"]}).start_server().start_shell()
        rig.streaming()
        self.assertEqual(rig.ipc("disconnect"), "ok")
        rig.wait_status("stale", reason="stale")
        self.assertTrue(rig.marker.exists())
        rig.update(recover={})
        rig.harness("recheck")
        rig.wait_status("idle")
        await_value(lambda: not rig.marker.exists(), "recheck removed old marker after successful sweep")
        self.assertEqual(rig.ipc("connect"), "ok")
        await_value(lambda: rig.events("systemd-run"), "second session launch")
        rig.start_server()
        rig.streaming()
        self.assertEqual(rig.ipc("disconnect"), "ok")
        rig.wait_status("ended", reason="stopped")
        self.assertEqual(rig.events("socket"), [{"type": "stop"}, {"type": "stop"}])
        self.assertEqual(rig.stop_evidence_checks(), 2)
        self.assertEqual(rig.system_stops(), [])

    def test_connect_queues_unit_check_behind_old_stopping_poll(self):
        rig = self.rig(ignore_stop=True).start_server().start_shell()
        rig.streaming()
        rig.write("hold-unit-poll", "")
        self.assertEqual(rig.ipc("disconnect"), "ok")
        await_value(lambda: rig.events("unit-poll-blocked"), "in-flight unit poll")
        rig.write("bye", "stopped")
        rig.wait_status("ended", reason="stopped")
        self.assertEqual(rig.ipc("connect"), "ok")
        self.assertEqual(rig.status()["phase"], "resolving")
        self.assertEqual(rig.events("systemd-run"), [])
        rig.write("release-unit-poll", "")
        await_value(lambda: rig.events("systemd-run"), "launch after queued unit check")
        (rig.path / "bye").unlink()
        rig.start_server()
        rig.streaming()

    def test_teardown_error_keeps_marker_and_manual_recover_removes_it(self):
        rig = self.rig(ignore_stop=True, recover={"removed": ["OD-test"]}).start_server().start_shell()
        rig.streaming()
        self.assertEqual(rig.ipc("disconnect"), "ok")
        rig.write("bye", "error")
        doc = rig.wait_status("ended", reason="error")
        self.assertIn("recover", doc["notice"]["actions"])
        self.assertEqual(doc["output"]["name"], "OD-test")
        self.assertTrue(rig.marker.exists())
        rig.harness("recover")
        rig.wait_status("idle", reason="recovered")
        await_value(lambda: not rig.marker.exists(), "manual recovery removed marker")
        self.assertEqual(rig.calls("--recover"), 1)

    def test_oversized_partial_line_drops_until_newline_then_resumes(self):
        rig = self.rig(oversize_gate=True, no_stats=True).start_server().start_shell()
        rig.wait_status("attached", "streaming")
        rig.write("start-oversize", "")
        await_value(lambda: rig.events("oversize-partial-sent"), "oversized partial line without LF")
        self.assertEqual(rig.status()["receiver"]["name"], "Test iPad")
        rig.write("end-oversize", "")
        doc = rig.wait_status("attached", "streaming", has_stats=True)
        self.assertEqual(doc["receiver"]["name"], "After overflow")
        self.assertEqual(doc["stats"]["fps"], 29)
        self.assertEqual(rig.events("notify-send"), [])

    def test_split_utf8_across_socket_reads_preserves_receiver_name(self):
        rig = self.rig(split_utf8=True, no_stats=True).start_server().start_shell()
        rig.wait_status("attached", "streaming")
        rig.write("send-split-utf8", "")
        await_value(lambda: rig.events("split-utf8-sent"), "split UTF-8 chunks sent")
        expected = "Café — Studio’s iPad"
        doc = await_value(lambda: (s if (s := rig.status()).get("receiver", {}).get("name") == expected else None),
                          "exact UTF-8 receiver name after split reads")
        self.assertEqual(doc["receiver"]["name"], expected)
        self.assertNotIn("\ufffd", doc["receiver"]["name"])

    def test_split_listing_json_preserves_non_ascii_receiver_name(self):
        expected = "Café — Studio’s iPad"
        row = receiver() | {"name": expected}
        rig = self.rig(receivers=[row], split_list_ascii=True).start_shell()
        rig.wait_status("idle")
        rig.ipc("rescan")
        await_value(lambda: (rig.status().get("scan") or {}).get("count") == 1, "split ASCII listing scan")
        self.assertEqual(rig.harness("selectReceiver", "0"), "true")
        selected = rig.status().get("selection") or {}
        self.assertEqual(selected.get("name"), expected)
        self.assertNotIn("\ufffd", selected.get("name", ""))

    def test_crash_without_bye_recovers_and_notifies_once(self):
        rig = self.rig(recover={"removed": ["OD-test"]}).start_server().start_shell()
        rig.streaming()
        rig.stop_server(inactive=True)
        doc = rig.wait_status("ended", reason="crashed")
        self.assertEqual(doc["notice"]["tone"], "urgent")
        self.assertEqual(doc["notice"]["titleKey"], "end.crash_removed.title")
        await_value(lambda: rig.events("notify-send"), "crash notification")
        self.assertEqual(rig.calls("--recover"), 1)
        # Opening the panel still shows the reason, not another notification.
        rig.update(recover={})
        rig.harness("panelOpened")
        await_value(lambda: rig.calls("--recover") == 2, "panel recheck")
        rig.wait_status("ended", reason="crashed")
        self.assertEqual(len(rig.events("notify-send")), 1)

    def test_notification_gating_for_every_bye_reason_and_markup_neutralization(self):
        malicious = '<img src="http://127.0.0.1:9/x">&<b>'
        for reason, notify in [("stopped", False), ("receiver_closed", False), ("lease_expired", True),
                               ("receiver_withdrawn", True), ("receiver_refused", True),
                               ("identity_mismatch", True), ("error", True)]:
            with self.subTest(reason=reason):
                rig = self.rig(name=malicious, invalid_lines=True).start_server().start_shell()
                self.assertEqual(rig.streaming()["receiver"]["name"], malicious)
                self.assertEqual(rig.events("notify-send"), [])
                rig.write("bye", reason)
                rig.wait_status("ended", reason=reason)
                if reason == "error":
                    await_value(lambda: rig.marker.exists(), "marker to be kept after error bye")
                else:
                    await_value(lambda: not rig.marker.exists(), "marker to be removed after bye")
                if notify:
                    notifications = await_value(lambda: rig.events("notify-send"), "notification")
                    self.assertEqual(len(notifications), 1)
                    title, body = notifications[0][-2:]
                    self.assertIn("&lt;img", body)
                    self.assertIn("&amp;&lt;b&gt;", body)
                    self.assertNotIn("<", body)
                    self.assertLessEqual(max(len(title), len(body)), 200)
                else:
                    self.assertEqual(rig.events("notify-send"), [])

    def test_external_session_appearing_on_connect_including_launch_race(self):
        for opts in [{"recover_exit": 10}, {"launch_exit": 10}]:
            with self.subTest(opts=opts):
                rig = self.rig().start_shell()
                rig.wait_status("idle")
                rig.update(**opts)
                self.assertEqual(rig.ipc("connect"), "ok")
                rig.wait_status("external", reason="external")
                self.assertEqual(rig.ipc("disconnect"), "external")
                self.assertEqual(len(rig.events("systemd-run")), int("launch_exit" in opts))
                self.assertEqual(rig.system_stops(), [])

    def test_external_control_socket_is_not_adopted_when_transient_unit_loses_lock(self):
        rig = self.rig().start_shell()
        rig.wait_status("idle")
        self.assertEqual(rig.ipc("connect"), "ok")
        await_value(lambda: rig.events("systemd-run"), "launch accepted by systemd-run")
        # The real systemd-run returns after dispatch; exit 10 is reported by
        # the backend, not necessarily the command. A terminal session can
        # own the socket during that brief startup window.
        rig.update(recover_exit=10)
        rig.start_server(active=False, external=True)
        await_value(lambda: rig.events("peer-closed"), "controller rejecting the peer PID")
        self.assertFalse(rig.marker.exists())
        self.assertEqual(rig.harness("writes"), "[]")
        rig.write("unit", "failed")
        rig.wait_status("external", reason="external")
        self.assertEqual(rig.events("socket"), [])
        self.assertEqual(rig.system_stops(), [])

    def test_restart_in_grace_then_after_grace(self):
        rig = self.rig(grace=2.5).start_server().start_shell()
        rig.streaming()
        await_value(lambda: rig.marker.exists(), "marker written on attach")
        recorded = json.loads(rig.marker.read_text())
        rig.stop_shell()
        rig.start_shell().streaming()
        self.assertEqual(rig.marker.exists(), True)
        self.assertEqual(json.loads(rig.marker.read_text()), recorded)
        self.assertEqual(len(rig.events("accept")), 2)
        rig.stop_shell()
        await_value(lambda: rig.events("lease-expired-offline"), "lease expiry while shell is gone")
        rig.start_shell()
        doc = rig.wait_status("ended", reason="shell_was_away")
        self.assertEqual(doc["notice"]["tone"], "dim")
        self.assertIn("reconnect", doc["notice"]["actions"])
        self.assertEqual(rig.events("notify-send"), [])
        self.assertEqual(rig.events("socket"), [])

    def test_hot_reload_releases_socket_without_sending_stop(self):
        rig = self.rig().start_server().start_shell()
        rig.streaming()
        await_value(lambda: rig.marker.exists(), "marker written before reload")
        recorded = json.loads(rig.marker.read_text())
        rig.harness("reload")
        await_value(lambda: len(rig.events("accept")) == 2, "reattach after service reload")
        rig.streaming()
        self.assertEqual(json.loads(rig.marker.read_text()), recorded)
        self.assertEqual(rig.events("socket"), [])
        self.assertEqual(rig.system_stops(), [])

    def test_rapid_rescan_coalesces_and_connect_waits_for_fresh_scan(self):
        rig = self.rig(scan_gate=True).start_shell()
        rig.wait_status("idle")
        rig.ipc("rescan")
        await_value(lambda: rig.events("scan-blocked"), "first scan held")
        for _ in range(8):
            rig.ipc("rescan")
        self.assertEqual(rig.calls("--list"), 1, "no overlapping scanner")
        rig.update(scan_gate=False)
        rig.write("scan-release", "")
        await_value(lambda: rig.calls("--list") == 2 and not rig.status().get("scanning"), "coalesced scan")
        self.assertEqual(rig.calls("--list"), 2)
        caps = rig.calls("--capabilities")
        rig.harness("panelOpened")
        await_value(lambda: rig.calls("--capabilities") == caps + 1, "panel open re-probe")
        rig.wait_status("idle")
        self.assertEqual(rig.calls("--list"), 2, "fresh panel cache should not start another scan")
        (rig.path / "scan-release").unlink()
        rig.update(scan_gate=True)
        rig.ipc("rescan")
        await_value(lambda: len(rig.events("scan-blocked")) == 2, "ordinary scan held")
        rig.update(scan_gate=False, receivers=[receiver() | {"install_id": "fresh-install"}])
        self.assertEqual(rig.ipc("connect"), "ok")
        await_value(lambda: rig.calls("--recover") == 3, "connect preflight reached recovery")
        rig.write("scan-release", "")
        args = await_value(lambda: rig.events("systemd-run"), "launch after fresh scan")[0]
        self.assertIn("--expect-id=fresh-install", args)
        self.assertEqual(rig.calls("--list"), 4)


if __name__ == "__main__":
    suite = unittest.main(verbosity=2, exit=False)
    if suite.result.wasSuccessful():
        print("Per-test teardown verified all spawned processes exited and were reaped.")
    sys.exit(not suite.result.wasSuccessful())
