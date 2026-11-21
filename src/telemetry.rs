use std::time::{SystemTime, UNIX_EPOCH};

pub fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn video_prefix(captured_ms: u64, sent_ms: u64) -> Vec<u8> {
    format!(r#"{{"cap":{captured_ms},"snd":{sent_ms}}}"#).into_bytes()
}

pub fn log_phone_stats(value: &serde_json::Value) {
    tracing::info!(target: "phone", "PHONE-STATS {value}");
}
