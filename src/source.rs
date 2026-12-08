use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bytes::Bytes;

use crate::config::EncoderKind;
use crate::encode::{Encoder, FfmpegEncoder, RawFrame, select_backend};
use crate::session::{SenderHealth, SessionHandler};
use crate::telemetry::{log_phone_stats, unix_millis, video_prefix};
use crate::transport::WriterHandle;
use crate::wire::{Hello, InputEvent};

pub fn test_pattern(width: u32, height: u32, frame_number: u64) -> RawFrame {
    let stride = width as usize * 4;
    let mut bgra = vec![0_u8; stride * height as usize];
    let bar = ((frame_number * 12) % (width as u64 + 240)) as i64 - 120;
    for y in 0..height as usize {
        for x in 0..width as usize {
            let offset = y * stride + x * 4;
            let checker = ((x / 96) + (y / 96)) & 1;
            let distance = (x as i64 - bar).unsigned_abs();
            let (b, g, r) = if distance < 72 {
                (32, 96, 245)
            } else if checker == 0 {
                (38, 35, 32)
            } else {
                (58, 54, 49)
            };
            bgra[offset..offset + 4].copy_from_slice(&[b, g, r, 255]);
        }
    }
    RawFrame {
        width,
        height,
        stride,
        bgra,
        captured_ms: unix_millis(),
    }
}

pub struct TestPatternHandler {
    writer: Arc<Mutex<Option<WriterHandle>>>,
    idr_requested: Arc<AtomicU64>,
    idr_sent: Arc<AtomicU64>,
    keyframe_sent: Arc<AtomicBool>,
    drops: Arc<AtomicU64>,
    worker: Option<PatternWorker>,
    pending_writer: Option<WriterHandle>,
    dimensions: Option<(u32, u32)>,
    encoder: EncoderKind,
    fps: u32,
    bitrate: usize,
    unknown: HashSet<String>,
}

impl TestPatternHandler {
    pub fn new(encoder: EncoderKind, fps: u32, bitrate: usize) -> Self {
        Self {
            writer: Arc::new(Mutex::new(None)),
            idr_requested: Arc::new(AtomicU64::new(1)),
            idr_sent: Arc::new(AtomicU64::new(0)),
            keyframe_sent: Arc::new(AtomicBool::new(false)),
            drops: Arc::new(AtomicU64::new(0)),
            worker: None,
            pending_writer: None,
            dimensions: None,
            encoder,
            fps,
            bitrate,
            unknown: HashSet::new(),
        }
    }

    fn ensure_worker(&mut self, hello: &Hello) {
        let dimensions = (hello.pixels_wide & !1, hello.pixels_high & !1);
        if self.dimensions == Some(dimensions) && self.worker.is_some() {
            return;
        }
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
        self.dimensions = Some(dimensions);
        self.worker = Some(PatternWorker::spawn(
            dimensions,
            self.encoder,
            self.fps,
            self.bitrate,
            Arc::clone(&self.writer),
            Arc::clone(&self.idr_requested),
            Arc::clone(&self.idr_sent),
            Arc::clone(&self.keyframe_sent),
            Arc::clone(&self.drops),
        ));
    }
}

impl Drop for TestPatternHandler {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop();
        }
    }
}

impl SessionHandler for TestPatternHandler {
    fn on_writer(&mut self, writer: Option<WriterHandle>) {
        self.pending_writer = writer;
        *self.writer.lock().expect("writer mutex") = None;
        self.idr_requested.fetch_add(1, Ordering::AcqRel);
    }

    fn on_need_keyframe(&mut self) {
        self.idr_requested.fetch_add(1, Ordering::AcqRel);
        if let Some(writer) = self.writer.lock().expect("writer mutex").as_ref() {
            writer.clear_video();
        }
    }

    fn on_peer_hello(&mut self, _hello: &Hello, _settled: bool) {
        *self.writer.lock().expect("writer mutex") = self.pending_writer.clone();
    }

    fn take_keyframe_sent(&self) -> bool {
        self.keyframe_sent.swap(false, Ordering::AcqRel)
    }

    fn on_hello(&mut self, hello: &Hello) {
        *self.writer.lock().expect("writer mutex") = self.pending_writer.clone();
        self.ensure_worker(hello);
    }

    fn on_rebuild(&mut self, hello: &Hello) {
        *self.writer.lock().expect("writer mutex") = self.pending_writer.clone();
        self.ensure_worker(hello);
    }

    fn on_sleeping(&mut self) {}

    fn on_waking(&mut self, hello: &Hello) {
        *self.writer.lock().expect("writer mutex") = self.pending_writer.clone();
        self.ensure_worker(hello);
    }

    fn on_input(&mut self, _event: InputEvent) {}

    fn on_stats(&mut self, value: &serde_json::Value) {
        log_phone_stats(value);
    }

    fn on_unknown(&mut self, type_name: &str) {
        let key = crate::session::bounded_unknown_key(type_name);
        if self.unknown.len() < crate::session::MAX_UNKNOWN_TYPES
            && self.unknown.insert(key.clone())
        {
            tracing::debug!(
                message_type = %key,
                "ignoring unknown receiver message"
            );
        }
    }

    fn sender_health(&self) -> SenderHealth {
        let writer = self.writer.lock().expect("writer mutex").clone();
        let stats = writer.as_ref().map(WriterHandle::stats).unwrap_or_default();
        SenderHealth {
            enc_drops: self.drops.load(Ordering::Relaxed),
            net_drops: stats.video_drops,
            pending: stats.pending_bytes as u64,
            cap_fps: self.fps,
            ..SenderHealth::default()
        }
    }
}

struct PatternWorker {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl PatternWorker {
    #[allow(clippy::too_many_arguments)]
    fn spawn(
        dimensions: (u32, u32),
        requested: EncoderKind,
        fps: u32,
        bitrate: usize,
        writer: Arc<Mutex<Option<WriterHandle>>>,
        idr_requested: Arc<AtomicU64>,
        idr_sent: Arc<AtomicU64>,
        keyframe_sent: Arc<AtomicBool>,
        drops: Arc<AtomicU64>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let join = std::thread::Builder::new()
            .name("od-test-pattern".into())
            .spawn(move || {
                let backend = match select_backend(requested) {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::error!(%error, "no test-pattern encoder available");
                        return;
                    }
                };
                let mut encoder =
                    match FfmpegEncoder::new(backend, dimensions.0, dimensions.1, fps, bitrate) {
                        Ok(value) => value,
                        Err(error) => {
                            tracing::error!(%error, "opening test-pattern encoder failed");
                            return;
                        }
                    };
                let interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
                let mut number = 0;
                while !thread_stop.load(Ordering::Acquire) {
                    let started = Instant::now();
                    let frame = test_pattern(dimensions.0, dimensions.1, number);
                    number += 1;
                    let requested_epoch = idr_requested.load(Ordering::Acquire);
                    let force = requested_epoch != idr_sent.load(Ordering::Acquire);
                    let Some(writer) = writer.lock().expect("writer mutex").clone() else {
                        std::thread::sleep(interval.saturating_sub(started.elapsed()));
                        continue;
                    };
                    if !writer.can_accept_video(2_000_000) {
                        drops.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(interval.saturating_sub(started.elapsed()));
                        continue;
                    }
                    match encoder.encode(&frame, force) {
                        Ok(units) => {
                            let mut awaiting_idr = force;
                            for unit in units {
                                if awaiting_idr && !unit.keyframe {
                                    continue;
                                }
                                let mut payload = video_prefix(unit.captured_ms, unix_millis());
                                payload.extend_from_slice(&unit.bytes);
                                let payload = Bytes::from(payload);
                                if unit.keyframe {
                                    idr_sent.store(requested_epoch, Ordering::Release);
                                    keyframe_sent.store(true, Ordering::Release);
                                    awaiting_idr = false;
                                }
                                if writer.submit_video(payload).is_err() {
                                    drops.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                        Err(error) => tracing::error!(%error, "test-pattern encode failed"),
                    }
                    std::thread::sleep(interval.saturating_sub(started.elapsed()));
                }
            })
            .expect("spawning test-pattern thread");
        Self {
            stop,
            join: Some(join),
        }
    }

    fn stop(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_pattern;

    #[test]
    fn creates_tightly_packed_bgra() {
        let frame = test_pattern(64, 32, 2);
        assert_eq!(frame.stride, 256);
        assert_eq!(frame.bgra.len(), 64 * 32 * 4);
        assert!(
            frame
                .bgra
                .as_chunks::<4>()
                .0
                .iter()
                .all(|pixel| pixel[3] == 255)
        );
    }
}
