//! Seam 1: the built Backend binary, driven at its process boundary with a
//! synthetic source and an in-test fake receiver. No compositor required.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use opendisplay_hypr::wire::encode_frame;
use serde_json::Value;

use opendisplay_hypr::transport::usbmux::{
    decode_plist_body, decode_plist_header, encode_plist_packet,
};

/// An isolated USB daemon which exposes one wired and one network device.
fn fake_mux(path: &Path, app_port: u16) {
    use plist::{Dictionary, Value};
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let Ok(mut socket) = socket else { break };
            // The fixture's lifetime is the test process, just like the fake receiver.
            std::thread::spawn(move || {
                let mut header = [0; 16];
                if socket.read_exact(&mut header).is_err() {
                    return;
                }
                let (len, tag) = decode_plist_header(&header).unwrap();
                let mut body = vec![0; len as usize - 16];
                socket.read_exact(&mut body).unwrap();
                let request = decode_plist_body(&body).unwrap();
                let device = |id: i64, connection: &str, udid: &str| {
                    let properties: Dictionary = [
                        ("DeviceID".to_owned(), Value::Integer(id.into())),
                        (
                            "ConnectionType".to_owned(),
                            Value::String(connection.into()),
                        ),
                        ("SerialNumber".to_owned(), Value::String(udid.into())),
                    ]
                    .into_iter()
                    .collect();
                    Value::Dictionary(
                        [("Properties".to_owned(), Value::Dictionary(properties))]
                            .into_iter()
                            .collect(),
                    )
                };
                let mut reply = Dictionary::new();
                if request["MessageType"].as_string() == Some("ListDevices") {
                    reply.insert(
                        "DeviceList".into(),
                        Value::Array(vec![
                            device(2, "Network", "FAKE-NETWORK"),
                            device(1, "USB", "FAKE-USB"),
                        ]),
                    );
                    let _ = socket.write_all(&encode_plist_packet(&reply, tag).unwrap());
                    return;
                }
                assert_eq!(request["MessageType"].as_string(), Some("Connect"));
                assert_eq!(request["DeviceID"].as_signed_integer(), Some(1));
                let port = request["PortNumber"].as_signed_integer().unwrap();
                let peer = (port == opendisplay_hypr::transport::mux_port(9000))
                    .then(|| TcpStream::connect(("127.0.0.1", app_port)).ok())
                    .flatten();
                reply.insert("MessageType".into(), Value::String("Result".into()));
                reply.insert(
                    "Number".into(),
                    Value::Integer(if peer.is_some() { 0i64 } else { 3i64 }.into()),
                );
                if socket
                    .write_all(&encode_plist_packet(&reply, tag).unwrap())
                    .is_err()
                {
                    return;
                }
                if let Some(mut peer) = peer {
                    let mut socket_reader = socket.try_clone().unwrap();
                    let mut peer_writer = peer.try_clone().unwrap();
                    let copy = std::thread::spawn(move || {
                        let _ = std::io::copy(&mut socket_reader, &mut peer_writer);
                        let _ = peer_writer.shutdown(std::net::Shutdown::Write);
                    });
                    let _ = std::io::copy(&mut peer, &mut socket);
                    let _ = socket.shutdown(std::net::Shutdown::Both);
                    let _ = copy.join();
                }
            });
        }
    });
}

const BIN: &str = env!("CARGO_BIN_EXE_opendisplay-hypr");
const PATIENCE: Duration = Duration::from_secs(20);

/// Accepts connections forever; each gets a `hello` and periodic pings.
fn fake_receiver(id: Option<&str>) -> u16 {
    fake_receiver_after(id, Duration::ZERO)
}

/// As [`fake_receiver`], but the `hello` is held back so a test can attach
/// to the control socket before the handshake.
fn fake_receiver_after(id: Option<&str>, hello_delay: Duration) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let id = id.map(str::to_owned);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let id = id.clone();
            std::thread::spawn(move || {
                std::thread::sleep(hello_delay);
                serve_receiver(stream, id.as_deref());
            });
        }
    });
    port
}

fn serve_receiver(mut stream: TcpStream, id: Option<&str>) {
    let id = id.map(|id| format!(r#","id":"{id}""#)).unwrap_or_default();
    let hello =
        format!(r#"{{"type":"hello","pixelsWide":640,"pixelsHigh":480,"scale":1{id},"pv":3}}"#);
    if stream.write_all(&encode_frame(hello.as_bytes())).is_err() {
        return;
    }
    let mut drain = stream.try_clone().unwrap();
    std::thread::spawn(move || {
        let mut sink = [0u8; 65536];
        while matches!(drain.read(&mut sink), Ok(n) if n > 0) {}
    });
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if stream
            .write_all(&encode_frame(br#"{"type":"ping","t":1}"#))
            .is_err()
        {
            return;
        }
    }
}

fn unused_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Backend {
    child: Child,
    runtime_dir: tempfile::TempDir,
}

impl Backend {
    fn command(runtime_dir: &Path) -> Command {
        let mut command = Command::new(BIN);
        command
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("USBMUXD_SOCKET_ADDRESS", runtime_dir.join("usb.sock"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    fn spawn(port: u16, args: &[&str]) -> Self {
        let runtime_dir = tempfile::tempdir().unwrap();
        fake_mux(&runtime_dir.path().join("usb.sock"), port);
        let child = Self::command(runtime_dir.path())
            .args(["--source", "testpattern", "--encoder", "x264"])
            .args(args)
            .spawn()
            .unwrap();
        Self { child, runtime_dir }
    }

    fn socket_path(&self) -> PathBuf {
        self.runtime_dir.path().join("sidecarchy/control.sock")
    }

    fn connect(&self) -> Control {
        let path = self.socket_path();
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Ok(stream) = UnixStream::connect(&path) {
                stream.set_read_timeout(Some(PATIENCE)).unwrap();
                return Control {
                    reader: BufReader::new(stream.try_clone().unwrap()),
                    writer: stream,
                };
            }
            assert!(Instant::now() < deadline, "control socket never appeared");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn signal(&self, signal: libc::c_int) {
        // SAFETY: signalling our own live child.
        unsafe { libc::kill(self.child.id() as libc::pid_t, signal) };
    }

    fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "backend did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Control {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

impl Control {
    /// Next line, or `None` once the Backend closed the connection.
    fn next(&mut self) -> Option<Value> {
        let mut line = String::new();
        match self.reader.read_line(&mut line).expect("line in time") {
            0 => None,
            _ => Some(serde_json::from_str(&line).expect("one JSON object per line")),
        }
    }

    fn send(&mut self, kind: &str) {
        writeln!(self.writer, r#"{{"type":"{kind}"}}"#).unwrap();
    }

    /// Read until a line matches, returning every line seen (match last).
    fn until(&mut self, pred: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let line = self.next().expect("connection open while waiting");
            let done = pred(&line);
            seen.push(line);
            if done {
                return seen;
            }
        }
    }

    fn until_state(&mut self, state: &str) -> Value {
        self.until(|line| line["type"] == "state" && line["state"] == state)
            .pop()
            .unwrap()
    }

    /// Drain to EOF and return the lines.
    fn rest(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.next()).collect()
    }
}

fn stdout_json(output: std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("stdout is exactly one JSON document")
}

#[test]
fn capabilities_json_is_the_hello_object() {
    let dir = tempfile::tempdir().unwrap();
    let output = Backend::command(dir.path())
        .args(["--capabilities", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(std::str::from_utf8(&output.stdout).unwrap().is_ascii());
    let doc = stdout_json(output);
    assert_eq!(doc["type"], "hello");
    assert_eq!(doc["proto"], 1);
    assert_eq!(doc["features"], serde_json::json!(["usb"]));
    assert!(doc["backend_version"].is_string());
    assert!(doc["pid"].is_u64());
}

#[test]
fn list_json_is_one_schema_tagged_document() {
    let dir = tempfile::tempdir().unwrap();
    fake_mux(&dir.path().join("usb.sock"), unused_port());
    let output = Backend::command(dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .args(["--list", "--json"])
        .output()
        .unwrap();
    // A failed transport is reported in `errors`, not the exit code.
    assert_eq!(output.status.code(), Some(0));
    assert!(std::str::from_utf8(&output.stdout).unwrap().is_ascii());
    let doc = stdout_json(output);
    assert_eq!(doc["schema"], 1);
    assert!(doc["receivers"].is_array());
    assert!(doc["errors"].get("wifi").is_some() && doc["errors"].get("usb").is_some());
    let rows = doc["receivers"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(doc["errors"]["wifi"], Value::Null);
    for row in rows {
        assert!(row["key"].is_string() && row["known"].is_boolean());
        assert!(row["transport"] == "usb");
    }
}

#[test]
fn controlled_session_reports_states_and_stops_on_command() {
    let port = fake_receiver(Some("FAKE-1"));
    let mut backend = Backend::spawn(port, &["--control-socket", "--expect-id", "FAKE-1"]);
    let mut control = backend.connect();

    let hello = control.next().unwrap();
    assert_eq!(hello["type"], "hello", "hello is the first line");
    assert_eq!(hello["proto"], 1);
    assert_eq!(hello["pid"], backend.child.id());
    let first = control.next().unwrap();
    assert_eq!(first["type"], "state", "a full state follows hello");

    let streaming = control.until_state("streaming");
    assert_eq!(streaming["receiver"]["transport"], "usb");
    assert_eq!(streaming["receiver"]["udid"], "FAKE-USB");
    assert_eq!(streaming["receiver"]["install_id"], "FAKE-1");
    assert_eq!(streaming["receiver"]["protocol_version"], 3);
    assert_eq!(streaming["lease"]["attached"], true);
    assert_eq!(streaming["last_error"], Value::Null);

    // 1 Hz stats while a connection is open.
    let stats = control.until(|line| line["type"] == "stats").pop().unwrap();
    for field in ["fps", "encode_ms", "queue_bytes", "phone"] {
        assert!(stats.get(field).is_some(), "stats.{field}");
    }

    // A second Session is refused by the Session lock.
    let second = Backend::command(backend.runtime_dir.path())
        .args(["--source", "testpattern"])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(10));

    // `ctl status` prints the state document.
    let ctl = Backend::command(backend.runtime_dir.path())
        .args(["ctl", "status"])
        .output()
        .unwrap();
    assert_eq!(ctl.status.code(), Some(0));
    assert_eq!(stdout_json(ctl)["state"], "streaming");

    control.send("status");
    control.until_state("streaming");

    control.send("stop");
    let rest = control.rest();
    let bye = rest.last().expect("lines after stop");
    assert_eq!(bye["type"], "bye", "bye is the last line");
    assert_eq!(bye["reason"], "stopped");
    assert!(
        rest.iter()
            .any(|line| line["type"] == "state" && line["state"] == "stopping")
    );
    assert_eq!(backend.wait().code(), Some(0));
    assert!(!backend.socket_path().exists(), "socket removed on exit");
}

#[test]
fn identity_mismatch_ends_the_session_with_13() {
    let port = fake_receiver_after(Some("SOMEONE-ELSE"), Duration::from_secs(1));
    let mut backend = Backend::spawn(port, &["--control-socket", "--expect-id", "MINE"]);
    let mut control = backend.connect();
    let rest = control.rest();
    let bye = rest.last().unwrap();
    assert_eq!(bye["type"], "bye");
    assert_eq!(bye["reason"], "identity_mismatch");
    assert!(
        !rest.iter().any(|line| line["state"] == "streaming"),
        "a mismatched receiver never streams"
    );
    assert_eq!(backend.wait().code(), Some(13));
}

#[test]
fn receiver_without_an_id_proceeds_as_unverified() {
    let port = fake_receiver(None);
    let mut backend = Backend::spawn(port, &["--control-socket", "--expect-id", "MINE"]);
    let mut control = backend.connect();
    let streaming = control.until_state("streaming");
    assert_eq!(streaming["receiver"]["install_id"], Value::Null);
    assert_eq!(streaming["last_error"], "receiver identity unverified");
    backend.signal(libc::SIGTERM);
    assert_eq!(backend.wait().code(), Some(0));
}

#[test]
fn refused_at_start_ends_a_controlled_session_with_13() {
    let port = unused_port();
    let mut backend = Backend::spawn(port, &["--control-socket"]);
    let mut control = backend.connect();
    let bye = control.rest().pop().unwrap();
    assert_eq!(bye["reason"], "receiver_refused");
    assert_eq!(backend.wait().code(), Some(13));
}

#[test]
fn lease_expiry_stops_cleanly() {
    let port = fake_receiver(Some("FAKE-1"));
    let mut backend = Backend::spawn(port, &["--control-socket", "--lease-grace", "1"]);
    let mut control = backend.connect();
    control.until_state("streaming");
    drop(control);
    let started = Instant::now();
    assert_eq!(backend.wait().code(), Some(0));
    assert!(started.elapsed() >= Duration::from_millis(900));

    // Reattaching within the grace keeps the Session alive.
    let mut backend = Backend::spawn(port, &["--control-socket", "--lease-grace", "1"]);
    let mut control = backend.connect();
    control.until_state("streaming");
    drop(control);
    std::thread::sleep(Duration::from_millis(300));
    let mut control = backend.connect();
    std::thread::sleep(Duration::from_millis(1500));
    control.send("status");
    control.until_state("streaming");
    drop(control);
    assert_eq!(backend.wait().code(), Some(0));
}

#[test]
fn lease_grace_runs_from_start_when_nothing_attaches() {
    let port = fake_receiver(Some("FAKE-1"));
    let mut backend = Backend::spawn(port, &["--control-socket", "--lease-grace", "1"]);
    assert_eq!(backend.wait().code(), Some(0));
    assert!(!backend.socket_path().exists());
}

#[test]
fn ctl_stop_ends_the_session_cleanly() {
    let port = fake_receiver(Some("FAKE-1"));
    let mut backend = Backend::spawn(port, &["--control-socket"]);
    backend.connect().until_state("streaming");
    let ctl = Backend::command(backend.runtime_dir.path())
        .args(["ctl", "stop"])
        .output()
        .unwrap();
    assert_eq!(ctl.status.code(), Some(0));
    assert_eq!(stdout_json(ctl)["reason"], "stopped");
    assert_eq!(backend.wait().code(), Some(0));

    // With no Session, ctl fails.
    let ctl = Backend::command(backend.runtime_dir.path())
        .args(["ctl", "status"])
        .output()
        .unwrap();
    assert_eq!(ctl.status.code(), Some(1));
}

#[test]
fn sigterm_and_sigint_take_the_same_graceful_path() {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        let port = fake_receiver(Some("FAKE-1"));
        let mut backend = Backend::spawn(port, &["--control-socket"]);
        let mut control = backend.connect();
        control.until_state("streaming");
        backend.signal(signal);
        let bye = control.rest().pop().unwrap();
        assert_eq!(bye["type"], "bye");
        assert_eq!(bye["reason"], "stopped");
        assert_eq!(backend.wait().code(), Some(0));
    }
}

#[test]
fn plain_cli_is_unchanged_without_the_new_flags() {
    let port = fake_receiver(Some("FAKE-1"));
    let mut backend = Backend::spawn(port, &[]);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(
        backend.child.try_wait().unwrap().is_none(),
        "still streaming"
    );
    assert!(
        !backend.socket_path().exists(),
        "no socket without the flag"
    );
    backend.signal(libc::SIGINT);
    assert_eq!(backend.wait().code(), Some(0));

    // Without Controlled mode the CLI keeps waiting for a receiver.
    let port = unused_port();
    let mut backend = Backend::spawn(port, &[]);
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        backend.child.try_wait().unwrap().is_none(),
        "still redialing"
    );
    backend.signal(libc::SIGTERM);
    assert_eq!(backend.wait().code(), Some(0));
}

#[test]
fn marker_cli_round_trip_and_security_validation() {
    use std::os::unix::fs::symlink;

    let runtime_dir = tempfile::tempdir().unwrap();
    let dir_arg = format!("--runtime-dir={}", runtime_dir.path().display());

    // Read when absent exits 0 with empty stdout.
    let empty = Command::new(BIN)
        .args(["marker", "read", &dir_arg])
        .output()
        .unwrap();
    assert_eq!(empty.status.code(), Some(0));
    assert!(empty.stdout.is_empty());

    // Write via stdin and read back.
    let mut child = Command::new(BIN)
        .args(["marker", "write", &dir_arg])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("{\"pid\":999,\"expectedId\":\"Café — iPad\"}\n".as_bytes())
        .unwrap();
    let write_out = child.wait_with_output().unwrap();
    assert_eq!(
        write_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&write_out.stderr)
    );

    let read = Command::new(BIN)
        .args(["marker", "read", &dir_arg])
        .output()
        .unwrap();
    assert_eq!(read.status.code(), Some(0));
    let line = String::from_utf8(read.stdout).unwrap();
    assert!(line.is_ascii(), "marker read must emit pure ASCII: {line}");
    let parsed: Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(parsed["pid"], 999);
    assert_eq!(parsed["expectedId"], "Café — iPad");

    // Clear removes it.
    let clear = Command::new(BIN)
        .args(["marker", "clear", &dir_arg])
        .output()
        .unwrap();
    assert_eq!(clear.status.code(), Some(0));
    let after = Command::new(BIN)
        .args(["marker", "read", &dir_arg])
        .output()
        .unwrap();
    assert_eq!(after.status.code(), Some(0));
    assert!(after.stdout.is_empty());

    // Symlink target fails closed.
    let decoy = runtime_dir.path().join("decoy");
    std::fs::write(&decoy, "secret").unwrap();
    symlink(
        &decoy,
        runtime_dir.path().join("sidecarchy/controller.json"),
    )
    .unwrap();
    let sym_read = Command::new(BIN)
        .args(["marker", "read", &dir_arg])
        .output()
        .unwrap();
    assert_ne!(sym_read.status.code(), Some(0));

    // Oversize input fails closed.
    let fresh = tempfile::tempdir().unwrap();
    let fresh_arg = format!("--runtime-dir={}", fresh.path().display());
    let mut big = Command::new(BIN)
        .args(["marker", "write", &fresh_arg])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    big.stdin
        .take()
        .unwrap()
        .write_all(format!("{{\"x\":\"{}\"}}\n", "a".repeat(2500)).as_bytes())
        .unwrap();
    assert_ne!(big.wait().unwrap().code(), Some(0));
}

#[test]
fn control_socket_emits_pure_ascii_json_lines() {
    let port = fake_receiver(Some("Café-—-Studio’s-😀"));
    let mut backend = Backend::spawn(port, &["--control-socket"]);
    let sock = backend.socket_path();
    let until = Instant::now() + PATIENCE;
    while !sock.exists() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(25));
    }
    let stream = UnixStream::connect(&sock).unwrap();
    let mut reader = BufReader::new(stream);
    let mut lines = Vec::new();
    for _ in 0..3 {
        let mut raw = String::new();
        reader.read_line(&mut raw).unwrap();
        assert!(raw.is_ascii(), "socket line must be ASCII: {raw:?}");
        lines.push(raw);
    }
    let ctl = Backend::command(backend.runtime_dir.path())
        .args(["ctl", "stop"])
        .output()
        .unwrap();
    assert_eq!(ctl.status.code(), Some(0));
    let _ = backend.wait();
    assert!(lines.iter().any(|l| l.contains("\\u")));
}

#[test]
fn network_arguments_do_not_open_a_plaintext_connection() {
    let dir = tempfile::tempdir().unwrap();
    for (args, code) in [
        (&["--transport", "wifi"][..], 1),
        (&["--host", "127.0.0.1"][..], 2),
        (&["--transport", "usb", "--host", "127.0.0.1"][..], 1),
    ] {
        let output = Backend::command(dir.path()).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code));
    }
}

#[test]
fn a_disconnected_usb_session_retries_only_usb() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (disconnect, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut peer, _) = listener.accept().unwrap();
        drop(listener); // The fake device now refuses future USB Connect calls.
        peer.write_all(&encode_frame(
            br#"{"type":"hello","pixelsWide":640,"pixelsHigh":480,"scale":1,"id":"FAKE-1","pv":3}"#,
        ))
        .unwrap();
        wait.recv_timeout(PATIENCE).unwrap();
        peer.shutdown(std::net::Shutdown::Both).unwrap();
    });
    let mut backend = Backend::spawn(port, &["--control-socket", "--transport", "auto"]);
    let mut control = backend.connect();
    assert_eq!(
        control.until_state("streaming")["receiver"]["transport"],
        "usb"
    );
    disconnect.send(()).unwrap();
    assert_eq!(
        control.until_state("retrying")["receiver"]["transport"],
        "usb"
    );
    control.send("stop");
    assert_eq!(backend.wait().code(), Some(0));
}
