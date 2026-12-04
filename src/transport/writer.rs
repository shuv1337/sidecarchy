//! Sole outbound socket writer.
//!
//! Every control and video producer submits a *complete payload*. This task
//! frames and serializes without interleaving length prefixes, prefers
//! control over video, and keeps at most the latest video frame. Pending-byte
//! and drop counters feed encoder backpressure (plan M1 / risk: concurrent
//! writes).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use thiserror::Error;
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;

use crate::wire::{DemuxError, encode_frame, validate_outbound_control};

#[derive(Debug, Error)]
pub enum SubmitError {
    #[error("writer closed")]
    Closed,
    #[error("control queue full")]
    Full,
    #[error(transparent)]
    Demux(#[from] DemuxError),
}

#[derive(Debug, Clone, Default)]
pub struct WriterStats {
    /// Bytes queued in the control channel, the video slot, and the in-flight write.
    pub pending_bytes: usize,
    /// 0 or 1: latest-frame video slot occupancy.
    pub queued_video: usize,
    /// Control frames waiting to be written.
    pub queued_control: usize,
    /// Video frames replaced in the slot before they hit the socket.
    pub video_drops: u64,
}

struct Inner {
    control_tx: mpsc::Sender<Bytes>,
    video: Mutex<Option<Bytes>>,
    notify: Notify,
    closed: AtomicBool,
    video_drops: AtomicU64,
    queued_control: AtomicU64,
    queued_control_bytes: AtomicU64,
    in_flight: AtomicU64,
    video_in_flight: AtomicBool,
}

#[derive(Clone)]
pub struct WriterHandle {
    inner: Arc<Inner>,
}

impl WriterHandle {
    pub fn stats(&self) -> WriterStats {
        let video = self.inner.video.lock().expect("video slot mutex");
        let video_bytes = video.as_ref().map(|b| b.len()).unwrap_or(0);
        let queued_video = usize::from(video.is_some());
        let queued_control = self.inner.queued_control.load(Ordering::Relaxed) as usize;
        let pending_bytes = self.inner.queued_control_bytes.load(Ordering::Relaxed) as usize
            + video_bytes
            + self.inner.in_flight.load(Ordering::Relaxed) as usize;
        WriterStats {
            pending_bytes,
            queued_video,
            queued_control,
            video_drops: self.inner.video_drops.load(Ordering::Relaxed),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Relaxed) || self.inner.control_tx.is_closed()
    }

    /// True when another video frame can be accepted without replacing work.
    pub fn can_accept_video(&self, max_pending_bytes: usize) -> bool {
        if self.is_closed() || self.inner.video_in_flight.load(Ordering::Acquire) {
            return false;
        }
        let stats = self.stats();
        stats.queued_video == 0 && stats.pending_bytes < max_pending_bytes
    }

    /// Drop a video frame waiting in the latest-frame slot. Used when the peer
    /// requests an IDR so no queued inter-frame packet can overtake it.
    pub fn clear_video(&self) {
        self.inner.video.lock().expect("video slot mutex").take();
    }

    /// Submit a JSON control payload. Validates the pv-3 demux heuristic.
    pub fn submit_control(&self, payload: impl Into<Bytes>) -> Result<(), SubmitError> {
        if self.is_closed() {
            return Err(SubmitError::Closed);
        }
        let payload = payload.into();
        validate_outbound_control(&payload)?;
        let n = payload.len() as u64;
        let permit = self.inner.control_tx.try_reserve().map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => SubmitError::Full,
            mpsc::error::TrySendError::Closed(_) => SubmitError::Closed,
        })?;
        self.inner
            .queued_control_bytes
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used + n <= 512 * 1024).then_some(used + n)
            })
            .map_err(|_| SubmitError::Full)?;
        self.inner.queued_control.fetch_add(1, Ordering::Relaxed);
        permit.send(payload);
        self.inner.notify.notify_one();
        Ok(())
    }

    /// Submit one access-unit video payload. Replaces any queued frame
    /// (latest wins) and counts the replacement as a video drop.
    pub fn submit_video(&self, payload: impl Into<Bytes>) -> Result<(), SubmitError> {
        if self.is_closed() {
            return Err(SubmitError::Closed);
        }
        let payload = payload.into();
        {
            let mut slot = self.inner.video.lock().expect("video slot mutex");
            if slot.replace(payload).is_some() {
                self.inner.video_drops.fetch_add(1, Ordering::Relaxed);
            }
        }
        self.inner.notify.notify_one();
        Ok(())
    }

    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Relaxed);
        self.inner.notify.notify_one();
    }
}

/// Spawn the sole writer task. `max_pending_bytes` is recorded on the handle
/// for callers; the writer itself always keeps at most one video frame.
pub fn spawn_writer<W>(
    mut sink: W,
    _max_pending_bytes: usize,
) -> (WriterHandle, JoinHandle<Result<(), std::io::Error>>)
where
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (control_tx, mut control_rx) = mpsc::channel(64);
    let inner = Arc::new(Inner {
        control_tx,
        video: Mutex::new(None),
        notify: Notify::new(),
        closed: AtomicBool::new(false),
        video_drops: AtomicU64::new(0),
        queued_control: AtomicU64::new(0),
        queued_control_bytes: AtomicU64::new(0),
        in_flight: AtomicU64::new(0),
        video_in_flight: AtomicBool::new(false),
    });
    let handle = WriterHandle {
        inner: Arc::clone(&inner),
    };

    let task = tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;

        async fn write_payload<W: AsyncWrite + Unpin>(
            sink: &mut W,
            payload: Bytes,
            in_flight: &AtomicU64,
            video_in_flight: Option<&AtomicBool>,
        ) -> std::io::Result<()> {
            let framed = encode_frame(&payload);
            in_flight.store(framed.len() as u64, Ordering::Relaxed);
            if let Some(flag) = video_in_flight {
                flag.store(true, Ordering::Release);
            }
            let result = sink.write_all(&framed).await;
            if let Some(flag) = video_in_flight {
                flag.store(false, Ordering::Release);
            }
            in_flight.store(0, Ordering::Relaxed);
            result
        }

        loop {
            let control_empty = control_rx.is_empty();
            if inner.closed.load(Ordering::Relaxed) && control_empty {
                let empty = inner.video.lock().expect("video slot mutex").is_none();
                if empty {
                    break;
                }
            }

            // Flush one bounded batch even if producers continuously refill it.
            let batch = control_rx.len();
            for _ in 0..batch {
                let payload = control_rx.try_recv().expect("sole control consumer");
                let n = payload.len() as u64;
                inner.queued_control.fetch_sub(1, Ordering::Relaxed);
                inner.queued_control_bytes.fetch_sub(n, Ordering::Relaxed);
                write_payload(&mut sink, payload, &inner.in_flight, None).await?;
            }
            if batch > 0 {
                sink.flush().await?;
            }

            let video = inner.video.lock().expect("video slot mutex").take();
            if let Some(payload) = video {
                write_payload(
                    &mut sink,
                    payload,
                    &inner.in_flight,
                    Some(&inner.video_in_flight),
                )
                .await?;
                sink.flush().await?;
                continue;
            }

            if inner.closed.load(Ordering::Relaxed) {
                continue;
            }

            inner.notify.notified().await;
        }
        sink.flush().await?;
        inner.closed.store(true, Ordering::Relaxed);
        Ok(())
    });

    (handle, task)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Channel, FrameDecoder, LengthLimits, classify};
    use tokio::io::duplex;

    fn json(s: &str) -> Bytes {
        Bytes::from(s.as_bytes().to_vec())
    }

    #[tokio::test]
    async fn rejects_both_control_limits() {
        for (payload, count) in [(json("{}"), 64), (json(&format!("{{{:16382}}}", "")), 32)] {
            let (sink, _) = duplex(1);
            let (w, task) = spawn_writer(sink, 0);
            for _ in 0..count {
                w.submit_control(payload.clone()).unwrap();
            }
            assert!(matches!(w.submit_control(payload), Err(SubmitError::Full)));
            assert_eq!(w.stats().queued_control, count);
            task.abort();
        }
    }

    #[tokio::test]
    async fn idle_control_and_video_are_flushed_before_close() {
        use tokio::io::{AsyncReadExt, BufWriter};
        let (sink, mut peer) = duplex(128);
        let (w, task) = spawn_writer(BufWriter::new(sink), 0);
        for control in [true, false] {
            if control {
                w.submit_control(json("{}")).unwrap();
            } else {
                w.submit_video(json("au")).unwrap();
            }
            let mut frame = [0; 6];
            tokio::time::timeout(
                std::time::Duration::from_secs(1),
                peer.read_exact(&mut frame),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(&frame[4..], if control { b"{}" } else { b"au" });
        }
        w.close();
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn control_is_valid_json_and_serialized_intact() {
        let (client, mut server) = duplex(1 << 16);
        let (w, task) = spawn_writer(client, 2_000_000);
        w.submit_control(json(r#"{"type":"welcome","pv":3,"min":1}"#))
            .unwrap();
        w.close();
        task.await.unwrap().unwrap();

        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut server, &mut buf)
            .await
            .unwrap();
        let mut dec = FrameDecoder::new(LengthLimits::sender_to_receiver());
        dec.push(&buf);
        let frames = dec.drain().unwrap();
        assert_eq!(frames.len(), 1);
        assert_eq!(classify(&frames[0]), Channel::Control);
    }

    #[tokio::test]
    async fn rejects_control_that_fails_demux() {
        let (client, _server) = duplex(64);
        let (w, _task) = spawn_writer(client, 2_000_000);
        assert!(w.submit_control(Bytes::from_static(&[0, 0, 0, 1])).is_err());
    }

    #[tokio::test]
    async fn latest_video_wins_and_counts_drops() {
        let (client, mut server) = duplex(1 << 20);
        let (w, task) = spawn_writer(client, 2_000_000);
        // Queue several video frames faster than the writer can send.
        for i in 0..8u8 {
            let mut payload = vec![0, 0, 0, 1, 0x65, i];
            payload.extend(std::iter::repeat_n(i, 1024));
            w.submit_video(Bytes::from(payload)).unwrap();
        }
        w.submit_control(json(r#"{"type":"pong","t":1,"mt":2}"#))
            .unwrap();
        // Give the writer a moment, then close so it drains.
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        w.close();
        task.await.unwrap().unwrap();
        assert!(w.stats().video_drops >= 1);

        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut server, &mut buf)
            .await
            .unwrap();
        let mut dec = FrameDecoder::new(LengthLimits::sender_to_receiver());
        dec.push(&buf);
        let frames = dec.drain().unwrap();
        assert!(!frames.is_empty());
        // Every frame must be a well-formed length-delimited payload.
        for f in &frames {
            assert!(!f.is_empty());
        }
        // Control must appear and classify as control.
        assert!(frames.iter().any(|f| classify(f) == Channel::Control));
    }

    #[tokio::test]
    async fn concurrent_control_and_video_do_not_interleave() {
        let (client, mut server) = duplex(1 << 20);
        let (w, task) = spawn_writer(client, 2_000_000);
        let w_v = w.clone();
        let w_c = w.clone();
        let video = tokio::spawn(async move {
            for i in 0..50u8 {
                let mut p = vec![0, 0, 0, 1, 0x41, i];
                p.extend_from_slice(&[i; 256]);
                w_v.submit_video(Bytes::from(p)).unwrap();
            }
        });
        let control = tokio::spawn(async move {
            for i in 0..50 {
                let s = format!(r#"{{"type":"ping","drops":{i}}}"#);
                w_c.submit_control(json(&s)).unwrap();
            }
        });
        video.await.unwrap();
        control.await.unwrap();
        w.close();
        task.await.unwrap().unwrap();

        let mut buf = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut server, &mut buf)
            .await
            .unwrap();
        let mut dec = FrameDecoder::new(LengthLimits::sender_to_receiver());
        dec.push(&buf);
        let frames = dec.drain().unwrap();
        let controls = frames
            .iter()
            .filter(|f| classify(f) == Channel::Control)
            .count();
        assert_eq!(controls, 50, "no control frame lost or corrupted");
    }
}
