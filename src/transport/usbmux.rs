//! Native usbmuxd client (plan D9 / PROTOCOL.md §2.2).
//!
//! Packet:
//! `[u32 LE total length][u32 LE version=1][u32 LE type=8 plist][u32 LE tag][XML plist]`
//!
//! After a successful `Connect` the same socket is a transparent byte pipe to
//! TCP `port` on the device. Listen uses a separate long-lived socket.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Cursor;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plist::{Dictionary, Value};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

pub const SOCKET_PATH: &str = "/var/run/usbmuxd";
pub const APP_PORT: u16 = 9000;
pub const LOCKDOWN_PORT: u16 = 62078;
const PLIST_VERSION: u32 = 1;
const PLIST_TYPE: u32 = 8;
const MAX_PACKET: u32 = 1 << 20;
const PROG_NAME: &str = "OpenDisplay";
const CLIENT_VERSION: &str = "OpenDisplay";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsbmuxDevice {
    /// usbmuxd handle — changes on every replug.
    pub device_id: u32,
    /// Stable hardware identifier. Distinct from `hello.id`.
    pub udid: String,
    /// lockdownd DeviceName, best-effort.
    pub name: Option<String>,
}

impl UsbmuxDevice {
    pub fn label(&self) -> String {
        format!("{} (USB)", self.name.as_deref().unwrap_or("iPhone / iPad"))
    }
}

#[derive(Debug, Error)]
pub enum UsbmuxError {
    #[error("no USB device attached")]
    NoDevice,
    #[error("the device is not listening on the port")]
    Refused,
    #[error("usbmuxd result {0}")]
    Result(i64),
    #[error("usbmuxd protocol error: {0}")]
    Protocol(String),
    #[error("usbmuxd socket {path} is not available: {source}")]
    SocketUnavailable {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Plist(#[from] plist::Error),
}

impl UsbmuxError {
    pub fn is_refused(&self) -> bool {
        matches!(self, Self::Refused)
    }

    pub fn pairing_hint(&self) -> Option<&'static str> {
        match self {
            Self::Refused => Some(
                "usbmuxd result 3: device attached but port 9000 refused. Open the OpenDisplay app, then try `idevicepair pair` if it stays refused.",
            ),
            _ => None,
        }
    }
}

/// usbmuxd wants the TCP port in network byte order, stored as an integer.
pub fn mux_port(port: u16) -> i64 {
    i64::from(port.rotate_left(8))
}

pub fn encode_plist_packet(msg: &Dictionary, tag: u32) -> Result<Vec<u8>, UsbmuxError> {
    let mut body = Vec::new();
    Value::Dictionary(msg.clone()).to_writer_xml(&mut body)?;
    let total = 16u32 + body.len() as u32;
    let mut packet = Vec::with_capacity(total as usize);
    packet.extend_from_slice(&total.to_le_bytes());
    packet.extend_from_slice(&PLIST_VERSION.to_le_bytes());
    packet.extend_from_slice(&PLIST_TYPE.to_le_bytes());
    packet.extend_from_slice(&tag.to_le_bytes());
    packet.extend_from_slice(&body);
    Ok(packet)
}

pub fn decode_plist_header(header: &[u8; 16]) -> Result<(u32, u32), UsbmuxError> {
    let total = u32::from_le_bytes(header[0..4].try_into().unwrap());
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let ty = u32::from_le_bytes(header[8..12].try_into().unwrap());
    let tag = u32::from_le_bytes(header[12..16].try_into().unwrap());
    if !(16..=MAX_PACKET).contains(&total) {
        return Err(UsbmuxError::Protocol(format!("bad message length {total}")));
    }
    if version != PLIST_VERSION {
        return Err(UsbmuxError::Protocol(format!(
            "unexpected version {version}"
        )));
    }
    if ty != PLIST_TYPE {
        return Err(UsbmuxError::Protocol(format!("unexpected type {ty}")));
    }
    Ok((total, tag))
}

pub fn decode_plist_body(body: &[u8]) -> Result<Dictionary, UsbmuxError> {
    if body.is_empty() {
        return Ok(Dictionary::new());
    }
    let value = Value::from_reader(Cursor::new(body))?;
    value
        .into_dictionary()
        .ok_or_else(|| UsbmuxError::Protocol("non-dictionary message".into()))
}

fn request(message_type: &str) -> Dictionary {
    let mut d = Dictionary::new();
    d.insert(
        "MessageType".into(),
        Value::String(message_type.to_string()),
    );
    d.insert("ProgName".into(), Value::String(PROG_NAME.into()));
    d.insert(
        "ClientVersionString".into(),
        Value::String(CLIENT_VERSION.into()),
    );
    d
}

fn dict_str(d: &Dictionary, key: &str) -> Option<String> {
    d.get(key)?.as_string().map(str::to_string)
}

fn dict_int(d: &Dictionary, key: &str) -> Option<i64> {
    d.get(key)?.as_signed_integer()
}

/// Parse a usbmuxd Properties dict. Only USB (wired) devices — Network
/// entries belong on the Bonjour path.
pub fn parse_device_properties(props: &Dictionary) -> Option<UsbmuxDevice> {
    if dict_str(props, "ConnectionType").as_deref() != Some("USB") {
        return None;
    }
    let device_id = dict_int(props, "DeviceID")? as u32;
    let udid = dict_str(props, "SerialNumber")?;
    Some(UsbmuxDevice {
        device_id,
        udid,
        name: None,
    })
}

fn map_result_number(n: i64) -> Result<(), UsbmuxError> {
    match n {
        0 => Ok(()),
        2 => Err(UsbmuxError::NoDevice),
        3 => Err(UsbmuxError::Refused),
        other => Err(UsbmuxError::Result(other)),
    }
}

async fn open_socket(path: &Path) -> Result<UnixStream, UsbmuxError> {
    match UnixStream::connect(path).await {
        Ok(s) => Ok(s),
        Err(e) => Err(UsbmuxError::SocketUnavailable {
            path: path.display().to_string(),
            source: e,
        }),
    }
}

async fn send_request(
    stream: &mut UnixStream,
    msg: &Dictionary,
    tag: u32,
) -> Result<(), UsbmuxError> {
    let packet = encode_plist_packet(msg, tag)?;
    stream.write_all(&packet).await?;
    Ok(())
}

async fn read_message(stream: &mut UnixStream) -> Result<Dictionary, UsbmuxError> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header).await?;
    let (total, _tag) = decode_plist_header(&header)?;
    let mut body = vec![0u8; (total - 16) as usize];
    if !body.is_empty() {
        stream.read_exact(&mut body).await?;
    }
    decode_plist_body(&body)
}

// Honor a local usbmuxd socket override, never a TCP daemon address.
fn local_socket_path() -> PathBuf {
    std::env::var_os("USBMUXD_SOCKET_ADDRESS")
        .as_deref()
        .and_then(local_socket_override)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(SOCKET_PATH))
}

fn local_socket_override(address: &OsStr) -> Option<&Path> {
    let bytes = address.as_bytes();
    let path = Path::new(OsStr::from_bytes(
        bytes.strip_prefix(b"UNIX:").unwrap_or(bytes),
    ));
    path.is_absolute().then_some(path)
}

pub async fn list_devices() -> Result<Vec<UsbmuxDevice>, UsbmuxError> {
    list_devices_at(&local_socket_path()).await
}

pub async fn list_devices_at(path: &Path) -> Result<Vec<UsbmuxDevice>, UsbmuxError> {
    let mut stream = open_socket(path).await?;
    send_request(&mut stream, &request("ListDevices"), 1).await?;
    let reply = read_message(&mut stream).await?;
    let mut devices = Vec::new();
    if let Some(Value::Array(entries)) = reply.get("DeviceList") {
        for entry in entries {
            let Some(dict) = entry.as_dictionary() else {
                continue;
            };
            let Some(Value::Dictionary(props)) = dict.get("Properties") else {
                continue;
            };
            if let Some(dev) = parse_device_properties(props) {
                devices.push(dev);
            }
        }
    }
    Ok(devices)
}

/// Connect to `port` on `device_id`. On success the socket is a raw byte pipe.
pub async fn connect(device_id: u32, port: u16) -> Result<UnixStream, UsbmuxError> {
    connect_at(&local_socket_path(), device_id, port).await
}

pub async fn connect_at(path: &Path, device_id: u32, port: u16) -> Result<UnixStream, UsbmuxError> {
    let mut stream = open_socket(path).await?;
    let mut msg = request("Connect");
    msg.insert(
        "DeviceID".into(),
        Value::Integer(i64::from(device_id).into()),
    );
    msg.insert("PortNumber".into(), Value::Integer(mux_port(port).into()));
    send_request(&mut stream, &msg, 1).await?;
    let reply = read_message(&mut stream).await?;
    if dict_str(&reply, "MessageType").as_deref() != Some("Result") {
        return Err(UsbmuxError::Protocol("unexpected reply to Connect".into()));
    }
    map_result_number(dict_int(&reply, "Number").unwrap_or(-1))?;
    Ok(stream)
}

/// Resolve a device (specific UDID, or the first wired one) and connect.
pub async fn dial(
    udid: Option<&str>,
    port: u16,
) -> Result<(UsbmuxDevice, UnixStream), UsbmuxError> {
    let devices = list_devices().await?;
    let device = match udid {
        Some(u) => devices.into_iter().find(|d| d.udid == u),
        None => devices.into_iter().next(),
    };
    let device = device.ok_or(UsbmuxError::NoDevice)?;
    let stream = connect(device.device_id, port).await?;
    Ok((device, stream))
}

/// Best-effort DeviceName from lockdownd. Failures are non-fatal for callers.
pub async fn device_name(device_id: u32) -> Result<String, UsbmuxError> {
    let mut stream = connect(device_id, LOCKDOWN_PORT).await?;
    let mut req = Dictionary::new();
    req.insert("Request".into(), Value::String("GetValue".into()));
    req.insert("Key".into(), Value::String("DeviceName".into()));
    req.insert("Label".into(), Value::String(PROG_NAME.into()));
    let mut body = Vec::new();
    Value::Dictionary(req).to_writer_xml(&mut body)?;
    let mut packet = Vec::with_capacity(4 + body.len());
    packet.extend_from_slice(&(body.len() as u32).to_be_bytes());
    packet.extend_from_slice(&body);
    stream.write_all(&packet).await?;
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).await?;
    let length = u32::from_be_bytes(header);
    if length == 0 || length >= 1 << 16 {
        return Err(UsbmuxError::Protocol(format!(
            "bad lockdown reply length {length}"
        )));
    }
    let mut body = vec![0u8; length as usize];
    stream.read_exact(&mut body).await?;
    let value = Value::from_reader(Cursor::new(body))?;
    let dict = value
        .as_dictionary()
        .ok_or_else(|| UsbmuxError::Protocol("lockdown reply not a dict".into()))?;
    dict_str(dict, "Value")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| UsbmuxError::Protocol("lockdown GetValue(DeviceName) not answered".into()))
}

/// Long-lived Listen subscription. Uses its own daemon socket, independent of
/// Connect tunnels. Seeds from ListDevices so already-plugged devices appear.
pub fn spawn_watcher() -> (watch::Receiver<Vec<UsbmuxDevice>>, JoinHandle<()>) {
    spawn_watcher_at(SOCKET_PATH)
}

pub fn spawn_watcher_at(
    path: impl Into<String>,
) -> (watch::Receiver<Vec<UsbmuxDevice>>, JoinHandle<()>) {
    let path = path.into();
    let (tx, rx) = watch::channel(Vec::new());
    let task = tokio::spawn(async move {
        loop {
            match watch_once(&path, &tx).await {
                Ok(()) => {}
                Err(e) => tracing::info!(error = %e, "usbmux watcher: retrying in 3s"),
            }
            if tx.send(Vec::new()).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
    (rx, task)
}

async fn watch_once(path: &str, tx: &watch::Sender<Vec<UsbmuxDevice>>) -> Result<(), UsbmuxError> {
    let mut devices: BTreeMap<u32, UsbmuxDevice> = BTreeMap::new();
    match list_devices_at(Path::new(path)).await {
        Ok(attached) => {
            for d in attached {
                tracing::info!(udid = %d.udid, "usbmux initial device");
                devices.insert(d.device_id, d);
            }
            let _ = tx.send(devices.values().cloned().collect());
        }
        Err(e) => tracing::info!(error = %e, "usbmux initial device scan"),
    }

    let mut stream = open_socket(Path::new(path)).await?;
    send_request(&mut stream, &request("Listen"), 1).await?;
    loop {
        let msg = read_message(&mut stream).await?;
        handle_listen_message(&msg, &mut devices);
        if tx.send(devices.values().cloned().collect()).is_err() {
            return Ok(());
        }
    }
}

fn handle_listen_message(msg: &Dictionary, devices: &mut BTreeMap<u32, UsbmuxDevice>) {
    let Some(device_id) = dict_int(msg, "DeviceID").map(|n| n as u32) else {
        return;
    };
    match dict_str(msg, "MessageType").as_deref() {
        Some("Attached") => {
            let props = msg
                .get("Properties")
                .and_then(Value::as_dictionary)
                .cloned()
                .unwrap_or_default();
            if let Some(dev) = parse_device_properties(&props) {
                tracing::info!(udid = %dev.udid, "usbmux attached");
                devices.insert(device_id, dev);
            }
        }
        Some("Detached") => {
            if let Some(dev) = devices.remove(&device_id) {
                tracing::info!(udid = %dev.udid, "usbmux detached");
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_override_accepts_only_absolute_unix_paths() {
        let path = Some(Path::new("/tmp/test-usbmuxd"));
        for (address, expected) in [
            ("/tmp/test-usbmuxd", path),
            ("UNIX:/tmp/test-usbmuxd", path),
            ("127.0.0.1:27015", None),
            ("relative/usbmuxd", None),
            ("UNIX:relative/usbmuxd", None),
        ] {
            assert_eq!(local_socket_override(OsStr::new(address)), expected);
        }
    }

    #[test]
    fn port_9000_is_big_endian_swapped() {
        // 9000 = 0x2328 → 0x2823 = 10275, matching Mac/Usbmux.swift.
        assert_eq!(mux_port(9000), 10275);
        // 62078 = 0xF27E → byte-swapped 0x7EF2.
        assert_eq!(mux_port(LOCKDOWN_PORT), 0x7EF2);
    }

    #[test]
    fn packet_roundtrip() {
        let mut msg = request("ListDevices");
        let packet = encode_plist_packet(&msg, 1).unwrap();
        assert_eq!(&packet[4..8], &1u32.to_le_bytes());
        assert_eq!(&packet[8..12], &8u32.to_le_bytes());
        let header: [u8; 16] = packet[..16].try_into().unwrap();
        let (total, tag) = decode_plist_header(&header).unwrap();
        assert_eq!(tag, 1);
        assert_eq!(total as usize, packet.len());
        let dict = decode_plist_body(&packet[16..]).unwrap();
        assert_eq!(
            dict_str(&dict, "MessageType").as_deref(),
            Some("ListDevices")
        );
        assert_eq!(dict_str(&dict, "ProgName").as_deref(), Some("OpenDisplay"));
        assert_eq!(
            dict_str(&dict, "ClientVersionString").as_deref(),
            Some("OpenDisplay")
        );
        msg.insert("extra".into(), Value::String("x".into()));
        let _ = msg;
    }

    #[test]
    fn parses_usb_properties_and_skips_network() {
        let mut usb = Dictionary::new();
        usb.insert("ConnectionType".into(), Value::String("USB".into()));
        usb.insert("DeviceID".into(), Value::Integer(3i64.into()));
        usb.insert(
            "SerialNumber".into(),
            Value::String("test-usb-serial".into()),
        );
        let dev = parse_device_properties(&usb).unwrap();
        assert_eq!(dev.device_id, 3);
        assert_eq!(dev.udid, "test-usb-serial");

        let mut net = usb.clone();
        net.insert("ConnectionType".into(), Value::String("Network".into()));
        assert!(parse_device_properties(&net).is_none());
    }

    #[test]
    fn result_codes() {
        assert!(map_result_number(0).is_ok());
        assert!(matches!(map_result_number(2), Err(UsbmuxError::NoDevice)));
        assert!(matches!(map_result_number(3), Err(UsbmuxError::Refused)));
        assert!(matches!(map_result_number(6), Err(UsbmuxError::Result(6))));
        assert!(UsbmuxError::Refused.pairing_hint().is_some());
    }

    #[test]
    fn listen_attached_detached() {
        let mut devices = BTreeMap::new();
        let mut props = Dictionary::new();
        props.insert("ConnectionType".into(), Value::String("USB".into()));
        props.insert("DeviceID".into(), Value::Integer(7i64.into()));
        props.insert("SerialNumber".into(), Value::String("UDID".into()));
        let mut attached = Dictionary::new();
        attached.insert("MessageType".into(), Value::String("Attached".into()));
        attached.insert("DeviceID".into(), Value::Integer(7i64.into()));
        attached.insert("Properties".into(), Value::Dictionary(props));
        handle_listen_message(&attached, &mut devices);
        assert_eq!(devices.len(), 1);

        let mut detached = Dictionary::new();
        detached.insert("MessageType".into(), Value::String("Detached".into()));
        detached.insert("DeviceID".into(), Value::Integer(7i64.into()));
        handle_listen_message(&detached, &mut devices);
        assert!(devices.is_empty());
    }

    #[test]
    fn listen_result_without_properties_is_ignored() {
        let mut devices = BTreeMap::new();
        let mut result = request("Result");
        result.insert("Number".into(), Value::Integer(0i64.into()));
        handle_listen_message(&result, &mut devices);
        assert!(devices.is_empty());
    }
}
