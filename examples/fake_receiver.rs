//! Fake OpenDisplay receiver for M1 loopback tests.
//!
//! Listens on TCP :9000, sends `hello` + `ping`, demuxes inbound frames with
//! [`opendisplay_hypr::wire::classify`], counts video, and optionally pipes
//! Annex B to `ffplay -f h264 -`.
//!
//! ```text
//! cargo run --example fake_receiver -- --play
//! cargo run --example fake_receiver -- --rotate --kf-every 10
//! ```

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use opendisplay_hypr::wire::{
    Channel, LengthLimits, NAL_AUD, NAL_FILLER, NAL_IDR, NAL_PPS, NAL_SPS, classify, encode_frame,
    picture_count, read_frame, strip_telemetry, walk_nal_types,
};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

#[derive(Parser, Debug, Clone)]
#[command(about = "Fake OpenDisplay receiver (hello/ping/kf, optional ffplay)")]
struct Args {
    #[arg(long, default_value_t = 9000)]
    port: u16,
    /// Pipe Annex B (telemetry stripped) to `ffplay -f h264 -`.
    #[arg(long)]
    play: bool,
    /// Re-hello portrait at 20s and landscape at 45s (mirrors tools/fake-receiver.swift).
    #[arg(long)]
    rotate: bool,
    /// Send `kf` every N seconds (0 disables).
    #[arg(long, value_name = "SECS")]
    kf_every: Option<f64>,
    #[arg(long, default_value_t = 2732)]
    pixels_wide: u32,
    #[arg(long, default_value_t = 2048)]
    pixels_high: u32,
    #[arg(long, default_value_t = 2.0)]
    scale: f64,
    #[arg(long, default_value = "FAKE-3")]
    id: String,
}

fn hello_json(wide: u32, high: u32, scale: f64, id: &str) -> Vec<u8> {
    format!(
        r#"{{"type":"hello","pixelsWide":{wide},"pixelsHigh":{high},"scale":{scale},"device":"iPad","id":"{id}","pv":3}}"#
    )
    .into_bytes()
}

fn ping_json() -> Vec<u8> {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0);
    format!(r#"{{"type":"ping","t":{t}}}"#).into_bytes()
}

fn kf_json() -> Vec<u8> {
    br#"{"type":"kf"}"#.to_vec()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let listener = TcpListener::bind(("0.0.0.0", args.port)).await?;
    println!("fake receiver listening on {}", args.port);

    loop {
        let (stream, peer) = listener.accept().await?;
        println!("connection from {peer}");
        let args = args.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_conn(stream, args).await {
                eprintln!("session ended: {e:#}");
            }
        });
    }
}

async fn handle_conn(mut stream: TcpStream, args: Args) -> anyhow::Result<()> {
    let _ = stream.set_nodelay(true);
    stream
        .write_all(&encode_frame(&hello_json(
            args.pixels_wide,
            args.pixels_high,
            args.scale,
            &args.id,
        )))
        .await?;

    let (mut reader, mut writer) = stream.into_split();
    let (cancel_tx, mut cancel_rx) = watch::channel(false);

    let rotate = args.rotate;
    let kf_every = args.kf_every.filter(|s| *s > 0.0);
    let wide = args.pixels_wide;
    let high = args.pixels_high;
    let scale = args.scale;
    let id = args.id.clone();
    let awaiting_idr = Arc::new(AtomicBool::new(false));
    let write_awaiting_idr = Arc::clone(&awaiting_idr);

    let write_task = tokio::spawn(async move {
        let start = Instant::now();
        let mut ping = tokio::time::interval(Duration::from_secs(2));
        ping.tick().await; // don't fire immediately
        let mut kf = kf_every.map(|s| tokio::time::interval(Duration::from_secs_f64(s)));
        if let Some(k) = kf.as_mut() {
            k.tick().await;
        }
        let mut rotated_portrait = false;
        let mut rotated_landscape = false;
        loop {
            tokio::select! {
                _ = ping.tick() => {
                    if writer.write_all(&encode_frame(&ping_json())).await.is_err() {
                        break;
                    }
                }
                _ = async {
                    if let Some(k) = kf.as_mut() {
                        k.tick().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    if writer.write_all(&encode_frame(&kf_json())).await.is_err() {
                        break;
                    }
                    write_awaiting_idr.store(true, Ordering::Release);
                    println!("sent kf");
                }
                _ = tokio::time::sleep(Duration::from_millis(200)), if rotate => {
                    let elapsed = start.elapsed();
                    if !rotated_portrait && elapsed >= Duration::from_secs(20) {
                        rotated_portrait = true;
                        println!("simulating rotation -> portrait");
                        let _ = writer
                            .write_all(&encode_frame(&hello_json(high, wide, scale, &id)))
                            .await;
                    } else if !rotated_landscape && elapsed >= Duration::from_secs(45) {
                        rotated_landscape = true;
                        println!("simulating rotation -> landscape");
                        let _ = writer
                            .write_all(&encode_frame(&hello_json(wide, high, scale, &id)))
                            .await;
                    }
                }
                _ = cancel_rx.changed() => break,
            }
        }
    });

    let mut play = if args.play {
        match Command::new("ffplay")
            .args([
                "-f",
                "h264",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-i",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(child) => Some(child),
            Err(e) => {
                eprintln!("--play: ffplay not available ({e}); counting frames only");
                None
            }
        }
    } else {
        None
    };
    let mut ff_in = play.as_mut().and_then(|c| c.stdin.take());

    let mut frames = 0u64;
    let mut bytes = 0u64;
    let mut window = Instant::now();
    let mut logged_idr = false;

    while let Ok(payload) = read_frame(&mut reader, LengthLimits::sender_to_receiver()).await {
        match classify(&payload) {
            Channel::Control => {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload)
                    && v["type"] == "welcome"
                {
                    println!("welcome pv={} min={}", v["pv"], v["min"]);
                }
            }
            Channel::Video => {
                frames += 1;
                bytes += payload.len() as u64;
                let (telemetry, annex) = strip_telemetry(&payload);
                let nals = walk_nal_types(&payload);
                anyhow::ensure!(
                    !nals.contains(&NAL_AUD) && !nals.contains(&NAL_FILLER),
                    "sender emitted AUD/filler NALs: {nals:?}"
                );
                anyhow::ensure!(
                    picture_count(annex) == 1,
                    "wire frame must hold one picture"
                );
                anyhow::ensure!(
                    !(0..annex.len().saturating_sub(2)).any(|i| {
                        annex[i..].starts_with(&[0, 0, 1]) && (i == 0 || annex[i - 1] != 0)
                    }),
                    "sender emitted a 3-byte Annex B start code"
                );
                if awaiting_idr.load(Ordering::Acquire) {
                    anyhow::ensure!(
                        nals.contains(&NAL_IDR),
                        "first video frame after kf was not IDR: {nals:?}"
                    );
                    awaiting_idr.store(false, Ordering::Release);
                }
                if nals.contains(&NAL_IDR) {
                    anyhow::ensure!(
                        nals.starts_with(&[NAL_SPS, NAL_PPS]),
                        "IDR does not begin SPS,PPS: {nals:?}"
                    );
                }
                if nals.contains(&NAL_IDR) && !logged_idr {
                    logged_idr = true;
                    println!("first IDR NAL walk: {nals:?}");
                    if nals.len() >= 3
                        && nals[0] == NAL_SPS
                        && nals[1] == NAL_PPS
                        && nals.contains(&NAL_IDR)
                    {
                        println!("IDR begins SPS,PPS,… as required");
                    }
                }
                if let Some(t) = telemetry
                    && frames <= 3
                {
                    println!("telemetry cap={} snd={}", t.cap, t.snd);
                }
                if let Some(stdin) = ff_in.as_mut()
                    && stdin.write_all(annex).is_err()
                {
                    break;
                }
                let elapsed = window.elapsed();
                if elapsed >= Duration::from_secs(5) {
                    let fps = frames as f64 / elapsed.as_secs_f64();
                    let mbps = (bytes as f64) * 8.0 / elapsed.as_secs_f64() / 1_000_000.0;
                    println!("recv {fps:.0} frames/s  {mbps:.1} Mbit/s");
                    frames = 0;
                    bytes = 0;
                    window = Instant::now();
                }
            }
        }
    }

    let _ = cancel_tx.send(true);
    let _ = write_task.await;
    if let Some(mut child) = play {
        let _ = child.kill();
    }
    println!("closed");
    Ok(())
}
