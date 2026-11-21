//! Pure OpenDisplay pv-3 wire types: framing, demux, messages, Annex B.
//!
//! Isolated so a typed `pv` 4 header can replace [`classify`] without touching
//! session or transport code (PROTOCOL.md §4 / plan D12).

pub mod annexb;
pub mod demux;
pub mod frame;
pub mod msg;

pub use annexb::{
    AnnexBError, AnnexBNormalizer, NAL_AUD, NAL_FILLER, NAL_IDR, NAL_PPS, NAL_SEI, NAL_SLICE,
    NAL_SPS, Nalu, START_CODE, TelemetryPrefix, nal_unit_type, picture_count, split_nalus,
    strip_telemetry, walk_nal_types,
};
pub use demux::{
    Channel, DemuxError, JSON_DEMUX_MAX_LEN, classify, is_valid_outbound_control,
    validate_outbound_control,
};
pub use frame::{
    FrameDecoder, FrameError, FrameReader, LengthLimits, MAX_RECEIVER_TO_SENDER_PAYLOAD,
    MAX_SENDER_TO_RECEIVER_PAYLOAD, MIN_PAYLOAD, encode_frame, read_frame, write_frame,
};
pub use msg::{
    ASSUMED_WHEN_ABSENT, Cursor, CursorImg, Hello, Inbound, InputEvent, MIN_SUPPORTED_PEER,
    Outbound, PROTOCOL_VERSION, Pencil, PencilPhase, PingHealth, Pong, Proximity, Scroll, Touch,
    TouchPhase, UpdateRequired, Welcome, encode_control, parse_inbound,
};
