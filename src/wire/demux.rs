//! Sender→receiver channel demux (PROTOCOL.md §4).
//!
//! A payload is JSON control iff all three hold:
//! 1. length `< 32768`
//! 2. first byte is `{`
//! 3. no NUL byte
//!
//! Anything else is video. Receiver→sender frames are always JSON, so the
//! sender never demuxes inbound; this function is for the fake receiver and
//! for validating every outbound control frame.

use thiserror::Error;

/// Exclusive upper bound on a control payload that still classifies as JSON.
pub const JSON_DEMUX_MAX_LEN: usize = 32_768;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Control,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DemuxError {
    #[error(
        "control payload is {len} bytes; must be < {JSON_DEMUX_MAX_LEN} to pass the pv-3 demux heuristic"
    )]
    TooLong { len: usize },
    #[error("control payload must start with '{{'")]
    BadStart,
    #[error("control payload contains a NUL byte and would be demuxed as video")]
    ContainsNul,
}

/// Classify a sender→receiver payload. Isolated so `pv` 4 can swap it.
pub fn classify(payload: &[u8]) -> Channel {
    if payload.len() < JSON_DEMUX_MAX_LEN && payload.first() == Some(&b'{') && !payload.contains(&0)
    {
        Channel::Control
    } else {
        Channel::Video
    }
}

/// Reject an outbound control payload that the receiver would treat as video.
pub fn validate_outbound_control(payload: &[u8]) -> Result<(), DemuxError> {
    if payload.len() >= JSON_DEMUX_MAX_LEN {
        return Err(DemuxError::TooLong { len: payload.len() });
    }
    if payload.first() != Some(&b'{') {
        return Err(DemuxError::BadStart);
    }
    if payload.contains(&0) {
        return Err(DemuxError::ContainsNul);
    }
    Ok(())
}

pub fn is_valid_outbound_control(payload: &[u8]) -> bool {
    validate_outbound_control(payload).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_json_is_control() {
        let p = br#"{"type":"welcome","pv":3,"min":1}"#;
        assert_eq!(classify(p), Channel::Control);
        validate_outbound_control(p).unwrap();
    }

    #[test]
    fn json_at_32768_is_video() {
        let mut p = vec![b'{'; JSON_DEMUX_MAX_LEN];
        p[1] = b'}';
        assert_eq!(classify(&p), Channel::Video);
        assert!(matches!(
            validate_outbound_control(&p),
            Err(DemuxError::TooLong {
                len: JSON_DEMUX_MAX_LEN
            })
        ));
    }

    #[test]
    fn json_just_under_limit_is_control() {
        let mut p = vec![b'{'; JSON_DEMUX_MAX_LEN - 1];
        let last = p.len() - 1;
        p[last] = b'}';
        assert_eq!(classify(&p), Channel::Control);
    }

    #[test]
    fn video_starting_with_brace_is_video() {
        // Telemetry prefix + Annex B start code (contains NULs).
        let mut p = br#"{"cap":1,"snd":2}"#.to_vec();
        p.extend_from_slice(&[0, 0, 0, 1, 0x65, 0xaa]);
        assert_eq!(p.first(), Some(&b'{'));
        assert_eq!(classify(&p), Channel::Video);
    }

    #[test]
    fn annex_b_without_brace_is_video() {
        let p = [0, 0, 0, 1, 0x65, 0x88];
        assert_eq!(classify(&p), Channel::Video);
    }

    #[test]
    fn empty_is_video() {
        assert_eq!(classify(&[]), Channel::Video);
        assert!(matches!(
            validate_outbound_control(&[]),
            Err(DemuxError::BadStart)
        ));
    }

    #[test]
    fn leading_non_brace_is_video() {
        let p = b"not-json";
        assert_eq!(classify(p), Channel::Video);
        assert!(matches!(
            validate_outbound_control(p),
            Err(DemuxError::BadStart)
        ));
    }

    #[test]
    fn nul_inside_json_is_video() {
        let p = b"{\"x\":\0}";
        assert_eq!(classify(p), Channel::Video);
        assert!(matches!(
            validate_outbound_control(p),
            Err(DemuxError::ContainsNul)
        ));
    }
}
