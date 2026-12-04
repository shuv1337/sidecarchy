use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser};
use opendisplay_hypr::capture::{self, CaptureConfig};
use opendisplay_hypr::compositor::Compositor;
use opendisplay_hypr::compositor::hypr::HyprCompositor;
use opendisplay_hypr::compositor::hypr::OutputGuard;
use opendisplay_hypr::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};
use opendisplay_hypr::config::{
    Command, Config, CtlVerb, DevicePreferences, MarkerVerb, TransportKind,
};
use opendisplay_hypr::control::{
    self, ControlServer, CtlAction, EndedReason, LockError, MarkerAction, PublicState,
    ReceiverInfo, ReceiverSecurity, SessionLock, Status, StopCause,
};
use opendisplay_hypr::encode::SwscaleFrameConverter;
use opendisplay_hypr::input::InputEvent;
use opendisplay_hypr::input::pointer::{PointerConfig, VirtualPointer};
use opendisplay_hypr::pairing::{
    self,
    store::{Receiver, Store, host_port},
};
use opendisplay_hypr::runtime::{Runtime, UsbIdentity, sweep_stale};
use opendisplay_hypr::session::{
    ConnectionEnd, EndReason, Phase, SenderHealth, Session, SessionConfig, SessionHandler,
};
use opendisplay_hypr::source::TestPatternHandler;
use opendisplay_hypr::state::{ManagedOutput, StateStore};
use opendisplay_hypr::transport::{self, APP_PORT};
use opendisplay_hypr::wire::Hello;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::signal::unix::{SignalKind, signal};

trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T> AsyncStream for T where T: AsyncRead + AsyncWrite + Unpin + Send {}
type BoxStream = Box<dyn AsyncStream>;

/// Carries a documented exit code through an error chain.
#[derive(Debug, thiserror::Error)]
#[error("{1}")]
struct ExitHint(u8, &'static str);

const EXIT_LOCK_HELD: u8 = 10;
const EXIT_NO_COMPOSITOR: u8 = 11;
const EXIT_CANNOT_START: u8 = 12;
const EXIT_RECEIVER: u8 = 13;

fn main() -> ExitCode {
    // stdout carries machine-readable output only.
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "opendisplay_hypr=info".into()),
        )
        .init();
    let config = Config::parse();
    if config.usb_only && matches!(&config.command, Some(Command::Pair(options)) if options.qr) {
        Config::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "--usb-only forbids Wi-Fi pairing",
            )
            .exit();
    }
    if matches!(config.transport, TransportKind::Usb)
        && (config.paired_id.is_some() || config.host.is_some() || config.port.is_some())
    {
        Config::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "Wi-Fi routing options require --transport=wifi",
            )
            .exit();
    }
    if matches!(config.transport, TransportKind::Wifi) && (!config.wifi_mtls || config.usb_only) {
        Config::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "--transport=wifi requires --wifi-mtls and excludes --usb-only",
            )
            .exit();
    }
    if let Some(host) = &config.host
        && host_port(host, 9443).is_err()
    {
        Config::command()
            .error(clap::error::ErrorKind::InvalidValue, "invalid --host")
            .exit();
    }
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("Error: {error}");
            return ExitCode::from(1);
        }
    };
    let code = match runtime.block_on(run(config)) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("Error: {error:#}");
            exit_code_of(&error)
        }
    };
    runtime.shutdown_timeout(Duration::from_secs(1));
    ExitCode::from(code)
}

fn exit_code_of(error: &anyhow::Error) -> u8 {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<ExitHint>())
        .map_or(1, |hint| hint.0)
}

fn acquire_lock() -> Result<SessionLock> {
    SessionLock::acquire().map_err(|error| match error {
        LockError::Held => anyhow::Error::new(ExitHint(
            EXIT_LOCK_HELD,
            "another session is running (session lock held)",
        )),
        other => other.into(),
    })
}

async fn connect_compositor() -> Result<HyprCompositor> {
    HyprCompositor::connect()
        .await
        .context(ExitHint(EXIT_NO_COMPOSITOR, "Hyprland is not reachable"))
}

async fn run(config: Config) -> Result<u8> {
    if let Some(Command::Pair(options)) = &config.command {
        pairing::run(options, config.data_dir.as_deref()).await?;
        return Ok(0);
    }
    if let Some(Command::Ctl { action, socket }) = &config.command {
        let path = match socket {
            Some(path) => path.clone(),
            None => control::default_socket_path()?,
        };
        let action = match action {
            CtlVerb::Status => CtlAction::Status,
            CtlVerb::Stop => CtlAction::Stop,
        };
        return control::ctl(action, &path).await;
    }
    if let Some(Command::Marker {
        action,
        runtime_dir,
    }) = &config.command
    {
        let action = match action {
            MarkerVerb::Read => MarkerAction::Read,
            MarkerVerb::Write => MarkerAction::Write,
            MarkerVerb::Clear => MarkerAction::Clear,
        };
        return control::marker(action, runtime_dir.as_deref());
    }
    if config.capabilities {
        println!("{}", control::to_ascii_json_string(&control::hello_doc()));
        return Ok(0);
    }
    if config.list {
        return list_receivers(&config).await.map(|()| 0);
    }
    if config.recover {
        return recover(config.json).await.map(|()| 0);
    }
    if config.dry_output.is_some() || config.capture_dump.is_some() || config.capture_bench {
        return run_output_tool(&config).await.map(|()| 0);
    }
    if config
        .source
        .as_deref()
        .is_some_and(|source| source != "testpattern")
    {
        bail!("the only synthetic source is testpattern");
    }
    run_session(&config).await
}

/// How a session loop finished without an internal error.
#[derive(Debug, Clone, Copy)]
enum Outcome {
    Stopped(StopCause),
    Ended {
        reason: EndReason,
        ever_connected: bool,
    },
}

async fn run_session(config: &Config) -> Result<u8> {
    // The lock comes first: before the stale-socket unlink, the sweep, and
    // any output.
    let mut lock = acquire_lock()?;
    let wifi = matches!(config.transport, TransportKind::Wifi);
    let mut path = config.control_socket_path()?;
    let mut grace = config.lease_grace;
    if wifi && path.is_none() {
        path = Some(control::runtime_dir()?.join("wifi.sock"));
        grace = 0;
    }
    let status = Status::new(receiver_info(config), grace);
    let server = match path {
        Some(path) => {
            let server = ControlServer::bind(status.clone(), path.clone(), &lock)?;
            if wifi {
                lock.register_wifi(&path)?;
            }
            Some(server)
        }
        None => None,
    };
    spawn_signal_task(status.clone());

    let outcome = session_body(config, &status).await;
    let (reason, last_error, code) = match &outcome {
        Ok(Outcome::Stopped(StopCause::LeaseExpired)) => (EndedReason::LeaseExpired, None, 0),
        Ok(Outcome::Stopped(_)) => (EndedReason::Stopped, None, 0),
        Ok(Outcome::Ended {
            reason,
            ever_connected,
        }) => {
            // Never reaching the receiver at all is a start failure.
            let lost = if *ever_connected { 1 } else { EXIT_RECEIVER };
            match reason {
                EndReason::Cancelled => (EndedReason::Stopped, None, 0),
                EndReason::Closing => (EndedReason::ReceiverClosed, None, 0),
                EndReason::GraceExpired | EndReason::MdnsWithdrawn => {
                    (EndedReason::ReceiverWithdrawn, None, lost)
                }
                EndReason::DialRefused => (EndedReason::ReceiverRefused, None, lost),
                EndReason::TlsAuthFailed => (EndedReason::TlsAuthFailed, None, EXIT_RECEIVER),
                EndReason::PeerNotPaired => (EndedReason::PeerNotPaired, None, EXIT_RECEIVER),
                EndReason::AlpnMismatch => (EndedReason::AlpnMismatch, None, EXIT_RECEIVER),
                EndReason::ReceiverBusy => (EndedReason::ReceiverBusy, None, EXIT_RECEIVER),
                EndReason::IdentityMismatch => (
                    EndedReason::IdentityMismatch,
                    Some("receiver install ID does not match the selection".to_owned()),
                    EXIT_RECEIVER,
                ),
            }
        }
        Err(error) => (
            EndedReason::Error,
            Some(format!("{error:#}")),
            exit_code_of(error),
        ),
    };
    match &outcome {
        Err(error) => tracing::error!("session failed: {error:#}"),
        Ok(_) if code != 0 => {
            tracing::error!(reason = %serde_json::to_value(reason)?, "session ended")
        }
        Ok(_) => tracing::info!(?reason, "session ended"),
    }
    status.end(reason, last_error);
    if let Some(server) = server {
        server.finish().await;
    }
    drop(lock);
    Ok(code)
}

async fn session_body(config: &Config, status: &Status) -> Result<Outcome> {
    if matches!(config.transport, TransportKind::Wifi) && paired_receiver(config).await.is_err() {
        return Ok(Outcome::Ended {
            reason: EndReason::PeerNotPaired,
            ever_connected: false,
        });
    }
    if config.source.as_deref() == Some("testpattern") {
        let bitrate = config.bitrate.unwrap_or(18_000_000);
        let handler = TestPatternHandler::new(config.encoder, config.fps, bitrate);
        let mut handler = Observed::new(handler, status.clone(), config);
        let result = run_session_loop(config, &mut handler, status).await;
        status.set_state(PublicState::Stopping);
        return result;
    }

    let compositor = connect_compositor().await?;
    tracing::info!(compositor = %compositor.describe(), "connected to compositor");
    let mut state = StateStore::open_default()?;
    sweep_stale(&compositor, &mut state).await?;
    let (runtime, handler) =
        Runtime::start(config.clone(), compositor, state, None, status.clone())
            .await
            .context(ExitHint(EXIT_CANNOT_START, "could not start the session"))?;
    let mut handler = Observed::new(handler, status.clone(), config);
    let result = run_session_loop(config, &mut handler, status).await;
    status.set_state(PublicState::Stopping);
    handler.on_writer(None);
    // Disconnect is only reported once the output is confirmed gone.
    let cleanup = runtime.shutdown().await;
    let outcome = result?;
    cleanup.context("removing the managed output")?;
    Ok(outcome)
}

/// SIGINT and SIGTERM share the graceful path. A second signal while
/// stopping exits at once and leaves the ledger for the next sweep.
fn spawn_signal_task(status: Status) {
    tokio::spawn(async move {
        let (Ok(mut interrupt), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) else {
            tracing::error!("cannot install signal handlers");
            return;
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        status.request_stop(StopCause::Signal);
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        eprintln!("second signal: exiting without cleanup");
        std::process::exit(1);
    });
}

fn receiver_info(config: &Config) -> ReceiverInfo {
    ReceiverInfo {
        transport: match config.transport {
            TransportKind::Usb => "usb",
            TransportKind::Wifi => "wifi",
        }
        .to_owned(),
        paired_id: config.paired_id.clone(),
        udid: config.usb_udid.clone(),
        ..ReceiverInfo::default()
    }
}

/// Mirrors session events into [`Status`] without changing them.
struct Observed<H> {
    inner: H,
    status: Status,
    expects_id: bool,
    peer_fp: Option<String>,
}

impl<H> Observed<H> {
    fn new(inner: H, status: Status, config: &Config) -> Self {
        Self {
            inner,
            status,
            expects_id: config.expect_id.is_some(),
            peer_fp: None,
        }
    }
}

impl<H: SessionHandler> SessionHandler for Observed<H> {
    fn on_usb_transport(&mut self, udid: Option<&str>, name: Option<&str>) {
        if let Some(udid) = udid {
            self.status.update_receiver(|receiver| {
                receiver.transport = "usb".to_owned();
                receiver.udid = Some(udid.to_owned());
                if name.is_some() {
                    receiver.name = name.map(str::to_owned);
                }
            });
        }
        self.inner.on_usb_transport(udid, name);
    }
    fn on_writer(&mut self, writer: Option<transport::WriterHandle>) {
        self.inner.on_writer(writer);
    }
    fn on_need_keyframe(&mut self) {
        self.inner.on_need_keyframe();
    }
    fn on_peer_hello(&mut self, hello: &Hello, settled: bool) {
        self.status.receiver_hello(
            hello.id.as_deref(),
            hello.protocol_version(),
            hello.device.as_deref(),
            self.expects_id && hello.id.is_none(),
            ReceiverSecurity {
                mode: if self.peer_fp.is_some() {
                    "tls13-mtls"
                } else {
                    "usb-usbmuxd"
                },
                peer_fp: self.peer_fp.clone(),
            },
        );
        self.inner.on_peer_hello(hello, settled);
    }
    fn take_keyframe_sent(&self) -> bool {
        self.inner.take_keyframe_sent()
    }
    fn on_hello(&mut self, hello: &Hello) {
        self.inner.on_hello(hello);
    }
    fn on_rebuild(&mut self, hello: &Hello) {
        self.inner.on_rebuild(hello);
    }
    fn on_sleeping(&mut self) {
        self.status.set_state(PublicState::Sleeping);
        self.inner.on_sleeping();
    }
    fn on_waking(&mut self, hello: &Hello) {
        self.inner.on_waking(hello);
    }
    fn on_input(&mut self, event: opendisplay_hypr::wire::InputEvent) {
        self.inner.on_input(event);
    }
    fn on_stats(&mut self, value: &serde_json::Value) {
        self.status.note_phone_stats(value);
        self.inner.on_stats(value);
    }
    fn on_unknown(&mut self, type_name: &str) {
        self.inner.on_unknown(type_name);
    }
    fn sender_health(&self) -> SenderHealth {
        let health = self.inner.sender_health();
        self.status.note_health(health.cap_fps, health.pending);
        health
    }
}

async fn list_receivers(config: &Config) -> Result<()> {
    let usb = transport::list_devices().await;
    if config.json {
        return list_receivers_json(usb, config).await;
    }
    if config.wifi_mtls {
        for row in wifi_rows(config).await?.0 {
            println!("wifi\t{}\t{}", row["name"], row["install_id"]);
        }
    }
    match usb {
        Ok(devices) => {
            for device in devices {
                println!("usb\t{}\t{}", device.label(), device.udid);
            }
        }
        Err(error) => tracing::warn!(%error, "USB discovery unavailable"),
    }
    Ok(())
}

/// `{schema, receivers, errors}`. A failed transport is reported in
/// `errors`, never as a non-zero exit.
async fn list_receivers_json(
    usb: Result<Vec<transport::UsbmuxDevice>, transport::UsbmuxError>,
    config: &Config,
) -> Result<()> {
    let state = StateStore::open_default().ok();
    let preferences = DevicePreferences::load().unwrap_or_default();
    let known = |id: &str| {
        preferences.devices.contains_key(id)
            || state
                .as_ref()
                .is_some_and(|state| state.knows_install_id(id))
    };
    let mut receivers = Vec::new();
    let mut errors = json!({ "wifi": null, "usb": null });
    match usb {
        Ok(devices) => {
            for device in devices {
                let paired_name = match &device.name {
                    Some(name) => Some(name.clone()),
                    None => transport::device_name(device.device_id).await.ok(),
                };
                let install_id = state
                    .as_ref()
                    .and_then(|state| state.install_id_for_udid(&device.udid))
                    .map(str::to_owned);
                receivers.push(json!({
                    "transport": "usb",
                    "key": format!("udid:{}", device.udid),
                    "name": paired_name.clone().unwrap_or_else(|| "iPhone / iPad".to_owned()),
                    "install_id": install_id,
                    "protocol_version": null,
                    "wifi": null,
                    "usb": { "udid": device.udid, "paired_name": paired_name.is_some() },
                    "known": install_id.as_deref().is_some_and(&known),
                }));
            }
        }
        Err(error) => errors["usb"] = json!(error.to_string()),
    }
    if config.wifi_mtls {
        match wifi_rows(config).await {
            Ok((rows, error)) => {
                receivers.extend(rows);
                errors["wifi"] = json!(error);
            }
            Err(e) => errors["wifi"] = json!(e.to_string()),
        }
    }
    println!(
        "{}",
        control::to_ascii_json_string(
            &json!({ "schema": 1, "receivers": receivers, "errors": errors })
        )
    );
    Ok(())
}

async fn wifi_rows(config: &Config) -> Result<(Vec<serde_json::Value>, Option<String>)> {
    let records = Store::open(config.data_dir.as_deref()).await?.read()?;
    let discovery = transport::browse_with_fallback(Duration::from_secs(2)).await;
    let error = discovery.as_ref().err().map(ToString::to_string);
    let mut rows = std::collections::BTreeMap::new();
    let row = |id: &str, name: &str, addresses: Vec<String>, port: u16, paired: bool| {
        json!({
            "transport":"wifi","key":format!("wifi:{id}"),"name":name,"install_id":id,"protocol_version":3,
            "paired":paired,"encrypted":true,"known":paired,"addresses":addresses,"port":port,
            "wifi":{"address":addresses.first(),"addresses":addresses,"port":port},"usb":null
        })
    };
    for peer in discovery.unwrap_or_default() {
        let saved = records.find(&peer.id);
        rows.insert(
            peer.id.clone(),
            row(
                &peer.id,
                saved.map_or(peer.name.as_str(), |r| &r.name),
                peer.addresses.iter().map(ToString::to_string).collect(),
                peer.port,
                saved.is_some(),
            ),
        );
    }
    for receiver in records.receivers {
        if let Some(host) = &receiver.manual_host {
            let (host, port) = host_port(host, receiver.port)?;
            rows.insert(
                receiver.id.clone(),
                row(&receiver.id, &receiver.name, vec![host], port, true),
            );
        }
    }
    Ok((rows.into_values().collect(), error))
}

/// Lock, run the stale sweep, report. Parked-workspace records are untouched.
async fn recover(json: bool) -> Result<()> {
    let _lock = acquire_lock()?;
    let compositor = connect_compositor().await?;
    let mut state = StateStore::open_default()?;
    let plan = sweep_stale(&compositor, &mut state).await?;
    let names = |entries: &[ManagedOutput]| -> Vec<String> {
        entries.iter().map(|entry| entry.name.clone()).collect()
    };
    if json {
        println!(
            "{}",
            control::to_ascii_json_string(&json!({
                "schema": 1,
                "removed": names(&plan.remove),
                "forgotten": names(&plan.forget),
                "skipped": names(&plan.skipped),
            }))
        );
    } else if plan.is_empty() {
        println!("nothing to recover");
    } else {
        for (label, entries) in [
            ("removed", &plan.remove),
            ("forgotten", &plan.forget),
            ("skipped", &plan.skipped),
        ] {
            for name in names(entries) {
                println!("{label}\t{name}");
            }
        }
    }
    Ok(())
}

async fn run_output_tool(config: &Config) -> Result<()> {
    let _lock = acquire_lock()?;
    let compositor = connect_compositor().await?;
    let mut state = StateStore::open_default()?;
    sweep_stale(&compositor, &mut state).await?;
    let dimensions = Config::parse_output(config.dry_output.as_deref().unwrap_or("2732x2048@2"))?;
    let spec = plan(
        &PanelSize::new(
            dimensions.0,
            dimensions.1,
            config.scale.unwrap_or(dimensions.2),
        ),
        &LayoutPrefs::new("OD-dry"),
        &compositor.monitors().await?,
        None,
    );
    let handle = compositor.create(&spec).await?;
    state.record_output(ManagedOutput::new(&handle.requested_name, &handle.name))?;
    let mut guard = OutputGuard::new(compositor.ctl().clone(), &handle.name);

    let action = async {
        if let Some(path) = &config.capture_dump {
            let mut capture_config = CaptureConfig::new(&handle.name);
            capture_config.show_cursor = !config.hidden_cursor;
            capture_config.max_fps = config.fps;
            let session = capture::start(capture_config)?;
            let frame = session.wait_for_first(Duration::from_secs(10)).await?;
            capture::write_png(&frame, path)?;
            tracing::info!(path = %path.display(), backend = session.backend().as_str(), "capture written");
        } else if config.capture_bench {
            let mut capture_config = CaptureConfig::new(&handle.name);
            capture_config.show_cursor = !config.hidden_cursor;
            capture_config.max_fps = config.fps;
            let session = capture::start(capture_config)?;
            let logical = handle.spec.logical_size();
            let pointer = VirtualPointer::spawn(PointerConfig::new(
                &handle.name,
                (logical.0.max(1) as u32, logical.1.max(1) as u32),
                (handle.spec.width, handle.spec.height),
            ))?;
            let animation = tokio::spawn(async move {
                let mut tick = tokio::time::interval(Duration::from_millis(8));
                let mut phase = 0.0_f64;
                loop {
                    tick.tick().await;
                    phase += 0.035;
                    let _ = pointer.send(InputEvent::Proximity {
                        entering: true,
                        x: 0.5 + phase.sin() * 0.4,
                        y: 0.5 + (phase * 1.37).cos() * 0.4,
                    });
                }
            });
            let report = capture::bench(
                &session,
                Duration::from_secs(10),
                Some(Box::new(SwscaleFrameConverter::new())),
            )
            .await?;
            animation.abort();
            println!("{}", report.summary());
        } else {
            tracing::info!(output = %handle.name, "dry output ready; press Ctrl-C to remove it");
            tokio::signal::ctrl_c().await?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;

    let cleanup = compositor.remove(&handle).await;
    if cleanup.is_ok() {
        state.clear_output(&handle.name)?;
        guard.disarm();
    }
    action.and(cleanup)
}

async fn run_session_loop<H>(
    config: &Config,
    handler: &mut Observed<H>,
    status: &Status,
) -> Result<Outcome>
where
    H: SessionHandler,
{
    let session_config = SessionConfig {
        max_pending_bytes: config.max_pending_bytes,
        expect_id: if matches!(config.transport, TransportKind::Wifi) {
            config.paired_id.clone()
        } else {
            config.expect_id.clone()
        },
        wifi_strict_hello: matches!(config.transport, TransportKind::Wifi),
        give_up_before_first_connect: config.control_socket.is_some(),
        ..SessionConfig::default()
    };
    let mut session = Session::new(session_config);
    let mut attempt = 0u32;
    let mut sleep_delay = 1;
    status.set_state(PublicState::Connecting);
    loop {
        let dial = tokio::select! {
            value = dial_once(config, attempt > 0 || sleep_delay > 1) => value,
            cause = status.stop_requested() => {
                session.cancel(Instant::now());
                return Ok(Outcome::Stopped(cause));
            }
        };
        let (stream, identity, peer_fp) = match dial {
            Ok(value) => value,
            Err(error) => {
                if let Some(terminal) = error.downcast_ref::<Terminal>() {
                    return Ok(Outcome::Ended {
                        reason: terminal.0,
                        ever_connected: session.machine.ever_connected(),
                    });
                }
                tracing::info!(%error, "receiver unavailable; retrying");
                let refused = error.chain().any(|cause| {
                    cause
                        .downcast_ref::<transport::UsbmuxError>()
                        .is_some_and(transport::UsbmuxError::is_refused)
                });
                let ended = session.note_dial_failure(refused, Instant::now());
                if let Some(reason) = ended {
                    return Ok(Outcome::Ended {
                        reason,
                        ever_connected: session.machine.ever_connected(),
                    });
                }
                let delay = if matches!(config.transport, TransportKind::Wifi)
                    && session.phase() == Phase::AwaitingWake
                {
                    let delay = sleep_delay;
                    sleep_delay = (sleep_delay * 2).min(8);
                    Duration::from_secs(delay)
                } else {
                    Duration::from_secs(1)
                };
                attempt = attempt.saturating_add(1);
                if session.machine.ever_connected() && session.phase() != Phase::AwaitingWake {
                    status.set_retrying(attempt, delay);
                }
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    cause = status.stop_requested() => {
                        session.cancel(Instant::now());
                        return Ok(Outcome::Stopped(cause));
                    }
                }
                continue;
            }
        };
        attempt = 0;
        handler.peer_fp = peer_fp;
        handler.on_usb_transport(
            identity.as_ref().map(|value| value.udid.as_str()),
            identity.as_ref().and_then(|value| value.name.as_deref()),
        );
        tracing::info!("receiver connected");
        let end = tokio::select! {
            value = session.run(stream, handler) => value?,
            cause = status.stop_requested() => {
                handler.on_writer(None);
                session.cancel(Instant::now());
                return Ok(Outcome::Stopped(cause));
            }
        };
        match end {
            ConnectionEnd::Finished(reason) => {
                return Ok(Outcome::Ended {
                    reason,
                    ever_connected: true,
                });
            }
            ConnectionEnd::Disconnected { redial_after } => {
                let mut redial_after = redial_after;
                if session.phase() != Phase::AwaitingWake {
                    sleep_delay = 1;
                    attempt += 1;
                    status.set_retrying(attempt, redial_after);
                } else if matches!(config.transport, TransportKind::Wifi) {
                    // A fresh hello before sleeping begins a new sleep interval.
                    if session.last_hello().is_some() {
                        sleep_delay = 1;
                    }
                    redial_after = Duration::from_secs(sleep_delay);
                    sleep_delay = (sleep_delay * 2).min(8);
                }
                tokio::select! {
                    _ = tokio::time::sleep(redial_after) => {}
                    cause = status.stop_requested() => {
                        session.cancel(Instant::now());
                        return Ok(Outcome::Stopped(cause));
                    }
                }
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0:?}")]
struct Terminal(EndReason);

async fn paired_receiver(config: &Config) -> Result<(Store, Receiver)> {
    let id = config.paired_id.as_deref().context("peer_not_paired")?;
    let store = Store::open(config.data_dir.as_deref()).await?;
    let receiver = store.read()?.find(id).cloned().context("peer_not_paired")?;
    Ok((store, receiver))
}

async fn dial_once(
    config: &Config,
    rediscover: bool,
) -> Result<(BoxStream, Option<UsbIdentity>, Option<String>)> {
    if matches!(config.transport, TransportKind::Wifi) {
        let (store, receiver) = paired_receiver(config)
            .await
            .map_err(|e| e.context(Terminal(EndReason::PeerNotPaired)))?;
        let mut routes = Vec::new();
        if let Some(host) = config.host.as_ref().or(receiver.manual_host.as_ref()) {
            let (host, port) = host_port(host, receiver.port)?;
            routes.extend(
                tokio::net::lookup_host((host.as_str(), config.port.unwrap_or(port)))
                    .await?
                    .take(8),
            );
        } else {
            if rediscover || receiver.last_addresses.is_empty() {
                for peer in transport::browse_with_fallback(Duration::from_secs(1))
                    .await
                    .unwrap_or_default()
                {
                    if peer.id == receiver.id {
                        routes.extend(peer.socket_addrs());
                    }
                }
            }
            routes.extend(
                receiver
                    .last_addresses
                    .iter()
                    .map(|ip| std::net::SocketAddr::new(*ip, receiver.port)),
            );
        }
        for mut addr in routes {
            if let Some(port) = config.port {
                addr.set_port(port);
            }
            let current = store
                .read()
                .and_then(|r| r.find(&receiver.id).cloned().context("peer_not_paired"))
                .map_err(|e| e.context(Terminal(EndReason::PeerNotPaired)))?;
            let pin = transport::SpkiPin::from_b64url(&current.spki_sha256)
                .map_err(|e| e.context(Terminal(EndReason::TlsAuthFailed)))?;
            match transport::dial_mtls_streaming(addr, &store.identity, pin).await {
                Ok((tls, verified)) if verified.peer_id == current.id => {
                    let ip = addr.ip();
                    let _ = store
                        .update(|records| {
                            if let Some(entry) =
                                records.receivers.iter_mut().find(|r| r.id == current.id)
                            {
                                entry.last_addresses.retain(|existing| *existing != ip);
                                entry.last_addresses.insert(0, ip);
                                entry.last_addresses.truncate(8);
                            }
                            Ok(())
                        })
                        .await;
                    return Ok((
                        Box::new(tls),
                        None,
                        Some(format!("sha256:{}", verified.peer_pin)),
                    ));
                }
                Ok(_) => return Err(Terminal(EndReason::IdentityMismatch).into()),
                Err(e)
                    if e.is::<transport::DialError>()
                        || e.chain()
                            .any(|cause| cause.is::<transport::mtls::TransientTlsError>()) =>
                {
                    continue;
                }
                Err(e) if e.is::<transport::mtls::AlpnMismatch>() => {
                    return Err(e.context(Terminal(EndReason::AlpnMismatch)));
                }
                Err(e) => return Err(e.context(Terminal(EndReason::TlsAuthFailed))),
            }
        }
        bail!("no reachable Wi-Fi route");
    }
    let (device, stream) = transport::usbmux_dial(config.usb_udid.as_deref(), APP_PORT)
        .await
        .inspect_err(|error| {
            if let Some(hint) = error.pairing_hint() {
                tracing::info!("{hint}");
            }
        })?;
    let name = transport::device_name(device.device_id).await.ok();
    Ok((
        Box::new(stream),
        Some(UsbIdentity {
            udid: device.udid,
            name,
        }),
        None,
    ))
}
