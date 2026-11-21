use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use clap::Parser;
use opendisplay_hypr::capture::{self, CaptureConfig};
use opendisplay_hypr::compositor::Compositor;
use opendisplay_hypr::compositor::hypr::HyprCompositor;
use opendisplay_hypr::compositor::hypr::OutputGuard;
use opendisplay_hypr::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};
use opendisplay_hypr::config::{Config, TransportKind};
use opendisplay_hypr::encode::SwscaleFrameConverter;
use opendisplay_hypr::input::InputEvent;
use opendisplay_hypr::input::pointer::{PointerConfig, VirtualPointer};
use opendisplay_hypr::runtime::{Runtime, UsbIdentity, sweep_stale};
use opendisplay_hypr::session::{ConnectionEnd, Session, SessionConfig, SessionHandler};
use opendisplay_hypr::source::TestPatternHandler;
use opendisplay_hypr::state::{ManagedOutput, StateStore};
use opendisplay_hypr::transport::{self, APP_PORT};
use tokio::io::{AsyncRead, AsyncWrite};

trait AsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T> AsyncStream for T where T: AsyncRead + AsyncWrite + Unpin + Send {}
type BoxStream = Box<dyn AsyncStream>;

#[derive(Debug, thiserror::Error)]
enum DialAttemptError {
    #[error("no OpenDisplay receiver discovered")]
    NoReceiver,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "opendisplay_hypr=info".into()),
        )
        .init();
    let config = Config::parse();

    if config.list {
        return list_receivers().await;
    }
    if config.dry_output.is_some() || config.capture_dump.is_some() || config.capture_bench {
        return run_output_tool(&config).await;
    }
    if config
        .source
        .as_deref()
        .is_some_and(|source| source != "testpattern")
    {
        bail!("the only synthetic source is testpattern");
    }
    if config.source.as_deref() == Some("testpattern") {
        let bitrate = config.bitrate.unwrap_or(18_000_000);
        let mut handler = TestPatternHandler::new(config.encoder, config.fps, bitrate);
        return run_session_loop(&config, &mut handler).await;
    }

    let compositor = HyprCompositor::connect().await?;
    tracing::info!(compositor = %compositor.describe(), "connected to compositor");
    let mut state = StateStore::open_default()?;
    sweep_stale(&compositor, &mut state).await?;
    let (runtime, mut handler) = Runtime::start(config.clone(), compositor, state, None).await?;
    let result = run_session_loop(&config, &mut handler).await;
    handler.on_writer(None);
    let cleanup = runtime.shutdown().await;
    result.and(cleanup)
}

async fn list_receivers() -> Result<()> {
    let (wifi, usb) = tokio::join!(
        transport::browse_with_fallback(Duration::from_secs(3)),
        transport::list_devices()
    );
    match wifi {
        Ok(peers) => {
            for peer in peers {
                println!(
                    "wifi\t{}\t{}\tpv={}\tid={}",
                    peer.name,
                    peer.socket_addrs()
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                    peer.protocol_version(),
                    peer.id.as_deref().unwrap_or("-")
                );
            }
        }
        Err(error) => tracing::warn!(%error, "Wi-Fi discovery unavailable"),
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

async fn run_output_tool(config: &Config) -> Result<()> {
    let compositor = HyprCompositor::connect().await?;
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

async fn run_session_loop<H>(config: &Config, handler: &mut H) -> Result<()>
where
    H: SessionHandler,
{
    let session_config = SessionConfig {
        max_pending_bytes: config.max_pending_bytes,
        ..SessionConfig::default()
    };
    let mut session = Session::new(session_config);
    loop {
        let dial = tokio::select! {
            value = dial_once(config) => value,
            result = tokio::signal::ctrl_c() => {
                result?;
                session.cancel(Instant::now());
                break;
            }
        };
        let (stream, identity) = match dial {
            Ok(value) => value,
            Err(error) => {
                tracing::info!(%error, "receiver unavailable; retrying");
                let refused = error.chain().any(|cause| {
                    cause
                        .downcast_ref::<transport::DialError>()
                        .is_some_and(transport::DialError::is_refused)
                });
                let withdrawn = error
                    .chain()
                    .any(|cause| cause.downcast_ref::<DialAttemptError>().is_some());
                let ended = if withdrawn {
                    session.note_mdns_withdrawn(Instant::now())
                } else {
                    session.note_dial_failure(refused, Instant::now())
                };
                if let Some(reason) = ended {
                    bail!("receiver session ended while redialing: {reason:?}");
                }
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                    result = tokio::signal::ctrl_c() => {
                        result?;
                        session.cancel(Instant::now());
                        break;
                    }
                }
                continue;
            }
        };
        handler.on_usb_transport(
            identity.as_ref().map(|value| value.udid.as_str()),
            identity.as_ref().and_then(|value| value.name.as_deref()),
        );
        tracing::info!("receiver connected");
        let end = tokio::select! {
            value = session.run(stream, handler) => Some(value?),
            result = tokio::signal::ctrl_c() => {
                result?;
                handler.on_writer(None);
                session.cancel(Instant::now());
                None
            }
        };
        match end {
            None | Some(ConnectionEnd::Finished(_)) => break,
            Some(ConnectionEnd::Disconnected { redial_after }) => {
                tokio::time::sleep(redial_after).await;
            }
        }
    }
    Ok(())
}

async fn dial_once(config: &Config) -> Result<(BoxStream, Option<UsbIdentity>)> {
    if let Some(host) = &config.host {
        return Ok((Box::new(dial_host_value(host, config.port).await?), None));
    }
    if matches!(config.transport, TransportKind::Auto | TransportKind::Usb) {
        match transport::usbmux_dial(config.usb_udid.as_deref(), APP_PORT).await {
            Ok((device, stream)) => {
                let name = transport::device_name(device.device_id).await.ok();
                let identity = UsbIdentity {
                    udid: device.udid,
                    name,
                };
                return Ok((Box::new(stream), Some(identity)));
            }
            Err(error) if matches!(config.transport, TransportKind::Usb) => {
                if let Some(hint) = error.pairing_hint() {
                    tracing::info!("{hint}");
                }
                return Err(error.into());
            }
            Err(error) => tracing::debug!(%error, "USB receiver unavailable; trying Wi-Fi"),
        }
    }

    let peers = transport::browse_with_fallback(Duration::from_secs(3)).await?;
    let address = peers
        .iter()
        .flat_map(|peer| peer.socket_addrs())
        .next()
        .ok_or(DialAttemptError::NoReceiver)?;
    let stream = transport::dial(address).await?;
    Ok((Box::new(stream), None))
}

async fn dial_host_value(host: &str, default_port: u16) -> Result<tokio::net::TcpStream> {
    if let Ok(address) = host.parse::<SocketAddr>() {
        return Ok(transport::dial(address).await?);
    }
    if host.matches(':').count() == 1
        && let Some((name, port)) = host.rsplit_once(':')
        && let Ok(port) = port.parse::<u16>()
    {
        return Ok(transport::dial_host(name, port, transport::DIAL_TIMEOUT).await?);
    }
    Ok(transport::dial_host(host, default_port, transport::DIAL_TIMEOUT).await?)
}
