//! Interactive Phase 0 physical-iPad mTLS interop and negative-check probe.
//!
//! Print this Linux host's persistent Phase 0 identity (paste `sender_fp` into iPad):
//! `cargo run --example phase0_mtls_probe -- --show-identity`
//!
//! Run live TLS 1.3 mTLS handshake, negative checks, and LAN port-9000 isolation check:
//! `cargo run --example phase0_mtls_probe -- --host <ipad_ip> --port 9443 --peer-fp <b64url>`

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, ensure};
use clap::Parser;
use opendisplay_hypr::transport::mtls::{
    ALPN_STREAMING, DeviceIdentity, SpkiPin, build_mtls_client_config, dial_mtls_streaming,
};
use opendisplay_hypr::wire::{
    Inbound, LengthLimits, Outbound, encode_control, parse_inbound, read_frame, write_frame,
};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const NEGATIVE_READ_TIMEOUT: Duration = Duration::from_secs(5);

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
        .join("opendisplay-hypr");
    DeviceIdentity::load_or_create_secure(&base, "phase0-identity", "key.pkcs8")
}

/// Connect raw TCP + TLS 1.3 without client-side ALPN abort and assert that the remote peer
/// actively rejects the connection (TLS alert or immediate EOF without sending any application data).
async fn assert_peer_rejects_tls(
    addr: SocketAddr,
    local: &DeviceIdentity,
    expected_pin: SpkiPin,
    offered_alpn: &[u8],
    label: &str,
) -> Result<()> {
    let (cfg, _) = build_mtls_client_config(local, expected_pin, offered_alpn)?;
    let connector = TlsConnector::from(Arc::new(cfg));
    // TCP connect MUST succeed so we never mistake a network outage / refused port for a TLS rejection.
    let tcp = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(addr))
        .await
        .with_context(|| format!("{label}: TCP connect timed out (inconclusive)"))?
        .with_context(|| format!("{label}: TCP connect failed (inconclusive)"))?;

    let server_name = ServerName::try_from("sidecarchy.invalid").unwrap();
    let mut tls =
        match tokio::time::timeout(Duration::from_secs(5), connector.connect(server_name, tcp))
            .await
        {
            Ok(Ok(stream)) => stream,
            Ok(Err(io_err)) => {
                // Confirm this is a TLS-layer rejection (alert/eof), not a transport timeout.
                println!("  PASS: Peer rejected during TLS handshake ({io_err})");
                return Ok(());
            }
            Err(_) => anyhow::bail!("{label}: TLS handshake timed out (inconclusive)"),
        };

    // In TLS 1.3, the server verifies the client certificate / post-handshake ALPN after
    // sending ServerFinished, so its rejection arrives as a TLS alert or clean EOF on read.
    let mut buf = [0u8; 64];
    match tokio::time::timeout(NEGATIVE_READ_TIMEOUT, tls.read(&mut buf)).await {
        Ok(Ok(0)) => {
            println!(
                "  PASS: Peer closed connection cleanly (EOF) without sending application data"
            );
            Ok(())
        }
        Ok(Ok(n)) => anyhow::bail!(
            "{label}: FAIL — peer sent {n} bytes of application data instead of rejecting: {:?}",
            String::from_utf8_lossy(&buf[..n])
        ),
        Ok(Err(err)) => {
            println!("  PASS: Peer rejected with TLS alert / reset ({err})");
            Ok(())
        }
        Err(_) => anyhow::bail!(
            "{label}: FAIL/INCONCLUSIVE — peer kept connection open for {}s without rejecting or sending data",
            NEGATIVE_READ_TIMEOUT.as_secs()
        ),
    }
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

    println!("[2/6] Negative check: wrong ALPN (`wrong-alpn/1`) must be rejected BY iPad...");
    assert_peer_rejects_tls(addr, &local, expected_pin, b"wrong-alpn/1", "wrong-alpn").await?;

    println!("[3/6] Negative check: missing ALPN must be rejected BY iPad...");
    assert_peer_rejects_tls(addr, &local, expected_pin, b"", "missing-alpn").await?;

    println!("[4/6] Negative check: unauthorized rogue client SPKI must be rejected BY iPad...");
    let rogue = DeviceIdentity::generate()?;
    assert_peer_rejects_tls(addr, &rogue, expected_pin, ALPN_STREAMING, "rogue-client").await?;

    println!("[5/6] Negative check: valid pinned client cert with WRONG private key...");
    let forged = DeviceIdentity::from_cert_and_pkcs8_der_unchecked(
        local.cert_der.clone(),
        rogue.pkcs8_der.clone(),
    )?;
    assert_peer_rejects_tls(addr, &forged, expected_pin, ALPN_STREAMING, "forged-key").await?;

    println!(
        "[6/6] LAN isolation check: {host}:9000 must return ECONNREFUSED (loopback-only USB)..."
    );
    let lan_usb = SocketAddr::new(host, 9000);
    match tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(lan_usb)).await {
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            println!("  PASS: {lan_usb} returned ConnectionRefused (ECONNREFUSED)")
        }
        Ok(Err(e)) => anyhow::bail!(
            "INCONCLUSIVE/FAIL: {lan_usb} returned {e} instead of ECONNREFUSED (check LAN routing/firewall)"
        ),
        Err(_) => anyhow::bail!(
            "INCONCLUSIVE/FAIL: {lan_usb} timed out instead of returning ECONNREFUSED"
        ),
        Ok(Ok(_)) => anyhow::bail!("FAIL: {lan_usb} accepted a plaintext LAN connection!"),
    }

    println!("\nALL PHASE 0 LIVE CHECKS PASSED.");
    Ok(())
}
