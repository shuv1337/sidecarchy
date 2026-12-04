//! Interactive Phase 0 physical-iPad mTLS interop & negative-check probe.
//!
//! Usage:
//!   1. Print this Linux machine's persistent Phase 0 identity (paste `sender_fp` into iPad):
//!      cargo run --example phase0_mtls_probe -- --show-identity
//!   2. Run live TLS 1.3 mTLS handshake + negative checks + LAN port-9000 isolation check:
//!      cargo run --example phase0_mtls_probe -- \
//!        --host <ipad_ip> --port 9443 --peer-fp <receiver_spki_b64url> [--expected-id <uuid>]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, ensure};
use clap::Parser;
use opendisplay_hypr::transport::mtls::{
    ALPN_STREAMING, DeviceIdentity, SpkiPin, build_mtls_client_config, dial_mtls,
    dial_mtls_streaming,
};
use opendisplay_hypr::wire::{
    Inbound, LengthLimits, Outbound, encode_control, parse_inbound, read_frame, write_frame,
};
use rustls::pki_types::ServerName;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

#[derive(Parser, Debug)]
#[command(name = "phase0_mtls_probe")]
struct Args {
    /// Print this host's persistent Phase 0 identity and exit.
    #[arg(long)]
    show_identity: bool,

    /// iPad IP address (LAN or Tailscale).
    #[arg(long)]
    host: Option<IpAddr>,

    /// iPad mTLS streaming port.
    #[arg(long, default_value_t = 9443)]
    port: u16,

    /// Expected iPad SPKI SHA-256 fingerprint (unpadded base64url).
    #[arg(long)]
    peer_fp: Option<String>,

    /// Expected iPad deterministic receiver_id (UUID).
    #[arg(long)]
    expected_id: Option<String>,

    /// Skip negative checks (wrong ALPN, missing ALPN, rogue client, wrong private key, LAN :9000).
    #[arg(long)]
    skip_negative: bool,
}

fn load_or_create_identity() -> Result<DeviceIdentity> {
    let base = dirs::data_local_dir()
        .context("resolve XDG_DATA_HOME")?
        .join("opendisplay-hypr")
        .join("phase0-identity");
    fs::create_dir_all(&base).with_context(|| format!("create {}", base.display()))?;
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700))?;

    let key_path: PathBuf = base.join("key.pkcs8");
    if key_path.exists() {
        let meta = fs::symlink_metadata(&key_path)?;
        ensure!(
            meta.file_type().is_file() && (meta.permissions().mode() & 0o077 == 0),
            "{} must be a regular mode-0600 file",
            key_path.display()
        );
        let pkcs8 = fs::read(&key_path)?;
        return DeviceIdentity::from_pkcs8_der(&pkcs8);
    }

    let id = DeviceIdentity::generate()?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&key_path)
        .with_context(|| format!("create {}", key_path.display()))?;
    file.write_all(&id.pkcs8_der)?;
    file.sync_all()?;
    Ok(id)
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
    let local = load_or_create_identity()?;

    println!("=== Linux Phase 0 Identity ===");
    println!("sender_id:       {}", local.device_id);
    println!("sender_fp:       {}", local.pin.to_b64url());
    println!("sender_short_fp: {}", local.pin.short_fp());
    println!();

    if args.show_identity {
        return Ok(());
    }

    let host = args
        .host
        .ok_or_else(|| anyhow!("--host <ipad_ip> is required (or pass --show-identity)"))?;
    let peer_fp_str = args
        .peer_fp
        .as_deref()
        .ok_or_else(|| anyhow!("--peer-fp <receiver_spki_b64url> is required"))?;
    let expected_pin = SpkiPin::from_b64url(peer_fp_str)?;
    let addr = SocketAddr::new(host, args.port);

    println!(
        "[1/6] Positive TLS 1.3 mTLS handshake -> {} (pin {})...",
        addr,
        expected_pin.short_fp()
    );
    let (mut tls, peer) = dial_mtls_streaming(addr, &local, expected_pin).await?;
    println!(
        "  PASS: TLS 1.3 mTLS verified | ALPN={} | peer_id={} | peer_fp={}",
        String::from_utf8_lossy(&peer.alpn),
        peer.peer_id,
        peer.peer_pin.short_fp()
    );
    if let Some(expected_id) = &args.expected_id {
        ensure!(
            peer.peer_id == *expected_id,
            "derived peer_id {} != expected_id {}",
            peer.peer_id,
            expected_id
        );
    }

    let hello_raw = tokio::time::timeout(
        Duration::from_secs(5),
        read_frame(&mut tls, LengthLimits::receiver_to_sender()),
    )
    .await
    .context("timed out waiting for iPad hello")??;
    match parse_inbound(&hello_raw) {
        Some(Inbound::Hello(h)) => {
            println!(
                "  PASS: Received hello | {}x{} @ {}x | pv={:?} | id={:?}",
                h.pixels_wide, h.pixels_high, h.scale, h.pv, h.id
            );
            ensure!(h.pv == Some(3), "expected pv=3, got {:?}", h.pv);
            ensure!(
                h.id.as_deref() == Some(peer.peer_id.as_str()),
                "hello.id {:?} != derived peer_id {}",
                h.id,
                peer.peer_id
            );
        }
        other => anyhow::bail!("expected hello frame, got {other:?}"),
    }

    let welcome = encode_control(&Outbound::Welcome { pv: 3, min: 1 })?;
    write_frame(&mut tls, &welcome).await?;
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
        * 1000.0;
    let ping = encode_control(&Outbound::Ping {
        drops: Some(0),
        enc_drops: Some(0),
        net_drops: Some(0),
        pending: Some(0),
        inp50: None,
        inp95: None,
        cap_fps: Some(0),
    })?;
    write_frame(&mut tls, &ping).await?;
    tls.flush().await?;
    println!("  PASS: Sent welcome + ping (t={now_ms:.0}ms)");
    drop(tls);

    if args.skip_negative {
        return Ok(());
    }

    println!("[2/6] Negative check: wrong ALPN (`wrong-alpn/1`) must be rejected...");
    match dial_mtls(
        addr,
        &local,
        expected_pin,
        b"wrong-alpn/1",
        Duration::from_secs(3),
    )
    .await
    {
        Err(e) => println!("  PASS: Rejected ({e})"),
        Ok(_) => anyhow::bail!("FAIL: iPad accepted wrong ALPN"),
    }

    println!("[3/6] Negative check: missing ALPN must be rejected by iPad...");
    let (cfg_no_alpn, _) = build_mtls_client_config(&local, expected_pin, b"")?;
    let conn_no_alpn = TlsConnector::from(Arc::new(cfg_no_alpn));
    let tcp = TcpStream::connect(addr).await?;
    match tokio::time::timeout(
        Duration::from_secs(3),
        conn_no_alpn.connect(ServerName::try_from("sidecarchy.invalid").unwrap(), tcp),
    )
    .await
    {
        Ok(Ok(mut s)) => {
            // In TLS 1.3 the server may accept the handshake then immediately cancel after inspecting negotiated ALPN.
            let r = tokio::time::timeout(
                Duration::from_secs(2),
                read_frame(&mut s, LengthLimits::receiver_to_sender()),
            )
            .await;
            match r {
                Ok(Err(_)) | Err(_) => println!("  PASS: iPad closed missing-ALPN connection"),
                Ok(Ok(frame)) => {
                    anyhow::bail!(
                        "FAIL: iPad sent application frame on missing ALPN: {}",
                        String::from_utf8_lossy(&frame)
                    )
                }
            }
        }
        Ok(Err(e)) => println!("  PASS: Rejected at TLS handshake ({e})"),
        Err(_) => println!("  PASS: Timed out / rejected"),
    }

    println!("[4/6] Negative check: unauthorized rogue client SPKI must be rejected...");
    let rogue = DeviceIdentity::generate()?;
    match dial_mtls(
        addr,
        &rogue,
        expected_pin,
        ALPN_STREAMING,
        Duration::from_secs(3),
    )
    .await
    {
        Err(e) => println!("  PASS: Rejected at handshake ({e})"),
        Ok((mut s, _)) => {
            let r = tokio::time::timeout(
                Duration::from_secs(2),
                read_frame(&mut s, LengthLimits::receiver_to_sender()),
            )
            .await;
            match r {
                Ok(Err(_)) => println!("  PASS: iPad rejected rogue client cert with TLS alert"),
                _ => anyhow::bail!("FAIL: iPad accepted unauthorized rogue client SPKI"),
            }
        }
    }

    println!("[5/6] Negative check: valid pinned client cert with WRONG private key...");
    let forged =
        DeviceIdentity::from_cert_and_pkcs8_der(local.cert_der.clone(), rogue.pkcs8_der.clone())?;
    match dial_mtls(
        addr,
        &forged,
        expected_pin,
        ALPN_STREAMING,
        Duration::from_secs(3),
    )
    .await
    {
        Err(e) => println!("  PASS: Rejected ({e})"),
        Ok((mut s, _)) => {
            let r = tokio::time::timeout(
                Duration::from_secs(2),
                read_frame(&mut s, LengthLimits::receiver_to_sender()),
            )
            .await;
            match r {
                Ok(Err(_)) => println!("  PASS: iPad rejected forged client signature"),
                _ => anyhow::bail!("FAIL: iPad accepted valid cert with wrong private key"),
            }
        }
    }

    println!(
        "[6/6] LAN isolation check: {host}:9000 must refuse connections (loopback-only USB)..."
    );
    let lan_usb = SocketAddr::new(host, 9000);
    match tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(lan_usb)).await {
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            println!("  PASS: {lan_usb} returned ConnectionRefused (ECONNREFUSED)")
        }
        Ok(Err(e)) => println!("  PASS (non-connectable): {lan_usb} failed with {e}"),
        Err(_) => println!("  PASS (filtered/unreachable): {lan_usb} timed out"),
        Ok(Ok(_)) => anyhow::bail!("FAIL: {lan_usb} accepted a plaintext LAN connection!"),
    }

    println!("\nALL PHASE 0 LIVE CHECKS PASSED.");
    Ok(())
}
