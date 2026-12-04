//! Control-message types (PROTOCOL.md §6).
//!
//! Unknown `type` values and unknown fields on a known type MUST be ignored.
//! Unparseable payloads MUST be ignored, not treated as fatal.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use super::demux::{DemuxError, validate_outbound_control};

/// Protocol version this sender speaks.
pub const PROTOCOL_VERSION: u32 = 3;
/// Oldest receiver `pv` still supported. Stays at 1 until a floor raise.
pub const MIN_SUPPORTED_PEER: u32 = 1;
/// A peer that advertises no `pv` is protocol 1.
pub const ASSUMED_WHEN_ABSENT: u32 = 1;

#[derive(Debug, Error)]
pub enum MsgError {
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Demux(#[from] DemuxError),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    #[serde(rename = "pixelsWide")]
    pub pixels_wide: u32,
    #[serde(rename = "pixelsHigh")]
    pub pixels_high: u32,
    pub scale: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pv: Option<u32>,
    #[serde(
        rename = "cursorPort",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cursor_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub addrs: Option<Vec<String>>,
    #[serde(
        rename = "maxEncodeWide",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub max_encode_wide: Option<u32>,
    #[serde(
        rename = "maxEncodeHigh",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub max_encode_high: Option<u32>,
}

impl Hello {
    pub fn protocol_version(&self) -> u32 {
        self.pv.unwrap_or(ASSUMED_WHEN_ABSENT)
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.pixels_wide, self.pixels_high)
    }

    pub fn kind(&self) -> &str {
        self.device.as_deref().unwrap_or("device")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TouchPhase {
    Began,
    Moved,
    Ended,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Touch {
    pub phase: TouchPhase,
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scroll {
    pub dx: f64,
    pub dy: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PencilPhase {
    Down,
    Move,
    Up,
    Hover,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pencil {
    pub phase: PencilPhase,
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub pressure: f64,
    #[serde(default)]
    pub azimuth: f64,
    #[serde(default = "default_altitude")]
    pub altitude: f64,
    #[serde(default)]
    pub rotation: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t: Option<f64>,
}

fn default_altitude() -> f64 {
    std::f64::consts::FRAC_PI_2
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proximity {
    pub entering: bool,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InputEvent {
    Touch(Touch),
    Scroll(Scroll),
    Pencil(Pencil),
    Proximity(Proximity),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Inbound {
    Hello(Hello),
    Ping { t: f64 },
    Touch(Touch),
    Scroll(Scroll),
    Pencil(Pencil),
    Proximity(Proximity),
    Kf,
    Stats(Value),
    Sleeping,
    Busy { active_host: Option<String> },
    Closing,
    CursorAck,
    Unknown { type_name: String, raw: Value },
}

/// Parse a receiver→sender control payload. `None` means unparseable: ignore.
pub fn parse_inbound(payload: &[u8]) -> Option<Inbound> {
    let value: Value = serde_json::from_slice(payload).ok()?;
    let type_name = value.get("type")?.as_str()?.to_owned();
    Some(match type_name.as_str() {
        "hello" => Inbound::Hello(serde_json::from_value(value).ok()?),
        "ping" => {
            let t = value.get("t")?.as_f64()?;
            Inbound::Ping { t }
        }
        "touch" => Inbound::Touch(serde_json::from_value(value).ok()?),
        "scroll" => Inbound::Scroll(serde_json::from_value(value).ok()?),
        "pencil" => Inbound::Pencil(serde_json::from_value(value).ok()?),
        "proximity" => Inbound::Proximity(serde_json::from_value(value).ok()?),
        "kf" => Inbound::Kf,
        "stats" => Inbound::Stats(value),
        "sleeping" => Inbound::Sleeping,
        "busy" => Inbound::Busy {
            active_host: value
                .get("activeHost")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "closing" => Inbound::Closing,
        "cursorAck" => Inbound::CursorAck,
        _ => Inbound::Unknown {
            type_name,
            raw: value,
        },
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub pv: u32,
    pub min: u32,
}

impl Welcome {
    pub fn current() -> Self {
        Self {
            pv: PROTOCOL_VERSION,
            min: MIN_SUPPORTED_PEER,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateRequired {
    pub target: String,
    pub store: String,
    pub message: String,
}

impl UpdateRequired {
    pub fn for_kind(kind: &str) -> Self {
        let is_mac = kind.eq_ignore_ascii_case("Mac");
        if is_mac {
            Self {
                target: "mac".into(),
                store: "https://opendisplay.app".into(),
                message: "The OpenDisplay Receiver app on that Mac is too old for this sender. Use Check for Updates… there to reconnect.".into(),
            }
        } else {
            Self {
                target: "ios".into(),
                store: "https://apps.apple.com".into(),
                message: format!(
                    "This {kind} app is too old for this sender. Update OpenDisplay from the App Store to reconnect."
                ),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pong {
    pub t: f64,
    pub mt: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PingHealth {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drops: Option<u64>,
    #[serde(rename = "encDrops", skip_serializing_if = "Option::is_none")]
    pub enc_drops: Option<u64>,
    #[serde(rename = "netDrops", skip_serializing_if = "Option::is_none")]
    pub net_drops: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inp50: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inp95: Option<f64>,
    #[serde(rename = "capFps", skip_serializing_if = "Option::is_none")]
    pub cap_fps: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cursor {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub y: Option<f64>,
    pub v: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub s: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CursorImg {
    pub nw: f64,
    pub nh: f64,
    pub ax: f64,
    pub ay: f64,
    pub png: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum Outbound {
    #[serde(rename = "pong")]
    Pong { t: f64, mt: f64 },
    #[serde(rename = "ping")]
    Ping {
        #[serde(skip_serializing_if = "Option::is_none")]
        drops: Option<u64>,
        #[serde(rename = "encDrops", skip_serializing_if = "Option::is_none")]
        enc_drops: Option<u64>,
        #[serde(rename = "netDrops", skip_serializing_if = "Option::is_none")]
        net_drops: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pending: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        inp50: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        inp95: Option<f64>,
        #[serde(rename = "capFps", skip_serializing_if = "Option::is_none")]
        cap_fps: Option<u32>,
    },
    #[serde(rename = "welcome")]
    Welcome { pv: u32, min: u32 },
    #[serde(rename = "updateRequired")]
    UpdateRequired {
        target: String,
        store: String,
        message: String,
    },
    #[serde(rename = "cursor")]
    Cursor {
        #[serde(skip_serializing_if = "Option::is_none")]
        x: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
        v: u8,
        #[serde(skip_serializing_if = "Option::is_none")]
        s: Option<u64>,
    },
    #[serde(rename = "cursorImg")]
    CursorImg {
        nw: f64,
        nh: f64,
        ax: f64,
        ay: f64,
        png: String,
    },
}

impl Outbound {
    pub fn welcome() -> Self {
        Outbound::Welcome {
            pv: PROTOCOL_VERSION,
            min: MIN_SUPPORTED_PEER,
        }
    }

    pub fn pong(t: f64, mt: f64) -> Self {
        Outbound::Pong { t, mt }
    }

    pub fn ping(health: &PingHealth) -> Self {
        Outbound::Ping {
            drops: health.drops,
            enc_drops: health.enc_drops,
            net_drops: health.net_drops,
            pending: health.pending,
            inp50: health.inp50,
            inp95: health.inp95,
            cap_fps: health.cap_fps,
        }
    }

    pub fn update_required(kind: &str) -> Self {
        let u = UpdateRequired::for_kind(kind);
        Outbound::UpdateRequired {
            target: u.target,
            store: u.store,
            message: u.message,
        }
    }
}

/// Serialize an outbound control message and reject anything the demux would
/// treat as video.
pub fn encode_control(msg: &Outbound) -> Result<Vec<u8>, MsgError> {
    let bytes = serde_json::to_vec(msg)?;
    validate_outbound_control(&bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_absent_pv_is_1() {
        let h: Hello = serde_json::from_str(
            r#"{"type":"hello","pixelsWide":2732,"pixelsHigh":2048,"scale":2}"#,
        )
        .unwrap();
        assert_eq!(h.protocol_version(), 1);
        assert_eq!(h.dimensions(), (2732, 2048));
    }

    #[test]
    fn hello_ignores_unknown_fields() {
        let inbound = parse_inbound(
            br#"{"type":"hello","pixelsWide":1,"pixelsHigh":2,"scale":2,"future":true,"cursorPort":9001}"#,
        )
        .unwrap();
        match inbound {
            Inbound::Hello(h) => {
                assert_eq!(h.cursor_port, Some(9001));
                assert_eq!(h.pixels_wide, 1);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unknown_type_is_not_fatal() {
        match parse_inbound(br#"{"type":"brandNew","x":1}"#) {
            Some(Inbound::Unknown { type_name, .. }) => assert_eq!(type_name, "brandNew"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn unparseable_is_none() {
        assert!(parse_inbound(b"not json").is_none());
        assert!(parse_inbound(br#"{"pixelsWide":1}"#).is_none());
    }

    #[test]
    fn welcome_encodes_under_demux() {
        let bytes = encode_control(&Outbound::welcome()).unwrap();
        assert_eq!(
            super::super::classify(&bytes),
            super::super::Channel::Control
        );
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v["type"], "welcome");
        assert_eq!(v["pv"], PROTOCOL_VERSION);
        assert_eq!(v["min"], MIN_SUPPORTED_PEER);
    }

    #[test]
    fn ping_health_omits_none_fields() {
        let bytes = encode_control(&Outbound::ping(&PingHealth {
            cap_fps: Some(30),
            ..PingHealth::default()
        }))
        .unwrap();
        let s = String::from_utf8(bytes).unwrap();
        assert!(s.contains("capFps"));
        assert!(!s.contains("encDrops"));
    }

    #[test]
    fn stats_keeps_free_form_object() {
        match parse_inbound(br#"{"type":"stats","fps":59.9,"transport":"wifi"}"#) {
            Some(Inbound::Stats(v)) => {
                assert_eq!(v["fps"], 59.9);
                assert_eq!(v["transport"], "wifi");
            }
            other => panic!("{other:?}"),
        }
    }
}
