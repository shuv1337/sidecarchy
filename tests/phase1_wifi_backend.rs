//! Exercise the shipped CLI with ephemeral identities and outbound loopback TLS.
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use opendisplay_hypr::transport::{
    ALPN_PAIRING, ALPN_STREAMING, DeviceIdentity, MtlsServerAcceptor, pair_tag,
};
use opendisplay_hypr::wire::{LengthLimits, read_frame, write_frame};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;
use tokio_rustls::server::TlsStream;

const WAIT: Duration = Duration::from_secs(12);
struct Fixture {
    root: tempfile::TempDir,
    data: PathBuf,
    ipad: DeviceIdentity,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        Self {
            root,
            data,
            ipad: DeviceIdentity::generate().unwrap(),
        }
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_opendisplay-hypr"));
        cmd.env("OPENDISPLAY_DATA_DIR", &self.data)
            .env("XDG_RUNTIME_DIR", self.root.path())
            .env("XDG_STATE_HOME", self.root.path().join("state"))
            .env("XDG_CONFIG_HOME", self.root.path().join("config"))
            .env(
                "USBMUXD_SOCKET_ADDRESS",
                self.root.path().join("absent.sock"),
            )
            .env("TOKIO_WORKER_THREADS", "2")
            .env("PATH", self.root.path())
            .kill_on_drop(true);
        cmd
    }
    async fn cli(&self, args: &[&str]) -> std::process::Output {
        timeout(WAIT, self.command().args(args).output())
            .await
            .unwrap()
            .unwrap()
    }
    fn sender(&self) -> DeviceIdentity {
        DeviceIdentity::from_pkcs8_der(&fs::read(self.data.join("identity/key.pkcs8")).unwrap())
            .unwrap()
    }
    fn records(&self) -> Value {
        serde_json::from_slice(&fs::read(self.data.join("paired.json")).unwrap()).unwrap()
    }
    async fn ceremony(&self) -> Ceremony {
        let mut child = self
            .command()
            .args(["pair", "--qr", "--json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let ready = event(&mut output).await;
        assert_eq!(ready["type"], "ready");
        assert_eq!(ready["expires_in_s"], 120);
        assert!(ready["qr_matrix"].as_array().unwrap().iter().all(|row| {
            row.as_array()
                .unwrap()
                .iter()
                .all(|x| matches!(x.as_u64(), Some(0 | 1)))
        }));
        Ceremony {
            input: child.stdin.take(),
            child,
            output,
            tx: ready["tx_id"].as_str().unwrap().into(),
            token: ready["qr_uri"]
                .as_str()
                .unwrap()
                .split("&tok=")
                .nth(1)
                .unwrap()
                .into(),
        }
    }
    async fn accept(&self, listener: &TcpListener, alpn: &[u8]) -> TlsStream<TcpStream> {
        let acceptor = MtlsServerAcceptor::new(&self.ipad, vec![self.sender().pin], alpn).unwrap();
        let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
        timeout(WAIT, acceptor.accept(tcp))
            .await
            .unwrap()
            .unwrap()
            .0
    }
    fn commit(&self, token: &str, port: u16) -> Value {
        json!({"type":"pairCommit","tok":token,"receiver_id":self.ipad.device_id,"name":"Test tablet","stream_port":port})
    }
    async fn candidate(&self, q: &mut Ceremony, port: u16) -> TlsStream<TcpStream> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        q.dial(listener.local_addr().unwrap()).await;
        let mut tls = self.accept(&listener, ALPN_PAIRING).await;
        send(&mut tls, self.commit(&q.token, port)).await;
        q.candidate(&self.ipad).await;
        tls
    }
    async fn enroll(&self, port: u16) {
        let mut q = self.ceremony().await;
        let mut tls = self.candidate(&mut q, port).await;
        q.cmd("confirm", json!({})).await;
        let ack = recv(&mut tls).await;
        assert_eq!(ack["type"], "pairAck");
        assert_eq!(ack["status"], "ok");
        assert_eq!(ack["sender_id"], self.sender().device_id);
        q.terminal("paired").await;
    }
    fn session(&self) -> Child {
        self.command()
            .args([
                "--source",
                "testpattern",
                "--wifi-mtls",
                "--transport=wifi",
                "--paired-id",
                &self.ipad.device_id,
                "--control-socket",
                "--lease-grace",
                "0",
            ])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }
}

struct Ceremony {
    child: Child,
    input: Option<ChildStdin>,
    output: Lines<BufReader<ChildStdout>>,
    tx: String,
    token: String,
}
async fn event(lines: &mut Lines<BufReader<ChildStdout>>) -> Value {
    let line = timeout(WAIT, lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(line.is_ascii());
    serde_json::from_str(&line).unwrap()
}
impl Ceremony {
    async fn cmd(&mut self, kind: &str, mut body: Value) {
        body["type"] = json!(kind);
        body["tx_id"] = json!(self.tx);
        self.input
            .as_mut()
            .unwrap()
            .write_all(format!("{body}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn dial(&mut self, addr: SocketAddr) {
        self.cmd("dial_manual", json!({"address":addr})).await;
    }
    async fn candidate(&mut self, ipad: &DeviceIdentity) {
        let doc = event(&mut self.output).await;
        assert_eq!(doc["type"], "candidate");
        assert_eq!(doc["tx_id"], self.tx);
        assert_eq!(doc["receiver_id"], ipad.device_id);
        assert_eq!(doc["peer_fp_short"], ipad.pin.short_fp());
    }
    async fn terminal(&mut self, status: &str) {
        let doc = event(&mut self.output).await;
        assert_eq!(doc["type"], "terminal");
        assert_eq!(doc["status"], status);
        self.input.take();
        assert!(
            timeout(WAIT, self.child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}
async fn send(tls: &mut TlsStream<TcpStream>, value: Value) {
    write_frame(tls, &serde_json::to_vec(&value).unwrap())
        .await
        .unwrap();
    tls.flush().await.unwrap();
}
async fn recv(tls: &mut TlsStream<TcpStream>) -> Value {
    serde_json::from_slice(
        &timeout(WAIT, read_frame(tls, LengthLimits::sender_to_receiver()))
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn qr_commits_durably_and_same_pin_can_recover_lost_ack() {
    let f = Fixture::new();
    let mut q = f.ceremony().await;
    let tls = f.candidate(&mut q, 9443).await;
    q.cmd("confirm", json!({})).await;
    q.terminal("paired").await;
    drop(tls); // ACK was never consumed.
    f.enroll(9444).await;
    let records = f.records();
    assert_eq!(records["schema"], 1);
    assert_eq!(records["receivers"].as_array().unwrap().len(), 1);
    assert_eq!(
        records["receivers"][0]["spki_sha256"],
        f.ipad.pin.to_b64url()
    );
    assert_eq!(records["receivers"][0]["port"], 9444);
    for (path, mode) in [
        ("", 0o700),
        ("identity", 0o700),
        ("identity/key.pkcs8", 0o600),
        ("paired.json", 0o600),
        ("paired.lock", 0o600),
    ] {
        assert_eq!(
            fs::metadata(f.data.join(path)).unwrap().mode() & 0o777,
            mode
        );
    }
}

#[tokio::test]
async fn blinded_discovery_rotates_after_bad_token_and_unbound_id() {
    let f = Fixture::new();
    let mut q = f.ceremony().await;
    let tag = pair_tag(
        &URL_SAFE_NO_PAD
            .decode(&q.token)
            .unwrap()
            .try_into()
            .unwrap(),
    );
    let mut script = String::from("#!/bin/sh\n");
    let mut sockets = Vec::new();
    for name in ["A", "B", "C"] {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        script.push_str(&format!("echo '=;lo;IPv4;{name};_sidecarchy-pair._tcp;local;p.local;127.0.0.1;{};\"v=1\" \"pair={tag}\"'\n",l.local_addr().unwrap().port()));
        sockets.push(l);
    }
    let avahi = f.root.path().join("avahi-browse");
    fs::write(&avahi, script).unwrap();
    fs::set_permissions(&avahi, fs::Permissions::from_mode(0o700)).unwrap();
    for (i, l) in sockets.into_iter().enumerate() {
        let mut tls = f.accept(&l, ALPN_PAIRING).await;
        let mut commit = f.commit(&q.token, 9443);
        match i {
            0 => commit["tok"] = json!("AAAAAAAAAAAAAAAAAAAAAA"),
            1 => commit["receiver_id"] = json!("another-id"),
            _ => {}
        }
        send(&mut tls, commit).await;
        if i == 2 {
            q.candidate(&f.ipad).await;
            q.cmd("confirm", json!({})).await;
            assert_eq!(recv(&mut tls).await["status"], "ok");
        } else {
            assert!(
                timeout(
                    WAIT,
                    read_frame(&mut tls, LengthLimits::sender_to_receiver())
                )
                .await
                .unwrap()
                .is_err()
            );
        }
    }
    q.terminal("paired").await;
}

#[tokio::test]
async fn cancel_eof_sigterm_and_lost_peer_invalidate_approval() {
    for cause in ["cancel", "eof", "sigterm", "lost"] {
        let f = Fixture::new();
        let mut q = f.ceremony().await;
        let mut tls = f.candidate(&mut q, 9443).await;
        match cause {
            "cancel" => q.cmd("cancel", json!({})).await,
            "eof" => {
                q.input.take();
            }
            "sigterm" => nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(q.child.id().unwrap() as i32),
                nix::sys::signal::Signal::SIGTERM,
            )
            .unwrap(),
            _ => {
                tls.shutdown().await.unwrap();
            }
        }
        q.terminal(if cause == "lost" {
            "disconnected"
        } else {
            "cancelled"
        })
        .await;
        assert!(!f.data.join("paired.json").exists());
    }
}

#[tokio::test]
async fn confirm_rechecks_pin_after_acquiring_write_lock() {
    let f = Fixture::new();
    f.enroll(9443).await;
    let mut q = f.ceremony().await;
    let _tls = f.candidate(&mut q, 9443).await;
    let lock = fs::File::open(f.data.join("paired.lock")).unwrap();
    lock.lock().unwrap();
    q.cmd("confirm", json!({})).await;
    let mut records = f.records();
    records["receivers"][0]["spki_sha256"] =
        json!(DeviceIdentity::generate().unwrap().pin.to_b64url());
    fs::write(f.data.join("paired.json"), records.to_string()).unwrap();
    drop(lock);
    q.terminal("id_pin_conflict").await;
    assert_eq!(f.records(), records);
}

#[tokio::test]
async fn cli_gates_and_terminal_streaming_failures() {
    let f = Fixture::new();
    for args in [
        &["--list", "--usb-only", "--wifi-mtls"][..],
        &["--usb-only", "--transport=wifi"],
        &["--usb-only", "pair", "--qr", "--json"],
        &["--transport=wifi"],
    ] {
        assert_eq!(f.cli(args).await.status.code(), Some(2));
    }
    for args in [
        vec!["--wifi-mtls", "--transport=wifi"],
        vec!["--wifi-mtls", "--transport=wifi", "--paired-id", "absent"],
    ] {
        let out = f.cli(&args).await;
        assert_eq!(out.status.code(), Some(13));
        assert!(String::from_utf8_lossy(&out.stderr).contains("peer_not_paired"));
    }
    let cap: Value =
        serde_json::from_slice(&f.cli(&["--capabilities", "--json"]).await.stdout).unwrap();
    assert_eq!(cap["proto"], 2);
    assert_eq!(cap["features"], json!(["usb", "wifi-mtls"]));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.enroll(listener.local_addr().unwrap().port()).await;
    for reason in ["tls_auth_failed", "alpn_mismatch", "receiver_busy"] {
        let child = f.session();
        match reason {
            "tls_auth_failed" => {
                let (mut tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
                tcp.write_all(b"not a TLS receiver").await.unwrap();
            }
            "alpn_mismatch" => {
                let acceptor =
                    MtlsServerAcceptor::new(&f.ipad, vec![f.sender().pin], ALPN_PAIRING).unwrap();
                let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
                assert!(acceptor.accept(tcp).await.is_err());
            }
            _ => {
                let mut tls = f.accept(&listener, ALPN_STREAMING).await;
                send(&mut tls, json!({"type":"busy","activeHost":"other"})).await;
            }
        }
        let out = timeout(WAIT, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.status.code(), Some(13));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{reason}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let wrong_peer = DeviceIdentity::generate().unwrap();
    let acceptor =
        MtlsServerAcceptor::new(&wrong_peer, vec![f.sender().pin], ALPN_STREAMING).unwrap();
    let child = f.session();
    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    assert!(acceptor.accept(tcp).await.is_err());
    let out = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(13));
    assert!(String::from_utf8_lossy(&out.stderr).contains("tls_auth_failed"));
}

#[tokio::test]
async fn revoke_stops_active_stream_and_reconnect_reloads_store() {
    for active in [true, false] {
        let f = Fixture::new();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        f.enroll(listener.local_addr().unwrap().port()).await;
        let child = f.session();
        let mut tls = f.accept(&listener, ALPN_STREAMING).await;
        let status = f.cli(&["ctl", "status"]).await;
        let state: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert!(state["receiver"].get("security").is_none());
        send(&mut tls,json!({"type":"hello","id":f.ipad.device_id,"pv":3,"pixelsWide":64,"pixelsHigh":64,"scale":1})).await;
        assert_eq!(recv(&mut tls).await["type"], "welcome");
        let status = f.cli(&["ctl", "status"]).await;
        let state: Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(state["receiver"]["security"]["mode"], "tls13-mtls");
        if active {
            assert!(
                f.cli(&["pair", "--revoke", &f.ipad.device_id, "--json"])
                    .await
                    .status
                    .success()
            );
        } else {
            // Simulate an independent store writer without sending a control stop.
            let mut records = f.records();
            records["receivers"] = json!([]);
            fs::write(f.data.join("paired.json"), records.to_string()).unwrap();
            tls.shutdown().await.unwrap();
            drop(tls);
        }
        let out = timeout(WAIT, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.status.code(), Some(if active { 0 } else { 13 }));
        if !active {
            assert!(String::from_utf8_lossy(&out.stderr).contains("peer_not_paired"));
        }
        assert_eq!(f.records()["receivers"], json!([]));
    }
}

#[tokio::test]
async fn saved_manual_hosts_are_validated_and_listed_offline() {
    let f = Fixture::new();
    f.enroll(9443).await;
    for (host, valid) in [
        ("bad host", false),
        ("host\nname", false),
        ("tablets.test:9444", true),
    ] {
        assert_eq!(
            f.cli(&["pair", "--set-host", &f.ipad.device_id, host, "--json"])
                .await
                .status
                .success(),
            valid
        );
    }
    let out = f.cli(&["--list", "--json", "--wifi-mtls"]).await;
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = doc["receivers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["install_id"] == f.ipad.device_id)
        .unwrap();
    assert_eq!(row["encrypted"], true);
    assert_eq!(row["paired"], true);
    assert_eq!(row["addresses"], json!(["tablets.test"]));
    assert_eq!(row["port"], 9444);
    assert!(
        f.cli(&["pair", "--set-host", &f.ipad.device_id, "clear", "--json"])
            .await
            .status
            .success()
    );
    assert!(f.records()["receivers"][0]["manual_host"].is_null());
}

#[tokio::test]
async fn pairing_store_refuses_symlinks_and_exposed_permissions() {
    let f = Fixture::new();
    assert!(f.cli(&["pair", "--list", "--json"]).await.status.success());
    let target = f.root.path().join("outside");
    fs::write(&target, b"untouched").unwrap();
    for name in ["paired.lock", "paired.json", "identity/key.pkcs8"] {
        let path = f.data.join(name);
        let backup = f.root.path().join("backup");
        if path.exists() {
            fs::rename(&path, &backup).unwrap();
        }
        std::os::unix::fs::symlink(&target, &path).unwrap();
        assert!(!f.cli(&["pair", "--list", "--json"]).await.status.success());
        fs::remove_file(&path).unwrap();
        if backup.exists() {
            fs::rename(&backup, &path).unwrap();
        }
    }
    fs::set_permissions(&f.data, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!f.cli(&["pair", "--list", "--json"]).await.status.success());
    assert_eq!(fs::read(target).unwrap(), b"untouched");
}

#[tokio::test]
async fn usb_writer_death_before_reader_eof_triggers_disconnect_not_fatal_error() {
    use opendisplay_hypr::session::{ConnectionEnd, Session, SessionConfig, SessionHandler};
    use opendisplay_hypr::wire::{Hello, InputEvent, encode_frame};
    use std::io;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, duplex};

    struct WriteBrokenStream {
        read_half: DuplexStream,
    }

    impl AsyncRead for WriteBrokenStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            Pin::new(&mut self.read_half).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for WriteBrokenStream {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "simulated dead writer",
            )))
        }
        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "simulated dead writer",
            )))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct NoopHandler;
    impl SessionHandler for NoopHandler {
        fn on_hello(&mut self, _: &Hello) {}
        fn on_rebuild(&mut self, _: &Hello) {}
        fn on_sleeping(&mut self) {}
        fn on_waking(&mut self, _: &Hello) {}
        fn on_input(&mut self, _: InputEvent) {}
        fn on_stats(&mut self, _: &Value) {}
        fn on_unknown(&mut self, _: &str) {}
        fn sender_health(&self) -> opendisplay_hypr::session::SenderHealth {
            Default::default()
        }
    }

    let (mut peer_tx, stream_rx) = duplex(4096);
    // Keep peer_tx open while sending hello (triggers welcome write -> writer task exits with BrokenPipe)
    // and then a ping (triggers pong submit_control -> SubmitError::Closed).
    let hello = json!({"type":"hello","pixelsWide":64,"pixelsHigh":64,"scale":1.0,"pv":3});
    peer_tx
        .write_all(&encode_frame(hello.to_string().as_bytes()))
        .await
        .unwrap();
    let ping = json!({"type":"ping","t":1.0});
    peer_tx
        .write_all(&encode_frame(ping.to_string().as_bytes()))
        .await
        .unwrap();
    // Send a second ping after a short beat so the writer task has definitely exited.
    let feeder = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let _ = peer_tx
            .write_all(&encode_frame(ping.to_string().as_bytes()))
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
    });

    let mut session = Session::new(SessionConfig::default());
    let mut handler = NoopHandler;
    let res = timeout(
        WAIT,
        session.run(
            WriteBrokenStream {
                read_half: stream_rx,
            },
            &mut handler,
        ),
    )
    .await
    .expect("session did not hang")
    .expect("writer failure must return Disconnected, not fatal SessionError::Writer");
    assert!(
        matches!(res, ConnectionEnd::Disconnected { .. }),
        "expected Disconnected for redial, got {res:?}"
    );
    feeder.abort();
}

#[tokio::test]
async fn plaintext_peer_on_reconnect_is_rejected_without_fallback() {
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.enroll(listener.local_addr().unwrap().port()).await;
    let child = f.session();

    // First connection succeeds over verified TLS 1.3 mTLS and exchanges hello/welcome.
    let mut tls = f.accept(&listener, ALPN_STREAMING).await;
    send(
        &mut tls,
        json!({"type":"hello","id":f.ipad.device_id,"pv":3,"pixelsWide":64,"pixelsHigh":64,"scale":1}),
    )
    .await;
    assert_eq!(recv(&mut tls).await["type"], "welcome");
    // Drop TLS session to trigger reconnect.
    let _ = tls.shutdown().await;
    drop(tls);

    // On reconnect, serve raw plaintext bytes -> must terminate immediately with tls_auth_failed.
    let (mut tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    let _ = tcp.write_all(b"\x00\x00\x00\x10{\"type\":\"hello\"}").await;
    let _ = tcp.flush().await;
    drop(tcp);

    let out = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(13));
    assert!(String::from_utf8_lossy(&out.stderr).contains("tls_auth_failed"));
}

#[tokio::test]
async fn wifi_tls_rejects_pre_hello_input_and_invalid_initial_or_repeat_hello() {
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.enroll(listener.local_addr().unwrap().port()).await;

    // 1. Pre-hello scroll / proximity closes immediately without creating output.
    for pre_hello in [
        json!({"type":"scroll","dx":1.0,"dy":-2.0}),
        json!({"type":"proximity","entering":true,"x":0.5,"y":0.5}),
    ] {
        let child = f.session();
        let mut tls = f.accept(&listener, ALPN_STREAMING).await;
        send(&mut tls, pre_hello).await;
        let out = timeout(WAIT, child.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(out.status.code(), Some(13));
    }

    // 2. Invalid initial hello (pv != 3) closes immediately.
    let child = f.session();
    let mut tls = f.accept(&listener, ALPN_STREAMING).await;
    send(
        &mut tls,
        json!({"type":"hello","id":f.ipad.device_id,"pv":2,"pixelsWide":64,"pixelsHigh":64,"scale":1}),
    )
    .await;
    let out = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(13));

    // 3. Valid initial hello followed by invalid repeat hello (wrong id) closes immediately.
    let child = f.session();
    let mut tls = f.accept(&listener, ALPN_STREAMING).await;
    send(
        &mut tls,
        json!({"type":"hello","id":f.ipad.device_id,"pv":3,"pixelsWide":64,"pixelsHigh":64,"scale":1}),
    )
    .await;
    assert_eq!(recv(&mut tls).await["type"], "welcome");
    send(
        &mut tls,
        json!({"type":"hello","id":"wrong-id","pv":3,"pixelsWide":128,"pixelsHigh":128,"scale":1}),
    )
    .await;
    let out = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(13));
}

#[tokio::test]
async fn transient_mid_handshake_eof_redials_instead_of_ending_as_tls_auth_failed() {
    let f = Fixture::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    f.enroll(listener.local_addr().unwrap().port()).await;
    let child = f.session();

    // First accept closes TCP immediately mid-handshake (EOF before ServerHello).
    let (tcp, _) = timeout(WAIT, listener.accept()).await.unwrap().unwrap();
    drop(tcp);

    // Session MUST retry (not terminate with exit 13 / tls_auth_failed) and succeed on second dial.
    let mut tls = f.accept(&listener, ALPN_STREAMING).await;
    send(
        &mut tls,
        json!({"type":"hello","id":f.ipad.device_id,"pv":3,"pixelsWide":64,"pixelsHigh":64,"scale":1}),
    )
    .await;
    assert_eq!(recv(&mut tls).await["type"], "welcome");

    // Clean stop via ctl.
    assert!(f.cli(&["ctl", "stop"]).await.status.success());
    let out = timeout(WAIT, child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
}
