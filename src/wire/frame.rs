//! Length-prefixed frames: `[u32 BE payload length][payload]`.
//!
//! TCP has no message boundaries; readers MUST reassemble. A frame MAY arrive
//! split across many reads or packed with others in one read (PROTOCOL.md §3).

use bytes::{Buf, Bytes, BytesMut};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Receiver→sender payload MUST be `1..=2^20-1` bytes.
pub const MAX_RECEIVER_TO_SENDER_PAYLOAD: u32 = (1 << 20) - 1;
/// Practical cap for sender→receiver (video keyframes of a large panel).
pub const MAX_SENDER_TO_RECEIVER_PAYLOAD: u32 = 16 << 20;
pub const MIN_PAYLOAD: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LengthLimits {
    pub min: u32,
    pub max: u32,
}

impl LengthLimits {
    /// Inbound from the receiver (control only).
    pub const fn receiver_to_sender() -> Self {
        Self {
            min: MIN_PAYLOAD,
            max: MAX_RECEIVER_TO_SENDER_PAYLOAD,
        }
    }

    /// Inbound from the sender (video + control). Used by the fake receiver.
    pub const fn sender_to_receiver() -> Self {
        Self {
            min: MIN_PAYLOAD,
            max: MAX_SENDER_TO_RECEIVER_PAYLOAD,
        }
    }

    pub fn check(self, len: u32) -> Result<(), FrameError> {
        if len < self.min || len > self.max {
            Err(FrameError::InvalidLength {
                len,
                min: self.min,
                max: self.max,
            })
        } else {
            Ok(())
        }
    }
}

#[derive(Debug, Error)]
pub enum FrameError {
    #[error("payload length {len} outside {min}..={max}")]
    InvalidLength { len: u32, min: u32, max: u32 },
    #[error("connection closed mid-frame")]
    Closed,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl FrameError {
    pub fn is_closed(&self) -> bool {
        match self {
            Self::Closed => true,
            Self::Io(e) => {
                e.kind() == std::io::ErrorKind::UnexpectedEof
                    || e.kind() == std::io::ErrorKind::ConnectionReset
                    || e.kind() == std::io::ErrorKind::BrokenPipe
            }
            Self::InvalidLength { .. } => false,
        }
    }
}

/// Encode one frame. Length counts the payload only.
pub fn encode_frame(payload: &[u8]) -> Vec<u8> {
    let len = payload.len() as u32;
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    payload: &[u8],
) -> Result<(), FrameError> {
    writer.write_all(&encode_frame(payload)).await?;
    Ok(())
}

/// Read exactly one frame, handling split socket reads via `read_exact`.
pub async fn read_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
    limits: LengthLimits,
) -> Result<Bytes, FrameError> {
    let mut header = [0u8; 4];
    match reader.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(FrameError::Closed);
        }
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_be_bytes(header);
    limits.check(len)?;
    let mut buf = vec![0u8; len as usize];
    match reader.read_exact(&mut buf).await {
        Ok(_) => Ok(Bytes::from(buf)),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(FrameError::Closed),
        Err(e) => Err(e.into()),
    }
}

/// Cancellation-safe frame reader.
///
/// `read_frame` keeps header/body progress in locals, so dropping its future
/// mid-frame (e.g. when another `select!` branch wins) loses consumed bytes
/// and desynchronises the stream. `FrameReader` keeps partial data in its own
/// buffer, so `next` may be dropped and called again at any point.
#[derive(Debug)]
pub struct FrameReader<R> {
    reader: R,
    decoder: FrameDecoder,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(reader: R, limits: LengthLimits) -> Self {
        Self {
            reader,
            decoder: FrameDecoder::new(limits),
        }
    }

    /// Read the next frame. Cancel-safe: `read_buf` either appends bytes to
    /// the internal buffer or does nothing.
    pub async fn next(&mut self) -> Result<Bytes, FrameError> {
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                return Ok(frame);
            }
            if self.reader.read_buf(&mut self.decoder.buf).await? == 0 {
                return Err(FrameError::Closed);
            }
        }
    }
}

/// Incremental decoder for tests and for draining a byte buffer.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: BytesMut,
    limits: Option<LengthLimits>,
}

impl FrameDecoder {
    pub fn new(limits: LengthLimits) -> Self {
        Self {
            buf: BytesMut::new(),
            limits: Some(limits),
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// Pop the next complete frame, or `Ok(None)` if more bytes are needed.
    pub fn next_frame(&mut self) -> Result<Option<Bytes>, FrameError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]);
        if let Some(limits) = self.limits {
            limits.check(len)?;
        } else if len < MIN_PAYLOAD {
            return Err(FrameError::InvalidLength {
                len,
                min: MIN_PAYLOAD,
                max: u32::MAX,
            });
        }
        let need = 4 + len as usize;
        if self.buf.len() < need {
            return Ok(None);
        }
        self.buf.advance(4);
        Ok(Some(self.buf.split_to(len as usize).freeze()))
    }

    /// Drain every complete frame currently buffered.
    pub fn drain(&mut self) -> Result<Vec<Bytes>, FrameError> {
        let mut out = Vec::new();
        while let Some(frame) = self.next_frame()? {
            out.push(frame);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn hello_payload() -> Vec<u8> {
        br#"{"type":"hello","pixelsWide":2732,"pixelsHigh":2048,"scale":2}"#.to_vec()
    }

    #[test]
    fn encode_roundtrip_one_frame() {
        let payload = hello_payload();
        let wire = encode_frame(&payload);
        assert_eq!(&wire[..4], &(payload.len() as u32).to_be_bytes());
        let mut dec = FrameDecoder::new(LengthLimits::receiver_to_sender());
        dec.push(&wire);
        let got = dec.next_frame().unwrap().unwrap();
        assert_eq!(&got[..], payload);
        assert!(dec.next_frame().unwrap().is_none());
    }

    #[test]
    fn split_reads_one_byte_at_a_time() {
        let payload = hello_payload();
        let wire = encode_frame(&payload);
        let mut dec = FrameDecoder::new(LengthLimits::receiver_to_sender());
        for (i, b) in wire.iter().enumerate() {
            dec.push(&[*b]);
            if i + 1 < wire.len() {
                assert!(dec.next_frame().unwrap().is_none());
            }
        }
        assert_eq!(&dec.next_frame().unwrap().unwrap()[..], payload);
    }

    #[test]
    fn coalesced_reads_two_frames() {
        let a = b"{\"type\":\"ping\",\"t\":1}".as_slice();
        let b = b"{\"type\":\"kf\"}".as_slice();
        let mut blob = encode_frame(a);
        blob.extend_from_slice(&encode_frame(b));
        let mut dec = FrameDecoder::new(LengthLimits::receiver_to_sender());
        dec.push(&blob);
        let frames = dec.drain().unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(&frames[0][..], a);
        assert_eq!(&frames[1][..], b);
    }

    #[test]
    fn zero_length_is_protocol_error() {
        let mut dec = FrameDecoder::new(LengthLimits::receiver_to_sender());
        dec.push(&[0, 0, 0, 0]);
        assert!(matches!(
            dec.next_frame(),
            Err(FrameError::InvalidLength { len: 0, .. })
        ));
    }

    #[test]
    fn oversized_receiver_length_is_protocol_error() {
        let mut dec = FrameDecoder::new(LengthLimits::receiver_to_sender());
        dec.push(&(1u32 << 20).to_be_bytes());
        assert!(matches!(
            dec.next_frame(),
            Err(FrameError::InvalidLength { len, .. }) if len == 1 << 20
        ));
    }

    #[tokio::test]
    async fn async_read_write_split_across_duplex() {
        let (mut a, mut b) = duplex(64);
        let payload = hello_payload();
        let wire = encode_frame(&payload);
        tokio::spawn(async move {
            // Write in tiny chunks to force split reads.
            for chunk in wire.chunks(3) {
                tokio::io::AsyncWriteExt::write_all(&mut a, chunk)
                    .await
                    .unwrap();
            }
        });
        let got = read_frame(&mut b, LengthLimits::receiver_to_sender())
            .await
            .unwrap();
        assert_eq!(&got[..], payload);
    }

    #[tokio::test]
    async fn frame_reader_survives_cancellation_mid_frame() {
        let (mut a, b) = duplex(64);
        let payload = hello_payload();
        let wire = encode_frame(&payload);
        let mut reader = FrameReader::new(b, LengthLimits::receiver_to_sender());
        // Header only, then cancel the pending read.
        tokio::io::AsyncWriteExt::write_all(&mut a, &wire[..4])
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), reader.next())
                .await
                .is_err()
        );
        tokio::io::AsyncWriteExt::write_all(&mut a, &wire[4..])
            .await
            .unwrap();
        assert_eq!(&reader.next().await.unwrap()[..], payload);
        drop(a);
        assert!(reader.next().await.unwrap_err().is_closed());
    }
}
