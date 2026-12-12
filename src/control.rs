//! Controlled mode: session status, the owner-only control socket, the Lease,
//! the Session lock, and the `ctl` client. Contract: `docs/CONTROL-PROTOCOL.md`.
//!
//! [`Status`] always exists so the session code reports unconditionally; the
//! socket server is started only for `--control-socket`.

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead as _, Read as _, Write as _};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use nix::errno::Errno;
use nix::fcntl::{OFlag, open, openat, renameat};
use nix::sys::stat::{Mode, SFlag, fchmod, fstat, mkdirat};
use nix::unistd::{UnlinkatFlags, unlinkat};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, watch};

pub const PROTO_VERSION: u32 = 2;
pub const DEFAULT_LEASE_GRACE_S: u64 = 30;
const DIR_NAME: &str = "sidecarchy";
const MARKER_NAME: &str = "controller.json";
const MAX_MARKER_BYTES: usize = 2048;
static MARKER_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Serialize a JSON document using printable ASCII only (`\uXXXX` for U+0080+).
///
/// Escaping non-ASCII codepoints prevents multi-byte UTF-8 sequences from ever
/// spanning two chunk reads in QML's byte-splitting socket framer.
pub fn to_ascii_json_string(value: &Value) -> String {
    let raw = value.to_string();
    if raw.is_ascii() {
        return raw;
    }
    let mut out = String::with_capacity(raw.len() + 16);
    let mut buf = [0u16; 2];
    for ch in raw.chars() {
        if ch.is_ascii() {
            out.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut buf) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        }
    }
    out
}

/// `$XDG_RUNTIME_DIR/sidecarchy`, created `0700`.
pub fn runtime_dir() -> Result<PathBuf> {
    let base = dirs::runtime_dir().context("XDG_RUNTIME_DIR is not set")?;
    let dir = base.join(DIR_NAME);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

pub fn default_socket_path() -> Result<PathBuf> {
    Ok(runtime_dir()?.join("control.sock"))
}

/// The `hello` object, also printed by `--capabilities --json`.
pub fn hello_doc() -> Value {
    json!({
        "type": "hello",
        "proto": PROTO_VERSION,
        "backend_version": env!("CARGO_PKG_VERSION"),
        "pid": std::process::id(),
        "features": ["usb","wifi-mtls"],
    })
}

// --------------------------------------------------------------------------
// Session lock

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another session holds the session lock")]
    Held,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Exclusive `flock` on `$XDG_RUNTIME_DIR/sidecarchy/lock`, released on drop
/// or process exit.
#[derive(Debug)]
pub struct SessionLock {
    file: File,
}

impl SessionLock {
    pub fn acquire() -> Result<Self, LockError> {
        Self::acquire_at(&runtime_dir()?.join("lock"))
    }

    pub fn acquire_at(path: &Path) -> Result<Self, LockError> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        // SAFETY: flock on a valid, owned descriptor.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(if error.kind() == std::io::ErrorKind::WouldBlock {
                LockError::Held
            } else {
                LockError::Io(error)
            });
        }
        file.set_len(0)?;
        Ok(Self { file })
    }

    /// Record this session's control endpoint for immediate Wi-Fi revocation,
    /// including sessions using a nondefault socket.
    pub fn register_wifi(&mut self, path: &Path) -> Result<()> {
        self.file
            .write_all(std::path::absolute(path)?.as_os_str().as_encoded_bytes())?;
        Ok(())
    }
}

pub async fn stop_revoked(id: &str) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let Some(runtime) = dirs::runtime_dir() else {
        return Ok(());
    };
    let mut path = Vec::new();
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(runtime.join(DIR_NAME).join("lock"))
    {
        Ok(file) => file.take(4096).read_to_end(&mut path)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if path.is_empty() {
        return Ok(());
    }
    let stream = match UnixStream::connect(Path::new(std::ffi::OsStr::from_bytes(&path))).await {
        Ok(s) => s,
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    stop_revoked_on_stream(stream, id).await
}

async fn stop_revoked_on_stream(stream: UnixStream, id: &str) -> Result<()> {
    let (r, mut w) = stream.into_split();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut lines = BufReader::new(r).lines();
        let mut saw_state = false;
        while let Some(line) = lines.next_line().await? {
            let doc: Value = serde_json::from_str(&line)?;
            if doc["type"] == "state" {
                saw_state = true;
                if doc["receiver"]["transport"] == "wifi" && doc["receiver"]["paired_id"] == id {
                    write_line(&mut w, r#"{"type":"stop"}"#).await?;
                    // Hold this connection until the session confirms shutdown with `bye`.
                    let mut saw_bye = false;
                    while let Some(line) = lines.next_line().await? {
                        if serde_json::from_str::<Value>(&line)?["type"] == "bye" {
                            saw_bye = true;
                            break;
                        }
                    }
                    if !saw_bye {
                        bail!("control socket closed before confirming revoked session shutdown");
                    }
                }
                break;
            }
        }
        if !saw_state {
            bail!("control socket closed before reporting active session state");
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

// --------------------------------------------------------------------------
// Public state

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicState {
    Starting,
    Connecting,
    Streaming,
    Sleeping,
    Retrying,
    Stopping,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EndedReason {
    Stopped,
    LeaseExpired,
    ReceiverClosed,
    ReceiverRefused,
    ReceiverWithdrawn,
    IdentityMismatch,
    PeerNotPaired,
    TlsAuthFailed,
    AlpnMismatch,
    ReceiverBusy,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopCause {
    /// SIGINT / SIGTERM.
    Signal,
    /// `stop` on the control socket.
    Command,
    LeaseExpired,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ReceiverInfo {
    pub transport: String,
    pub name: Option<String>,
    pub address: Option<String>,
    pub udid: Option<String>,
    pub install_id: Option<String>,
    pub protocol_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paired_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<ReceiverSecurity>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReceiverSecurity {
    pub mode: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub peer_fp: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputInfo {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub position: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Position {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EncoderInfo {
    pub backend: String,
    pub fps_target: u32,
    pub bitrate: usize,
}

#[derive(Debug, Clone)]
struct Doc {
    state: PublicState,
    reason: Option<EndedReason>,
    since_ms: u64,
    receiver: ReceiverInfo,
    output: Option<OutputInfo>,
    encoder: Option<EncoderInfo>,
    last_error: Option<String>,
    attempt: Option<u32>,
    next_retry_ms: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct Stats {
    fps: Option<u32>,
    queue_bytes: Option<u64>,
    phone: Option<Value>,
}

#[derive(Debug, Clone)]
enum Line {
    Text(Arc<str>),
    /// Final line; connections write it and close.
    Last(Arc<str>),
}

#[derive(Debug)]
struct Inner {
    doc: Mutex<Doc>,
    stats: Mutex<Stats>,
    lines: broadcast::Sender<Line>,
    stop: watch::Sender<Option<StopCause>>,
    connections: watch::Sender<usize>,
    live_tasks: AtomicUsize,
    grace_s: u64,
}

/// Shared session status. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Status {
    inner: Arc<Inner>,
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl Status {
    pub fn new(receiver: ReceiverInfo, grace_s: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                doc: Mutex::new(Doc {
                    state: PublicState::Starting,
                    reason: None,
                    since_ms: unix_ms(),
                    receiver,
                    output: None,
                    encoder: None,
                    last_error: None,
                    attempt: None,
                    next_retry_ms: None,
                }),
                stats: Mutex::new(Stats::default()),
                lines: broadcast::channel(64).0,
                stop: watch::channel(None).0,
                connections: watch::channel(0).0,
                live_tasks: AtomicUsize::new(0),
                grace_s,
            }),
        }
    }

    fn doc(&self) -> std::sync::MutexGuard<'_, Doc> {
        self.inner.doc.lock().expect("status mutex")
    }

    fn mutate(&self, change: impl FnOnce(&mut Doc)) {
        let line = {
            let mut doc = self.doc();
            if doc.state == PublicState::Ended {
                return;
            }
            let before = doc.state;
            change(&mut doc);
            if doc.state != before {
                doc.since_ms = unix_ms();
            }
            self.render(&doc)
        };
        let _ = self.inner.lines.send(Line::Text(line));
    }

    fn render(&self, doc: &Doc) -> Arc<str> {
        let mut value = json!({
            "type": "state",
            "state": doc.state,
            "since_ms": doc.since_ms,
            "receiver": doc.receiver,
            "output": doc.output,
            "encoder": doc.encoder,
            "lease": {
                "attached": *self.inner.connections.borrow() > 0,
                "grace_s": self.inner.grace_s,
            },
            "last_error": doc.last_error,
            "attempt": doc.attempt,
            "next_retry_ms": doc.next_retry_ms,
        });
        if let Some(reason) = doc.reason {
            value["reason"] = json!(reason);
        }
        to_ascii_json_string(&value).into()
    }

    /// The current `state` document as one NDJSON line (no newline).
    pub fn state_line(&self) -> Arc<str> {
        self.render(&self.doc())
    }

    pub fn state(&self) -> PublicState {
        self.doc().state
    }

    pub fn set_state(&self, state: PublicState) {
        self.mutate(|doc| {
            doc.state = state;
            if state != PublicState::Streaming {
                doc.receiver.security = None;
            }
            if state != PublicState::Retrying {
                doc.attempt = None;
                doc.next_retry_ms = None;
            }
        });
    }

    pub fn set_retrying(&self, attempt: u32, next_retry: Duration) {
        self.mutate(|doc| {
            doc.state = PublicState::Retrying;
            doc.receiver.security = None;
            doc.attempt = Some(attempt);
            doc.next_retry_ms = Some(next_retry.as_millis() as u64);
        });
    }

    pub fn update_receiver(&self, change: impl FnOnce(&mut ReceiverInfo)) {
        self.mutate(|doc| change(&mut doc.receiver));
    }

    /// One update for everything a receiver `hello` tells us.
    pub fn receiver_hello(
        &self,
        install_id: Option<&str>,
        protocol_version: u32,
        device: Option<&str>,
        unverified: bool,
        security: ReceiverSecurity,
    ) {
        self.mutate(|doc| {
            doc.state = PublicState::Streaming;
            doc.receiver.security = Some(security);
            doc.attempt = None;
            doc.next_retry_ms = None;
            doc.receiver.install_id = install_id.map(str::to_owned);
            doc.receiver.protocol_version = Some(protocol_version);
            if doc.receiver.name.is_none() {
                doc.receiver.name = device.map(str::to_owned);
            }
            if unverified {
                doc.last_error = Some("receiver identity unverified".to_owned());
            }
        });
    }

    pub fn set_output(&self, output: Option<OutputInfo>) {
        self.mutate(|doc| doc.output = output);
    }

    pub fn set_encoder(&self, encoder: Option<EncoderInfo>) {
        self.mutate(|doc| doc.encoder = encoder);
    }

    pub fn set_last_error(&self, error: Option<String>) {
        self.mutate(|doc| doc.last_error = error);
    }

    pub fn note_health(&self, fps: u32, queue_bytes: u64) {
        let mut stats = self.inner.stats.lock().expect("stats mutex");
        stats.fps = Some(fps);
        stats.queue_bytes = Some(queue_bytes);
    }

    pub fn note_phone_stats(&self, value: &Value) {
        self.inner.stats.lock().expect("stats mutex").phone = Some(value.clone());
    }

    fn stats_line(&self) -> Arc<str> {
        let stats = self.inner.stats.lock().expect("stats mutex").clone();
        to_ascii_json_string(&json!({
            "type": "stats",
            "fps": stats.fps,
            "encode_ms": Value::Null,
            "queue_bytes": stats.queue_bytes,
            "phone": stats.phone,
        }))
        .into()
    }

    /// Ask the session to stop. The first cause wins.
    pub fn request_stop(&self, cause: StopCause) {
        self.inner.stop.send_if_modified(|current| {
            if current.is_none() {
                *current = Some(cause);
                true
            } else {
                false
            }
        });
    }

    pub fn stop_cause(&self) -> Option<StopCause> {
        *self.inner.stop.borrow()
    }

    /// Resolves once a stop has been requested. Cancel-safe.
    pub async fn stop_requested(&self) -> StopCause {
        let mut rx = self.inner.stop.subscribe();
        loop {
            if let Some(cause) = *rx.borrow_and_update() {
                return cause;
            }
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Enter the terminal state and emit `bye`. Later updates are ignored.
    pub fn end(&self, reason: EndedReason, last_error: Option<String>) {
        let (state, bye) = {
            let mut doc = self.doc();
            if doc.state == PublicState::Ended {
                return;
            }
            doc.state = PublicState::Ended;
            doc.receiver.security = None;
            doc.reason = Some(reason);
            doc.since_ms = unix_ms();
            doc.output = None;
            if last_error.is_some() {
                doc.last_error = last_error;
            }
            let bye = json!({
                "type": "bye",
                "reason": reason,
                "last_error": doc.last_error,
            });
            (
                self.render(&doc),
                Arc::<str>::from(to_ascii_json_string(&bye)),
            )
        };
        let _ = self.inner.lines.send(Line::Text(state));
        let _ = self.inner.lines.send(Line::Last(bye));
    }
}

// --------------------------------------------------------------------------
// Socket server

pub struct ControlServer {
    status: Status,
    path: PathBuf,
    accept: tokio::task::JoinHandle<()>,
    lease: tokio::task::JoinHandle<()>,
    stats: tokio::task::JoinHandle<()>,
}

impl ControlServer {
    /// Bind the control socket. The caller must already hold the Session
    /// lock: a stale socket file is unlinked here.
    pub fn bind(status: Status, path: PathBuf, _lock: &SessionLock) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("removing stale control socket"),
        }
        let listener = UnixListener::bind(&path)
            .with_context(|| format!("binding control socket {}", path.display()))?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;

        let accept = tokio::spawn(accept_loop(status.clone(), listener));
        let lease = tokio::spawn(lease_loop(status.clone()));
        let stats = tokio::spawn(stats_loop(status.clone()));
        Ok(Self {
            status,
            path,
            accept,
            lease,
            stats,
        })
    }

    /// Stop accepting, let connections flush `bye`, and remove the socket.
    /// Call after [`Status::end`].
    pub async fn finish(self) {
        self.accept.abort();
        self.lease.abort();
        self.stats.abort();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
        while self.status.inner.live_tasks.load(Ordering::Acquire) > 0
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let _ = fs::remove_file(&self.path);
    }
}

async fn accept_loop(status: Status, listener: UnixListener) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                // Subscribe before spawning so no line is missed.
                let lines = status.inner.lines.subscribe();
                status.inner.live_tasks.fetch_add(1, Ordering::AcqRel);
                status.inner.connections.send_modify(|count| *count += 1);
                let status = status.clone();
                tokio::spawn(async move {
                    if let Err(error) = serve_connection(&status, stream, lines).await {
                        tracing::debug!(%error, "control connection ended");
                    }
                    status.inner.connections.send_modify(|count| *count -= 1);
                    status.inner.live_tasks.fetch_sub(1, Ordering::AcqRel);
                });
            }
            Err(error) => {
                tracing::warn!(%error, "control socket accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

async fn write_line(stream: &mut (impl AsyncWriteExt + Unpin), line: &str) -> std::io::Result<()> {
    stream.write_all(line.as_bytes()).await?;
    stream.write_all(b"\n").await?;
    stream.flush().await
}

async fn serve_connection(
    status: &Status,
    stream: UnixStream,
    mut lines: broadcast::Receiver<Line>,
) -> Result<()> {
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read).lines();
    write_line(&mut write, &to_ascii_json_string(&hello_doc())).await?;
    write_line(&mut write, &status.state_line()).await?;
    loop {
        tokio::select! {
            line = lines.recv() => match line {
                Ok(Line::Text(text)) => write_line(&mut write, &text).await?,
                Ok(Line::Last(text)) => {
                    write_line(&mut write, &text).await?;
                    let _ = write.shutdown().await;
                    return Ok(());
                }
                // Dropped lines are superseded by a fresh full state.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    write_line(&mut write, &status.state_line()).await?;
                }
                Err(broadcast::error::RecvError::Closed) => return Ok(()),
            },
            line = read.next_line() => match line? {
                // Peer closed: this connection no longer holds the Lease.
                None => return Ok(()),
                Some(line) => {
                    let kind = serde_json::from_str::<Value>(&line)
                        .ok()
                        .and_then(|value| value.get("type")?.as_str().map(str::to_owned));
                    match kind.as_deref() {
                        Some("status") => write_line(&mut write, &status.state_line()).await?,
                        Some("stop") => status.request_stop(StopCause::Command),
                        other => tracing::debug!(?other, "ignoring unknown control command"),
                    }
                }
            },
        }
    }
}

/// The Lease: at least one open connection. With none (including before the
/// first), the grace timer runs; expiry requests a clean stop.
async fn lease_loop(status: Status) {
    let grace = status.inner.grace_s;
    if grace == 0 {
        return;
    }
    let mut connections = status.inner.connections.subscribe();
    loop {
        if *connections.borrow_and_update() > 0 {
            if connections.changed().await.is_err() {
                return;
            }
            continue;
        }
        // Lease attachment is part of the state document.
        status.mutate(|_| {});
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(grace)) => {
                tracing::info!(grace_s = grace, "lease expired; stopping");
                status.request_stop(StopCause::LeaseExpired);
                return;
            }
            changed = connections.changed() => {
                if changed.is_err() {
                    return;
                }
                status.mutate(|_| {});
            }
        }
    }
}

async fn stats_loop(status: Status) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        if *status.inner.connections.borrow() > 0
            && matches!(
                status.state(),
                PublicState::Streaming | PublicState::Sleeping | PublicState::Retrying
            )
        {
            let _ = status.inner.lines.send(Line::Text(status.stats_line()));
        }
    }
}

// --------------------------------------------------------------------------
// `ctl` client

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtlAction {
    Status,
    Stop,
}

/// Returns the process exit code: 0 on success, 1 otherwise.
pub async fn ctl(action: CtlAction, path: &Path) -> Result<u8> {
    let stream = match UnixStream::connect(path).await {
        Ok(stream) => stream,
        Err(error) => {
            eprintln!("no session at {}: {error}", path.display());
            return Ok(1);
        }
    };
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    if action == CtlAction::Stop {
        write_line(&mut write, r#"{"type":"stop"}"#).await?;
    }
    let wait = async {
        while let Some(line) = lines.next_line().await? {
            let kind = serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|value| value.get("type")?.as_str().map(str::to_owned));
            match (action, kind.as_deref()) {
                (CtlAction::Status, Some("state")) => {
                    println!("{line}");
                    return Ok(0);
                }
                (CtlAction::Stop, Some("bye")) => {
                    println!("{line}");
                    return Ok(0);
                }
                _ => {}
            }
        }
        Ok::<u8, anyhow::Error>(1)
    };
    match tokio::time::timeout(Duration::from_secs(10), wait).await {
        Ok(result) => result,
        Err(_) => {
            eprintln!("timed out waiting for the session");
            Ok(1)
        }
    }
}

// --------------------------------------------------------------------------
// Safe controller marker storage (`opendisplay-hypr marker`)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerAction {
    Read,
    Write,
    Clear,
}

fn resolve_runtime_base(base_override: Option<&Path>) -> Result<PathBuf> {
    match base_override {
        Some(path) => Ok(path.to_path_buf()),
        None => dirs::runtime_dir().context("XDG_RUNTIME_DIR is not set"),
    }
}

fn verify_owner_dir(fd: &OwnedFd, path: &Path) -> Result<()> {
    let st = fstat(fd).with_context(|| format!("fstat {}", path.display()))?;
    let kind = SFlag::from_bits_truncate(st.st_mode);
    anyhow::ensure!(
        kind.contains(SFlag::S_IFDIR),
        "{} is not a directory",
        path.display()
    );
    let current_uid = unsafe { libc::getuid() };
    anyhow::ensure!(
        st.st_uid == current_uid,
        "{} is not owned by the current user",
        path.display()
    );
    Ok(())
}

fn open_marker_dir_existing(base: &Path) -> Result<Option<OwnedFd>> {
    let base_fd = match open(
        base,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("opening {}", base.display())),
    };
    let dir_fd = match openat(
        &base_fd,
        DIR_NAME,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok(None),
        Err(err) => {
            return Err(err).with_context(|| format!("opening {}/{DIR_NAME}", base.display()));
        }
    };
    let full = base.join(DIR_NAME);
    verify_owner_dir(&dir_fd, &full)?;
    Ok(Some(dir_fd))
}

fn ensure_marker_dir(base: &Path) -> Result<OwnedFd> {
    let base_fd = open(
        base,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .with_context(|| format!("opening runtime dir {}", base.display()))?;
    match mkdirat(&base_fd, DIR_NAME, Mode::from_bits_truncate(0o700)) {
        Ok(()) | Err(Errno::EEXIST) => {}
        Err(err) => {
            return Err(err).with_context(|| format!("creating {}/{DIR_NAME}", base.display()));
        }
    }
    let dir_fd = openat(
        &base_fd,
        DIR_NAME,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .with_context(|| format!("opening {}/{DIR_NAME}", base.display()))?;
    let full = base.join(DIR_NAME);
    verify_owner_dir(&dir_fd, &full)?;
    fchmod(&dir_fd, Mode::from_bits_truncate(0o700))
        .with_context(|| format!("chmod 0700 {}", full.display()))?;
    Ok(dir_fd)
}

struct TempUnlinkGuard<'a> {
    dir_fd: &'a OwnedFd,
    name: &'a str,
    armed: bool,
}

impl Drop for TempUnlinkGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = unlinkat(self.dir_fd, self.name, UnlinkatFlags::NoRemoveDir);
        }
    }
}

// Only invalid content is disposable. An I/O failure leaves the contents unknown.
const EXIT_INVALID_MARKER: u8 = 14;

#[derive(Debug, thiserror::Error)]
#[error("controller marker is malformed or exceeds {MAX_MARKER_BYTES} bytes")]
struct InvalidMarker;

pub fn marker_read(base: &Path) -> Result<Option<String>> {
    let Some(dir_fd) = open_marker_dir_existing(base)? else {
        return Ok(None);
    };
    let file_fd = match openat(
        &dir_fd,
        MARKER_NAME,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(Errno::ENOENT) => return Ok(None),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("opening {}/{DIR_NAME}/{MARKER_NAME}", base.display()));
        }
    };
    let st = fstat(&file_fd).context("fstat controller marker")?;
    let kind = SFlag::from_bits_truncate(st.st_mode);
    anyhow::ensure!(
        kind.contains(SFlag::S_IFREG),
        "controller marker is not a regular file"
    );
    anyhow::ensure!(
        st.st_size >= 0 && st.st_size <= MAX_MARKER_BYTES as i64,
        InvalidMarker
    );
    let mut buf = Vec::with_capacity(st.st_size as usize);
    File::from(file_fd)
        .take(MAX_MARKER_BYTES as u64 + 1)
        .read_to_end(&mut buf)
        .context("reading controller marker")?;
    anyhow::ensure!(buf.len() <= MAX_MARKER_BYTES, InvalidMarker);
    let val: Value = serde_json::from_slice(&buf).context(InvalidMarker)?;
    anyhow::ensure!(val.is_object(), InvalidMarker);
    Ok(Some(to_ascii_json_string(&val)))
}

pub fn marker_write(base: &Path, input: &str) -> Result<()> {
    let trimmed = input.trim_end_matches(['\r', '\n']);
    anyhow::ensure!(!trimmed.is_empty(), "controller marker input is empty");
    anyhow::ensure!(
        trimmed.len() <= MAX_MARKER_BYTES,
        "controller marker exceeds {MAX_MARKER_BYTES} bytes"
    );
    let val: Value =
        serde_json::from_str(trimmed).context("controller marker input is not valid JSON")?;
    anyhow::ensure!(val.is_object(), "controller marker must be a JSON object");
    let mut serialized = to_ascii_json_string(&val);
    serialized.push('\n');
    anyhow::ensure!(
        serialized.len() <= MAX_MARKER_BYTES,
        "controller marker exceeds {MAX_MARKER_BYTES} bytes"
    );

    let dir_fd = ensure_marker_dir(base)?;
    if let Err(Errno::ELOOP) = openat(
        &dir_fd,
        MARKER_NAME,
        OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC,
        Mode::empty(),
    ) {
        bail!("controller marker is a symlink");
    }
    let tmp_name = format!(
        "{MARKER_NAME}.tmp.{}.{}",
        std::process::id(),
        MARKER_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let tmp_fd = openat(
        &dir_fd,
        tmp_name.as_str(),
        OFlag::O_WRONLY
            | OFlag::O_CREAT
            | OFlag::O_EXCL
            | OFlag::O_NOFOLLOW
            | OFlag::O_NONBLOCK
            | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .with_context(|| format!("creating temp marker {tmp_name}"))?;
    let mut guard = TempUnlinkGuard {
        dir_fd: &dir_fd,
        name: &tmp_name,
        armed: true,
    };
    fchmod(&tmp_fd, Mode::from_bits_truncate(0o600)).context("chmod 0600 temp marker")?;
    {
        let mut file = File::from(tmp_fd);
        file.write_all(serialized.as_bytes())
            .context("writing temp marker")?;
        file.flush().context("flushing temp marker")?;
    }
    renameat(&dir_fd, tmp_name.as_str(), &dir_fd, MARKER_NAME)
        .context("renaming temp marker into place")?;
    guard.armed = false;
    Ok(())
}

pub fn marker_clear(base: &Path) -> Result<()> {
    let Some(dir_fd) = open_marker_dir_existing(base)? else {
        return Ok(());
    };
    match unlinkat(&dir_fd, MARKER_NAME, UnlinkatFlags::NoRemoveDir) {
        Ok(()) | Err(Errno::ENOENT) => Ok(()),
        Err(err) => Err(err).context("removing controller marker"),
    }
}

/// CLI entrypoint for `opendisplay-hypr marker {read,write,clear}`.
pub fn marker(action: MarkerAction, base_override: Option<&Path>) -> Result<u8> {
    let base = resolve_runtime_base(base_override)?;
    match action {
        MarkerAction::Read => {
            match marker_read(&base) {
                Ok(Some(line)) => println!("{line}"),
                Ok(None) => (),
                Err(error) if error.is::<InvalidMarker>() => {
                    eprintln!("Error: {error:#}");
                    return Ok(EXIT_INVALID_MARKER);
                }
                Err(error) => return Err(error),
            }
            Ok(0)
        }
        MarkerAction::Write => {
            let mut raw = String::new();
            let mut stdin =
                std::io::BufReader::new(std::io::stdin().lock()).take(MAX_MARKER_BYTES as u64 + 1);
            let n = stdin
                .read_line(&mut raw)
                .context("reading marker JSON from stdin")?;
            if n == 0 {
                bail!("controller marker stdin was empty");
            }
            if raw.len() > MAX_MARKER_BYTES {
                bail!("controller marker input exceeds {MAX_MARKER_BYTES} bytes");
            }
            marker_write(&base, &raw)?;
            Ok(0)
        }
        MarkerAction::Clear => {
            marker_clear(&base)?;
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(grace_s: u64) -> Status {
        Status::new(
            ReceiverInfo {
                transport: "wifi".into(),
                address: Some("127.0.0.1:9000".into()),
                ..ReceiverInfo::default()
            },
            grace_s,
        )
    }

    async fn connect(path: &Path) -> tokio::io::Lines<BufReader<UnixStream>> {
        BufReader::new(UnixStream::connect(path).await.unwrap()).lines()
    }

    /// Next line other than the 1 Hz `stats`, which a slow runner can
    /// interleave between the transitions a test drives.
    async fn next(lines: &mut tokio::io::Lines<BufReader<UnixStream>>) -> Value {
        loop {
            let line = tokio::time::timeout(Duration::from_secs(3), lines.next_line())
                .await
                .expect("line in time")
                .unwrap()
                .expect("open connection");
            let value: Value = serde_json::from_str(&line).unwrap();
            if value["type"] != "stats" {
                return value;
            }
        }
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lock");
        let first = SessionLock::acquire_at(&path).unwrap();
        assert!(matches!(
            SessionLock::acquire_at(&path),
            Err(LockError::Held)
        ));
        drop(first);
        SessionLock::acquire_at(&path).unwrap();
    }

    #[tokio::test]
    async fn hello_then_state_then_transitions_then_bye() {
        let dir = tempfile::tempdir().unwrap();
        let lock = SessionLock::acquire_at(&dir.path().join("lock")).unwrap();
        let path = dir.path().join("control.sock");
        let status = status(0);
        let server = ControlServer::bind(status.clone(), path.clone(), &lock).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let mut lines = connect(&path).await;
        let hello = next(&mut lines).await;
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["proto"], 2);
        assert_eq!(hello["features"], json!(["usb", "wifi-mtls"]));
        let state = next(&mut lines).await;
        assert_eq!(state["type"], "state");
        assert_eq!(state["state"], "starting");
        assert_eq!(state["receiver"]["address"], "127.0.0.1:9000");
        assert_eq!(state["output"], Value::Null);

        status.set_retrying(2, Duration::from_millis(1000));
        let state = next(&mut lines).await;
        assert_eq!(state["state"], "retrying");
        assert_eq!(state["attempt"], 2);
        assert_eq!(state["next_retry_ms"], 1000);

        status.set_state(PublicState::Streaming);
        let state = next(&mut lines).await;
        assert_eq!(state["state"], "streaming");
        assert_eq!(state["attempt"], Value::Null);

        status.end(EndedReason::Stopped, None);
        let state = next(&mut lines).await;
        assert_eq!(state["state"], "ended");
        assert_eq!(state["reason"], "stopped");
        let bye = next(&mut lines).await;
        assert_eq!(bye["type"], "bye");
        assert_eq!(bye["reason"], "stopped");
        assert!(lines.next_line().await.unwrap().is_none(), "bye is last");
        server.finish().await;
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn status_and_stop_commands() {
        let dir = tempfile::tempdir().unwrap();
        let lock = SessionLock::acquire_at(&dir.path().join("lock")).unwrap();
        let path = dir.path().join("control.sock");
        let status = status(0);
        let _server = ControlServer::bind(status.clone(), path.clone(), &lock).unwrap();

        let mut stream = UnixStream::connect(&path).await.unwrap();
        let (read, mut write) = stream.split();
        let mut lines = BufReader::new(read).lines();
        lines.next_line().await.unwrap();
        lines.next_line().await.unwrap();
        write_line(&mut write, r#"{"type":"status"}"#)
            .await
            .unwrap();
        let reply: Value =
            serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(reply["type"], "state");
        assert_eq!(reply["lease"]["attached"], true);

        write_line(&mut write, r#"{"type":"stop"}"#).await.unwrap();
        let cause = tokio::time::timeout(Duration::from_secs(3), status.stop_requested())
            .await
            .unwrap();
        assert_eq!(cause, StopCause::Command);
    }

    #[tokio::test(start_paused = true)]
    async fn lease_expires_without_a_connection_and_is_held_by_one() {
        let dir = tempfile::tempdir().unwrap();
        let lock = SessionLock::acquire_at(&dir.path().join("lock")).unwrap();
        let path = dir.path().join("control.sock");
        let status = status(30);
        let _server = ControlServer::bind(status.clone(), path.clone(), &lock).unwrap();

        // A connection holds the Lease past the grace period.
        let mut lines = connect(&path).await;
        next(&mut lines).await;
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(status.stop_cause(), None);

        // Closing it starts the timer.
        drop(lines);
        tokio::time::sleep(Duration::from_secs(29)).await;
        assert_eq!(status.stop_cause(), None);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(status.stop_cause(), Some(StopCause::LeaseExpired));
    }

    #[tokio::test]
    async fn first_stop_cause_wins() {
        let status = status(0);
        status.request_stop(StopCause::Command);
        status.request_stop(StopCause::Signal);
        assert_eq!(status.stop_requested().await, StopCause::Command);
    }

    #[test]
    fn to_ascii_json_string_escapes_utf8_including_surrogates_and_round_trips() {
        let original = "Café — Studio’s iPad 界 😀";
        let encoded = to_ascii_json_string(&json!({ "name": original, "ascii": "plain" }));
        assert!(encoded.is_ascii(), "expected pure ASCII: {encoded}");
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(parsed["name"].as_str(), Some(original));
        assert_eq!(parsed["ascii"].as_str(), Some("plain"));
    }

    #[test]
    fn marker_round_trip_clear_and_safety_checks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();

        assert_eq!(marker_read(base).unwrap(), None);
        marker_clear(base).unwrap();

        marker_write(base, r#"{"pid":42,"expectedId":"Café-iPad"}"#).unwrap();
        let read_back = marker_read(base).unwrap().expect("marker exists");
        assert!(read_back.is_ascii());
        let parsed: Value = serde_json::from_str(&read_back).unwrap();
        assert_eq!(parsed["pid"], 42);
        assert_eq!(parsed["expectedId"], "Café-iPad");

        let marker_file = base.join("sidecarchy/controller.json");
        assert_eq!(
            fs::metadata(&marker_file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(base.join("sidecarchy"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );

        marker_clear(base).unwrap();
        assert_eq!(marker_read(base).unwrap(), None);

        // Symlinked controller.json must fail closed on read/write/clear.
        let decoy = base.join("decoy");
        fs::write(&decoy, "owned").unwrap();
        symlink(&decoy, &marker_file).unwrap();
        assert!(marker_read(base).is_err());
        assert!(marker_write(base, r#"{"pid":1}"#).is_err());
        fs::remove_file(&marker_file).unwrap();

        // Symlinked sidecarchy dir must fail closed too.
        fs::remove_dir(base.join("sidecarchy")).unwrap();
        let decoy_dir = base.join("decoy-dir");
        fs::create_dir(&decoy_dir).unwrap();
        symlink(&decoy_dir, base.join("sidecarchy")).unwrap();
        assert!(marker_read(base).is_err());
        assert!(marker_write(base, r#"{"pid":1}"#).is_err());
        assert!(marker_clear(base).is_err());

        // Oversized and non-object JSON rejected.
        let fresh = tempfile::tempdir().unwrap();
        let huge = format!(r#"{{"pad":"{}"}}"#, "a".repeat(3000));
        assert!(marker_write(fresh.path(), &huge).is_err());
        assert!(marker_write(fresh.path(), "[1, 2, 3]").is_err());
        assert!(marker_write(fresh.path(), "not-json").is_err());
    }

    #[tokio::test]
    async fn stop_revoked_fails_on_eof_before_state() {
        let (client, mut server) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(async move {
            write_line(&mut server, &to_ascii_json_string(&hello_doc()))
                .await
                .unwrap();
            drop(server);
        });
        let err = stop_revoked_on_stream(client, "ipad-1")
            .await
            .expect_err("EOF before state must fail closed");
        assert!(
            err.to_string()
                .contains("control socket closed before reporting active session state"),
            "unexpected error: {err}"
        );
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn stop_revoked_fails_on_eof_after_stop_before_bye() {
        let (client, server) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(async move {
            let (r, mut w) = server.into_split();
            let mut lines = BufReader::new(r).lines();
            write_line(&mut w, &to_ascii_json_string(&hello_doc()))
                .await
                .unwrap();
            write_line(
                &mut w,
                &json!({
                    "type": "state",
                    "state": "streaming",
                    "receiver": {"transport": "wifi", "paired_id": "ipad-1"}
                })
                .to_string(),
            )
            .await
            .unwrap();
            let cmd = lines.next_line().await.unwrap().expect("stop command");
            assert_eq!(serde_json::from_str::<Value>(&cmd).unwrap()["type"], "stop");
            // Drop without sending `bye`.
            drop(w);
        });
        let err = stop_revoked_on_stream(client, "ipad-1")
            .await
            .expect_err("EOF before bye must fail closed");
        assert!(
            err.to_string()
                .contains("control socket closed before confirming revoked session shutdown"),
            "unexpected error: {err}"
        );
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn stop_revoked_succeeds_after_stop_and_bye() {
        let (client, server) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(async move {
            let (r, mut w) = server.into_split();
            let mut lines = BufReader::new(r).lines();
            write_line(&mut w, &to_ascii_json_string(&hello_doc()))
                .await
                .unwrap();
            write_line(
                &mut w,
                &json!({
                    "type": "state",
                    "state": "streaming",
                    "receiver": {"transport": "wifi", "paired_id": "ipad-1"}
                })
                .to_string(),
            )
            .await
            .unwrap();
            let cmd = lines.next_line().await.unwrap().expect("stop command");
            assert_eq!(serde_json::from_str::<Value>(&cmd).unwrap()["type"], "stop");
            write_line(
                &mut w,
                &json!({"type": "state", "state": "ended", "reason": "stopped"}).to_string(),
            )
            .await
            .unwrap();
            write_line(
                &mut w,
                &json!({"type": "bye", "reason": "stopped"}).to_string(),
            )
            .await
            .unwrap();
        });
        stop_revoked_on_stream(client, "ipad-1")
            .await
            .expect("stop + bye confirms shutdown");
        server_task.await.unwrap();
    }

    #[tokio::test]
    async fn stop_revoked_succeeds_without_stopping_other_receiver_or_usb() {
        for receiver in [
            json!({"transport": "wifi", "paired_id": "ipad-other"}),
            json!({"transport": "usb", "paired_id": "ipad-1"}),
        ] {
            let (client, server) = UnixStream::pair().unwrap();
            let server_task = tokio::spawn(async move {
                let (r, mut w) = server.into_split();
                let mut lines = BufReader::new(r).lines();
                write_line(&mut w, &to_ascii_json_string(&hello_doc()))
                    .await
                    .unwrap();
                write_line(
                    &mut w,
                    &json!({
                        "type": "state",
                        "state": "streaming",
                        "receiver": receiver,
                    })
                    .to_string(),
                )
                .await
                .unwrap();
                // Client should close cleanly without sending stop.
                assert!(lines.next_line().await.unwrap().is_none());
            });
            stop_revoked_on_stream(client, "ipad-1")
                .await
                .expect("non-matching active session returns Ok");
            server_task.await.unwrap();
        }
    }
}
