use std::collections::{HashSet, VecDeque};
use std::io::Write;
use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use qrcode::{Color, QrCode};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout};
use tokio_rustls::client::TlsStream;
use zeroize::{Zeroize, Zeroizing};

use super::store::{Receiver, Store};
use crate::control::to_ascii_json_string;
use crate::transport::{DeviceIdentity, mdns, mtls};
use crate::wire::{LengthLimits, read_frame, write_frame};

pub(super) fn emit(value: Value) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{}", to_ascii_json_string(&value))?;
    Ok(out.flush()?)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
    DialManual { tx_id: String, address: SocketAddr },
    Confirm { tx_id: String },
    Cancel { tx_id: String },
}

async fn commands(tx: mpsc::Sender<Command>) {
    let mut input = BufReader::new(tokio::io::stdin());
    loop {
        let mut line = Vec::new();
        if (&mut input)
            .take(8193)
            .read_until(b'\n', &mut line)
            .await
            .is_err()
            || !line.ends_with(b"\n")
            || line.len() > 8192
        {
            return;
        }
        if let Ok(cmd) = serde_json::from_slice(&line)
            && tx.send(cmd).await.is_err()
        {
            return;
        }
    }
}

#[derive(Deserialize)]
struct Commit {
    #[serde(rename = "type")]
    kind: String,
    tok: String,
    receiver_id: String,
    name: String,
    stream_port: u16,
}

struct Candidate {
    stream: TlsStream<TcpStream>,
    receiver: Receiver,
    address: SocketAddr,
    pin: mtls::SpkiPin,
}

async fn dial(addr: SocketAddr, identity: &DeviceIdentity, token: &[u8; 16]) -> Result<Candidate> {
    let (mut stream, peer) = mtls::dial_pairing(addr, identity).await?;
    let frame = timeout(
        Duration::from_secs(5),
        read_frame(&mut stream, LengthLimits { min: 1, max: 8192 }),
    )
    .await??;
    let mut commit: Commit = serde_json::from_slice(&frame).context("invalid pairCommit")?;
    let presented = Zeroizing::new(URL_SAFE_NO_PAD.decode(&commit.tok)?);
    commit.tok.zeroize();
    ensure!(
        commit.kind == "pairCommit"
            && bool::from(presented.as_slice().ct_eq(token))
            && commit.receiver_id == peer.peer_id,
        "invalid pairCommit binding"
    );
    ensure!(
        commit.stream_port != 0
            && !commit.name.is_empty()
            && commit.name.len() <= 256
            && !commit.name.chars().any(char::is_control),
        "invalid pairCommit metadata"
    );
    Ok(Candidate {
        stream,
        address: addr,
        pin: peer.peer_pin,
        receiver: Receiver {
            id: peer.peer_id,
            spki_sha256: peer.peer_pin.to_b64url(),
            name: commit.name,
            port: commit.stream_port,
            last_addresses: vec![addr.ip()],
            manual_host: None,
            paired_at: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        },
    })
}

/// A single owner serializes candidate attempts. No dial task survives
/// reservation, cancellation, or expiry; only the winning stream enters approval.
async fn select_candidate(
    store: &Store,
    tx_id: &str,
    token: &[u8; 16],
    commands: &mut mpsc::Receiver<Command>,
) -> Result<Option<Candidate>> {
    let tag = mtls::pair_tag(token);
    let mut discovery = Box::pin(mdns::browse_pairing(&tag, Duration::from_secs(2)));
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    let mut pending = None;
    loop {
        if pending.is_none()
            && let Some(addr) = queue.pop_front()
        {
            pending = Some(Box::pin(dial(addr, &store.identity, token)));
        }
        tokio::select! {
            biased;
            command = commands.recv() => match command {
                None => return Ok(None),
                Some(Command::Cancel {tx_id:id}) if id == tx_id => return Ok(None),
                Some(Command::DialManual {tx_id:id,address}) if id == tx_id && address.port() != 0
                    && seen.len() < 1024 && seen.insert(address) => {
                    queue.push_back(address);
                }
                _ => {}
            },
            result = async { pending.as_mut().unwrap().await }, if pending.is_some() => {
                pending = None;
                if let Ok(candidate) = result { return Ok(Some(candidate)); }
            },
            peers = &mut discovery => {
                for addr in peers.unwrap_or_default().iter().flat_map(mdns::Peer::socket_addrs) {
                    if seen.len() < 1024 && seen.insert(addr) { queue.push_back(addr); }
                }
                discovery = Box::pin(mdns::browse_pairing(&tag,Duration::from_secs(2)));
            }
        }
    }
}

async fn approve(
    store: &Store,
    tx_id: &str,
    candidate: &mut Candidate,
    commands: &mut mpsc::Receiver<Command>,
) -> Result<&'static str> {
    let receiver = &candidate.receiver;
    if store.read()?.check_pin(receiver).is_err() {
        return Ok("id_pin_conflict");
    }
    emit(
        json!({"type":"candidate","tx_id":tx_id,"receiver_id":receiver.id,"name":receiver.name,
        "peer_fp":format!("sha256:{}",candidate.pin.to_b64url()),"peer_fp_short":candidate.pin.short_fp(),
        "address":candidate.address}),
    )?;
    let mut confirmed = false;
    let update = store.update(|records| {
        records.check_pin(receiver)?;
        let mut receiver = receiver.clone();
        if let Some(old) = records.receivers.iter_mut().find(|r| r.id == receiver.id) {
            receiver.manual_host = old.manual_host.clone();
            *old = receiver;
        } else {
            records.receivers.push(receiver);
        }
        Ok(())
    });
    tokio::pin!(update);
    loop {
        // A closed stream, unexpected data or cancellation takes precedence
        // over confirm, including while waiting to acquire paired.lock.
        tokio::select! {
            biased;
            _ = candidate.stream.read_u8() => return Ok("disconnected"),
            command = commands.recv() => match command {
                None => return Ok("cancelled"),
                Some(Command::Cancel {tx_id:id}) if id == tx_id => return Ok("cancelled"),
                Some(Command::Confirm {tx_id:id}) if id == tx_id => confirmed = true,
                _ => {}
            },
            result = &mut update, if confirmed => {
                match result {
                    Err(e) if e.to_string() == "id_pin_conflict" => return Ok("id_pin_conflict"),
                    other => other?,
                }
                break;
            }
        }
    }
    Ok("paired")
}

async fn acknowledge(stream: &mut TlsStream<TcpStream>, sender_id: &str) -> Result<()> {
    let host_name =
        std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_else(|_| "Linux".into());
    let ack = serde_json::to_vec(
        &json!({"type":"pairAck","status":"ok","sender_id":sender_id,
        "host_name":host_name.trim()}),
    )?;
    // Durable commit already succeeded. Lost ACK is recovered by same-pin re-pair.
    write_frame(stream, &ack).await?;
    Ok(stream.flush().await?)
}

pub(super) async fn qr(store: &Store) -> Result<()> {
    // The QR is a bearer secret. Keep this short-lived helper out of core dumps.
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error()).context("disable pairing core dumps");
    }
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let rng = SystemRandom::new();
    let mut token = Zeroizing::new([0; 16]);
    let mut uuid = [0; 16];
    for bytes in [&mut token[..], &mut uuid[..]] {
        rng.fill(bytes)
            .map_err(|_| anyhow!("random generation failed"))?;
    }
    uuid[6] = uuid[6] & 15 | 64;
    uuid[8] = uuid[8] & 63 | 128;
    let tx_id = mtls::format_uuid(&uuid);
    let deadline = Instant::now() + Duration::from_secs(120);
    {
        let uri = Zeroizing::new(format!(
            "sidecarchy://pair?v=1&sid={}&sfp={}&tok={}",
            store.identity.device_id,
            store.identity.pin,
            URL_SAFE_NO_PAD.encode(token.as_slice())
        ));
        let code = QrCode::new(uri.as_bytes())?;
        let matrix: Vec<Vec<_>> = code
            .to_colors()
            .chunks(code.width())
            .map(|row| row.iter().map(|c| u8::from(*c == Color::Dark)).collect())
            .collect();
        emit(
            json!({"type":"ready","tx_id":tx_id,"qr_uri":uri.as_str(),"qr_matrix":matrix,
            "sender_fp_short":store.identity.pin.short_fp(),"expires_in_s":120}),
        )?;
    }
    let (sender, mut input) = mpsc::channel(16);
    let reader = tokio::spawn(commands(sender));
    let mut committed = None;
    let result = tokio::select! {
        biased;
        _ = term.recv() => Ok("cancelled"),
        _ = tokio::time::sleep_until(deadline) => Ok("expired"),
        result = async {
            let candidate = select_candidate(store,&tx_id,&token,&mut input).await?;
            token.zeroize();
            let Some(mut candidate) = candidate else {return Ok("cancelled")};
            let status = approve(store,&tx_id,&mut candidate,&mut input).await?;
            if status == "paired" {
                committed = Some(candidate.stream);
            }
            Ok(status)
        } => result,
    };
    token.zeroize();
    reader.abort();
    if let Some(mut stream) = committed {
        let _ = timeout(
            Duration::from_secs(2),
            acknowledge(&mut stream, &store.identity.device_id),
        )
        .await;
    }
    emit(
        json!({"type":"terminal","tx_id":tx_id,"status":result.as_ref().copied().unwrap_or("error")}),
    )?;
    result.map(|_| ())
}
