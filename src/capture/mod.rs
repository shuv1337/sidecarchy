//! Direct Wayland capture of a single output (PLAN D2/M3).
//!
//! No portal, no PipeWire, no share picker: the daemon captures the headless
//! output it created, by name, using `ext-image-copy-capture-v1` where the
//! compositor offers it and `wlr-screencopy-v1` otherwise.
//!
//! The public shape is deliberately small:
//!
//! * [`CaptureConfig`] says what to capture and how fast.
//! * [`start`] picks a backend and returns a [`CaptureSession`].
//! * [`CaptureSession::frames`] is a `watch` channel, which gives
//!   latest-frame-wins delivery *and* the retained-frame requirement from the
//!   plan in one primitive: a reconnect or `kf` can always re-encode
//!   [`CaptureSession::latest`] even when the desktop has been static for
//!   minutes and capture is emitting nothing.
//!
//! Frames are reference-counted, so retaining one costs nothing beyond the
//! allocation that already happened.

pub mod dmabuf;
pub mod screencopy;
pub mod shm;
pub mod wayland;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use tokio::sync::watch;

use crate::compositor::Transform;

/// Pixel layouts the capture backends can hand out. All are 32-bit; the names
/// follow `wl_shm` (byte order little-endian, so `Xrgb8888` is B,G,R,X in
/// memory).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Xrgb8888,
    Argb8888,
    Xbgr8888,
    Abgr8888,
}

impl PixelFormat {
    pub fn bytes_per_pixel(self) -> u32 {
        4
    }

    /// Byte offsets of (red, green, blue) within each 4-byte pixel.
    pub fn rgb_offsets(self) -> (usize, usize, usize) {
        match self {
            // Little-endian XRGB/ARGB: memory order is B, G, R, A.
            PixelFormat::Xrgb8888 | PixelFormat::Argb8888 => (2, 1, 0),
            // Little-endian XBGR/ABGR: memory order is R, G, B, A.
            PixelFormat::Xbgr8888 | PixelFormat::Abgr8888 => (0, 1, 2),
        }
    }

    /// True when the fourth channel carries meaningful alpha.
    pub fn has_alpha(self) -> bool {
        matches!(self, PixelFormat::Argb8888 | PixelFormat::Abgr8888)
    }

    /// Map from the `wl_shm` enum. Returns `None` for formats we cannot use.
    pub fn from_wl(format: wayland_client::protocol::wl_shm::Format) -> Option<Self> {
        use wayland_client::protocol::wl_shm::Format;
        match format {
            Format::Xrgb8888 => Some(PixelFormat::Xrgb8888),
            Format::Argb8888 => Some(PixelFormat::Argb8888),
            Format::Xbgr8888 => Some(PixelFormat::Xbgr8888),
            Format::Abgr8888 => Some(PixelFormat::Abgr8888),
            _ => None,
        }
    }
}

/// One captured frame, still in the compositor's pixel layout.
///
/// `data` is exactly `stride * height` bytes. Encoders convert from here; the
/// PNG dumper reads it directly.
#[derive(Debug)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
    pub transform: Transform,
    pub data: Vec<u8>,
    /// Monotonic instant the copy completed. Used for pacing and telemetry,
    /// never as a wire timestamp.
    pub captured_at: Instant,
    /// Monotonically increasing counter since the session started.
    pub sequence: u64,
}

impl RawFrame {
    /// Bytes in one row that actually hold pixels (stride may be larger).
    pub fn row_bytes(&self) -> usize {
        (self.width * self.format.bytes_per_pixel()) as usize
    }

    /// One row of pixels, padding excluded.
    pub fn row(&self, y: u32) -> &[u8] {
        let start = y as usize * self.stride as usize;
        &self.data[start..start + self.row_bytes()]
    }

    /// `(r, g, b)` at a pixel, for tests and the PNG dumper.
    pub fn pixel(&self, x: u32, y: u32) -> (u8, u8, u8) {
        let (ro, go, bo) = self.format.rgb_offsets();
        let base = y as usize * self.stride as usize + x as usize * 4;
        (
            self.data[base + ro],
            self.data[base + go],
            self.data[base + bo],
        )
    }
}

/// Which protocol to capture with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    /// Try `ext-image-copy-capture-v1`, fall back to `wlr-screencopy-v1`.
    #[default]
    Auto,
    ExtImageCopy,
    WlrScreencopy,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Auto => "auto",
            Backend::ExtImageCopy => "ext-image-copy-capture-v1",
            Backend::WlrScreencopy => "wlr-screencopy-v1",
        }
    }
}

/// What to capture.
#[derive(Clone, Debug)]
pub struct CaptureConfig {
    /// `wl_output` name, which on Hyprland equals the monitor name.
    pub output: String,
    /// Draw the cursor into the frames (PLAN D7, v1 default).
    pub show_cursor: bool,
    /// Upper bound on delivered frames per second. `0` means uncapped.
    pub max_fps: u32,
    pub backend: Backend,
}

impl CaptureConfig {
    /// Defaults from the plan: cursor embedded, 30 fps until the M3 benchmark
    /// justifies 60 (unresolved question 4).
    pub fn new(output: impl Into<String>) -> Self {
        Self {
            output: output.into(),
            show_cursor: true,
            max_fps: 30,
            backend: Backend::Auto,
        }
    }

    /// Minimum interval between delivered frames.
    pub fn frame_interval(&self) -> Option<Duration> {
        (self.max_fps > 0).then(|| Duration::from_secs_f64(1.0 / f64::from(self.max_fps)))
    }
}

/// Live capture. Dropping this stops the backend thread.
pub struct CaptureSession {
    frames: watch::Receiver<Option<Arc<RawFrame>>>,
    stop: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    backend: Backend,
}

impl CaptureSession {
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            frames: watch::channel(None).1,
            stop: Arc::new(AtomicBool::new(false)),
            join: None,
            backend: Backend::Auto,
        }
    }

    /// Subscribe to frames. Latest-wins: a slow consumer never stalls capture,
    /// it just misses intermediate frames, which is exactly the drop-before-
    /// encode policy the plan asks for.
    pub fn frames(&self) -> watch::Receiver<Option<Arc<RawFrame>>> {
        self.frames.clone()
    }

    /// The most recent complete frame, if any has arrived.
    ///
    /// This is the retained frame that makes `kf`/reconnect work on a static
    /// desktop, where a damage-driven capture emits nothing at all.
    pub fn latest(&self) -> Option<Arc<RawFrame>> {
        self.frames.borrow().clone()
    }

    /// Wait for a frame newer than the one already seen by `rx`.
    pub async fn next_frame(
        rx: &mut watch::Receiver<Option<Arc<RawFrame>>>,
    ) -> Option<Arc<RawFrame>> {
        loop {
            if rx.changed().await.is_err() {
                return None;
            }
            if let Some(frame) = rx.borrow_and_update().clone() {
                return Some(frame);
            }
        }
    }

    /// Wait up to `timeout` for the first frame. Useful for `--capture-dump`.
    pub async fn wait_for_first(&self, timeout: Duration) -> Result<Arc<RawFrame>> {
        if let Some(f) = self.latest() {
            return Ok(f);
        }
        let mut rx = self.frames();
        match tokio::time::timeout(timeout, Self::next_frame(&mut rx)).await {
            Ok(Some(f)) => Ok(f),
            Ok(None) => bail!("capture stopped before delivering a frame"),
            Err(_) => bail!("no frame captured within {timeout:?}"),
        }
    }

    /// Which protocol ended up being used.
    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// True while the backend thread is running.
    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Relaxed)
    }

    /// Stop the backend and wait for its thread.
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Everything a backend thread needs to publish its work.
pub(crate) struct CaptureSink {
    tx: watch::Sender<Option<Arc<RawFrame>>>,
    stop: Arc<AtomicBool>,
    sequence: u64,
    last_request: Option<Instant>,
    interval: Option<Duration>,
}

impl CaptureSink {
    pub(crate) fn should_stop(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.tx.is_closed()
    }

    /// Record when a capture request was submitted so pacing measures from
    /// request start rather than adding `interval` on top of capture latency.
    pub(crate) fn note_request(&mut self) {
        self.last_request = Some(Instant::now());
    }

    /// How long to wait before asking for the next frame, honouring `max_fps`.
    pub(crate) fn pacing_delay(&self) -> Option<Duration> {
        let interval = self.interval?;
        let last = self.last_request?;
        interval.checked_sub(last.elapsed())
    }

    /// Publish a frame, stamping the sequence number.
    pub(crate) fn publish(&mut self, mut frame: RawFrame) {
        self.sequence += 1;
        frame.sequence = self.sequence;
        // A send error only means every receiver is gone; the loop notices via
        // `should_stop` on its next pass.
        let _ = self.tx.send(Some(Arc::new(frame)));
    }
}

/// Start capturing `config.output`.
///
/// Backend selection happens on the capture thread because it needs the
/// Wayland registry; the returned session reports which one won.
pub fn start(config: CaptureConfig) -> Result<CaptureSession> {
    let (tx, rx) = watch::channel(None);
    let stop = Arc::new(AtomicBool::new(false));
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<Backend>>();

    let sink = CaptureSink {
        tx,
        stop: Arc::clone(&stop),
        sequence: 0,
        last_request: None,
        interval: config.frame_interval(),
    };

    let thread_stop = Arc::clone(&stop);
    let join = std::thread::Builder::new()
        .name("od-capture".into())
        .spawn(move || {
            let result = run_backend(config, sink, ready_tx);
            thread_stop.store(true, Ordering::Relaxed);
            if let Err(err) = result {
                tracing::error!(error = ?err, "capture thread exited with an error");
            }
        })
        .context("spawning the capture thread")?;

    // Wait for the backend to bind its globals, so `start` fails loudly when
    // the output does not exist rather than silently producing no frames.
    let backend = match ready_rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(backend)) => backend,
        Ok(Err(err)) => {
            stop.store(true, Ordering::Relaxed);
            let _ = join.join();
            return Err(err);
        }
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            let _ = join.join();
            bail!("capture backend did not start within 10s");
        }
    };

    Ok(CaptureSession {
        frames: rx,
        stop,
        join: Some(join),
        backend,
    })
}

fn run_backend(
    config: CaptureConfig,
    sink: CaptureSink,
    ready: std::sync::mpsc::Sender<Result<Backend>>,
) -> Result<()> {
    match config.backend {
        Backend::ExtImageCopy => wayland::run(config, sink, ready),
        Backend::WlrScreencopy => screencopy::run(config, sink, ready),
        Backend::Auto => {
            // Probe ext-image-copy first (PLAN D2). The probe is cheap: it only
            // checks the registry, so a compositor without the global costs one
            // roundtrip before the fallback.
            match wayland::globals_available() {
                Ok(true) => wayland::run(config, sink, ready),
                Ok(false) => {
                    tracing::info!(
                        "ext-image-copy-capture-v1 is not advertised; using wlr-screencopy-v1"
                    );
                    screencopy::run(config, sink, ready)
                }
                Err(err) => {
                    let _ = ready.send(Err(err));
                    Ok(())
                }
            }
        }
    }
}

/// Write a frame to a PNG file (`--capture-dump`).
///
/// Alpha is dropped: the desktop is opaque, and an RGB PNG is what a human
/// wants to look at when checking that capture works at all.
pub fn write_png(frame: &RawFrame, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let file =
        std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), frame.width, frame.height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().context("writing the PNG header")?;
    let mut stream = writer.stream_writer().context("opening the PNG stream")?;

    let (ro, go, bo) = frame.format.rgb_offsets();
    let mut row = vec![0u8; frame.width as usize * 3];
    for y in 0..frame.height {
        let src = frame.row(y);
        for x in 0..frame.width as usize {
            let p = &src[x * 4..x * 4 + 4];
            row[x * 3] = p[ro];
            row[x * 3 + 1] = p[go];
            row[x * 3 + 2] = p[bo];
        }
        std::io::Write::write_all(&mut stream, &row).context("writing PNG pixels")?;
    }
    std::io::Write::flush(&mut stream)?;
    stream.finish().context("finishing the PNG stream")?;
    Ok(())
}

/// A conversion step the benchmark should measure alongside capture.
///
/// The plan is explicit that `--capture-bench` must measure capture **plus the
/// production RGB→NV12 conversion**, not capture alone. `encode` implements
/// this so the benchmark exercises the real converter without `capture`
/// depending on `encode`.
pub trait FrameConverter {
    /// Convert one frame, discarding the result. Errors abort the benchmark.
    fn convert(&mut self, frame: &RawFrame) -> Result<()>;
    /// Name for the report, e.g. `"swscale bgra->nv12"`.
    fn describe(&self) -> String {
        "converter".to_string()
    }
}

/// Result of `--capture-bench`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BenchReport {
    pub backend: &'static str,
    pub converter: Option<String>,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub duration: Duration,
    /// Wall time from one delivered frame to the next.
    pub interframe_p50: Duration,
    pub interframe_p95: Duration,
    /// Time spent inside the converter, per frame.
    pub convert_p50: Duration,
    pub convert_p95: Duration,
    /// Bytes of raw frame data delivered per second.
    pub copy_bytes_per_sec: f64,
}

impl BenchReport {
    pub fn fps(&self) -> f64 {
        if self.duration.is_zero() {
            0.0
        } else {
            self.frames as f64 / self.duration.as_secs_f64()
        }
    }

    /// The per-frame budget left after conversion at the achieved rate.
    pub fn headroom(&self, target_fps: u32) -> Option<Duration> {
        let budget = Duration::from_secs_f64(1.0 / f64::from(target_fps.max(1)));
        budget.checked_sub(self.convert_p95)
    }

    /// One log line in the same shape as the rest of the telemetry.
    pub fn summary(&self) -> String {
        format!(
            "CAPTURE-BENCH backend={} size={}x{} frames={} fps={:.1} interframe_p50={:.2}ms \
             interframe_p95={:.2}ms convert={} convert_p50={:.2}ms convert_p95={:.2}ms \
             copy={:.0}MB/s",
            self.backend,
            self.width,
            self.height,
            self.frames,
            self.fps(),
            self.interframe_p50.as_secs_f64() * 1000.0,
            self.interframe_p95.as_secs_f64() * 1000.0,
            self.converter.as_deref().unwrap_or("none"),
            self.convert_p50.as_secs_f64() * 1000.0,
            self.convert_p95.as_secs_f64() * 1000.0,
            self.copy_bytes_per_sec / 1_000_000.0,
        )
    }
}

/// Run `--capture-bench` against a live session for `duration`.
///
/// The caller is expected to have animated content on the output; a static
/// desktop produces no damage and therefore no frames, which the report shows
/// honestly as a low frame count rather than a fabricated rate.
pub async fn bench(
    session: &CaptureSession,
    duration: Duration,
    mut converter: Option<Box<dyn FrameConverter>>,
) -> Result<BenchReport> {
    let mut rx = session.frames();
    // Do not count whatever was already retained.
    rx.borrow_and_update();

    let mut interframe = Vec::new();
    let mut convert = Vec::new();
    let mut bytes = 0u64;
    let mut last: Option<Instant> = None;
    let (mut width, mut height) = (0, 0);
    let started = Instant::now();

    while started.elapsed() < duration {
        let remaining = duration.saturating_sub(started.elapsed());
        let Ok(Some(frame)) =
            tokio::time::timeout(remaining, CaptureSession::next_frame(&mut rx)).await
        else {
            break;
        };
        let now = Instant::now();
        if let Some(prev) = last {
            interframe.push(now - prev);
        }
        last = Some(now);
        width = frame.width;
        height = frame.height;
        bytes += frame.data.len() as u64;
        if let Some(c) = converter.as_mut() {
            let t0 = Instant::now();
            c.convert(&frame)?;
            convert.push(t0.elapsed());
        }
    }

    let elapsed = started.elapsed();
    Ok(BenchReport {
        backend: session.backend().as_str(),
        converter: converter.as_ref().map(|c| c.describe()),
        width,
        height,
        frames: interframe.len() as u64 + u64::from(last.is_some()),
        duration: elapsed,
        interframe_p50: percentile(&mut interframe, 0.50),
        interframe_p95: percentile(&mut interframe, 0.95),
        convert_p50: percentile(&mut convert, 0.50),
        convert_p95: percentile(&mut convert, 0.95),
        copy_bytes_per_sec: if elapsed.is_zero() {
            0.0
        } else {
            bytes as f64 / elapsed.as_secs_f64()
        },
    })
}

fn percentile(values: &mut [Duration], q: f64) -> Duration {
    if values.is_empty() {
        return Duration::ZERO;
    }
    values.sort_unstable();
    let idx = ((values.len() - 1) as f64 * q).floor() as usize;
    values[idx]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(format: PixelFormat, w: u32, h: u32, stride: u32) -> RawFrame {
        let mut data = vec![0u8; (stride * h) as usize];
        for y in 0..h {
            for x in 0..w {
                let base = (y * stride + x * 4) as usize;
                // Distinct per-channel values so a channel swap is obvious.
                data[base] = 10;
                data[base + 1] = 20;
                data[base + 2] = 30;
                data[base + 3] = 255;
            }
        }
        RawFrame {
            width: w,
            height: h,
            stride,
            format,
            transform: Transform::Normal,
            data,
            captured_at: Instant::now(),
            sequence: 1,
        }
    }

    #[test]
    fn xrgb_reads_bgra_byte_order() {
        // Little-endian XRGB8888 stores B,G,R,X.
        let f = frame(PixelFormat::Xrgb8888, 2, 2, 8);
        assert_eq!(f.pixel(0, 0), (30, 20, 10));
    }

    #[test]
    fn xbgr_reads_rgba_byte_order() {
        let f = frame(PixelFormat::Xbgr8888, 2, 2, 8);
        assert_eq!(f.pixel(0, 0), (10, 20, 30));
    }

    #[test]
    fn stride_padding_is_not_read_as_pixels() {
        // 3 pixels wide but a 32-byte stride: rows must skip the padding.
        let f = frame(PixelFormat::Xrgb8888, 3, 2, 32);
        assert_eq!(f.row_bytes(), 12);
        assert_eq!(f.row(1).len(), 12);
        assert_eq!(f.pixel(2, 1), (30, 20, 10));
    }

    #[test]
    fn png_round_trips_a_padded_frame() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/frame.png");
        let f = frame(PixelFormat::Xrgb8888, 3, 2, 32);
        write_png(&f, &path).unwrap();

        let decoder = png::Decoder::new(std::fs::File::open(&path).unwrap());
        let mut reader = decoder.read_info().unwrap();
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!((info.width, info.height), (3, 2));
        assert_eq!(info.color_type, png::ColorType::Rgb);
        // R,G,B in that order, from the BGRX source.
        assert_eq!(&buf[..3], &[30, 20, 10]);
    }

    #[test]
    fn wl_format_mapping_rejects_unsupported() {
        use wayland_client::protocol::wl_shm::Format;
        assert_eq!(
            PixelFormat::from_wl(Format::Xrgb8888),
            Some(PixelFormat::Xrgb8888)
        );
        assert_eq!(
            PixelFormat::from_wl(Format::Abgr8888),
            Some(PixelFormat::Abgr8888)
        );
        assert_eq!(PixelFormat::from_wl(Format::Rgb565), None);
        assert!(!PixelFormat::Xrgb8888.has_alpha());
        assert!(PixelFormat::Argb8888.has_alpha());
    }

    #[test]
    fn frame_interval_follows_max_fps() {
        let mut c = CaptureConfig::new("OD-a");
        assert_eq!(c.max_fps, 30);
        assert_eq!(
            c.frame_interval(),
            Some(Duration::from_secs_f64(1.0 / 30.0))
        );
        c.max_fps = 0;
        assert_eq!(c.frame_interval(), None);
    }

    #[test]
    fn percentiles_pick_the_expected_samples() {
        let mut v: Vec<Duration> = (1..=100).map(Duration::from_millis).collect();
        assert_eq!(percentile(&mut v, 0.50), Duration::from_millis(50));
        assert_eq!(percentile(&mut v, 0.95), Duration::from_millis(95));
        assert_eq!(percentile(&mut [], 0.5), Duration::ZERO);
    }

    #[test]
    fn bench_headroom_is_none_when_conversion_blows_the_budget() {
        let mut r = BenchReport {
            convert_p95: Duration::from_millis(10),
            ..BenchReport::default()
        };
        assert!(r.headroom(60).is_some());
        r.convert_p95 = Duration::from_millis(40);
        assert!(r.headroom(30).is_none());
    }

    #[test]
    fn bench_summary_reports_zero_fps_without_frames() {
        let r = BenchReport {
            backend: "ext-image-copy-capture-v1",
            ..BenchReport::default()
        };
        assert_eq!(r.fps(), 0.0);
        assert!(r.summary().contains("frames=0"));
    }

    /// The retained-frame contract, exercised without a compositor: publishing
    /// once and never again must still leave `latest()` populated.
    #[tokio::test]
    async fn watch_channel_retains_the_last_frame() {
        let (tx, rx) = watch::channel(None);
        let mut sink = CaptureSink {
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            sequence: 0,
            last_request: None,
            interval: Some(Duration::from_millis(33)),
        };
        sink.publish(frame(PixelFormat::Xrgb8888, 2, 2, 8));
        sink.publish(frame(PixelFormat::Xrgb8888, 2, 2, 8));

        let session_latest = rx.borrow().clone();
        assert_eq!(
            session_latest.unwrap().sequence,
            2,
            "sequence numbers advance"
        );
        // Still readable arbitrarily later with no further captures.
        tokio::time::sleep(Duration::from_millis(5)).await;
        assert!(
            rx.borrow().is_some(),
            "retained frame survives a static desktop"
        );
    }

    #[test]
    fn pacing_delay_respects_max_fps() {
        let (tx, _rx) = watch::channel(None);
        let mut sink = CaptureSink {
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            sequence: 0,
            last_request: None,
            interval: Some(Duration::from_millis(100)),
        };
        assert_eq!(sink.pacing_delay(), None, "no delay before the first frame");
        sink.note_request();
        sink.publish(frame(PixelFormat::Xrgb8888, 1, 1, 4));
        let delay = sink.pacing_delay().expect("a delay right after requesting");
        assert!(delay <= Duration::from_millis(100) && delay > Duration::from_millis(50));

        // When a capture takes longer than the frame interval, pacing must not
        // add a full extra interval on top of capture time.
        sink.last_request = Some(Instant::now() - Duration::from_millis(150));
        sink.publish(frame(PixelFormat::Xrgb8888, 1, 1, 4));
        assert_eq!(sink.pacing_delay(), None);
    }

    #[test]
    fn uncapped_pacing_never_delays() {
        let (tx, _rx) = watch::channel(None);
        let mut sink = CaptureSink {
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            sequence: 0,
            last_request: None,
            interval: None,
        };
        sink.note_request();
        sink.publish(frame(PixelFormat::Xrgb8888, 1, 1, 4));
        assert_eq!(sink.pacing_delay(), None);
    }

    #[test]
    fn sink_stops_when_every_receiver_is_gone() {
        let (tx, rx) = watch::channel(None);
        let sink = CaptureSink {
            tx,
            stop: Arc::new(AtomicBool::new(false)),
            sequence: 0,
            last_request: None,
            interval: None,
        };
        assert!(!sink.should_stop());
        drop(rx);
        assert!(sink.should_stop());
    }

    #[test]
    fn backend_names_are_stable_for_logs() {
        assert_eq!(Backend::ExtImageCopy.as_str(), "ext-image-copy-capture-v1");
        assert_eq!(Backend::WlrScreencopy.as_str(), "wlr-screencopy-v1");
    }

    /// Capture a real headless output through both backends and dump a PNG.
    ///
    /// `cargo test -- --ignored live_capture --nocapture`
    #[tokio::test]
    #[ignore = "requires a live Hyprland session; creates a real headless output"]
    async fn live_capture_both_backends() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        use crate::compositor::Compositor;
        use crate::compositor::hypr::HyprCompositor;
        use crate::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};

        let captures = tempfile::Builder::new()
            .prefix("od-capture-")
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(std::env::temp_dir())
            .expect("create the private capture directory");
        let hypr = HyprCompositor::connect()
            .await
            .expect("connect to Hyprland");
        let spec = plan(
            &PanelSize::new(1280, 800, 1.0),
            &LayoutPrefs::new("OD-captest"),
            &hypr.monitors().await.unwrap(),
            None,
        );
        let handle = hypr.create(&spec).await.expect("create the capture target");

        for backend in [Backend::ExtImageCopy, Backend::WlrScreencopy] {
            let config = CaptureConfig {
                backend,
                max_fps: 30,
                ..CaptureConfig::new(&handle.name)
            };
            let result = std::panic::AssertUnwindSafe(async {
                let session = start(config)?;
                let frame = session.wait_for_first(Duration::from_secs(5)).await?;
                anyhow::Ok((session.backend(), frame))
            })
            .await;

            match result {
                Ok((used, frame)) => {
                    assert_eq!(used, backend);
                    assert_eq!((frame.width, frame.height), (1280, 800));
                    assert_eq!(frame.data.len(), (frame.stride * frame.height) as usize);
                    let path = captures.path().join(format!("od-{}.png", used.as_str()));
                    write_png(&frame, &path).expect("write the PNG");
                    eprintln!(
                        "{}: {}x{} stride {} {:?} -> {}",
                        used.as_str(),
                        frame.width,
                        frame.height,
                        frame.stride,
                        frame.format,
                        path.display()
                    );
                }
                Err(err) => panic!("{} capture failed: {err:?}", backend.as_str()),
            }
        }

        hypr.remove(&handle)
            .await
            .expect("remove the capture target");
        eprintln!("Capture PNGs saved in {}", captures.keep().display());
    }

    /// The full-pipeline bench hook, with a converter that only touches the
    /// pixels, so the harness itself is exercised even without `encode`.
    #[tokio::test]
    #[ignore = "requires a live Hyprland session; creates a real headless output"]
    async fn live_capture_bench_runs() {
        use crate::compositor::Compositor;
        use crate::compositor::hypr::HyprCompositor;
        use crate::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};

        struct Checksum(u64);
        impl FrameConverter for Checksum {
            fn convert(&mut self, frame: &RawFrame) -> Result<()> {
                self.0 = self
                    .0
                    .wrapping_add(frame.data.iter().map(|b| u64::from(*b)).sum::<u64>());
                Ok(())
            }
            fn describe(&self) -> String {
                "checksum (stand-in for RGB->NV12)".into()
            }
        }

        let hypr = HyprCompositor::connect().await.expect("connect");
        let spec = plan(
            &PanelSize::new(2732, 2048, 2.0),
            &LayoutPrefs::new("OD-benchtest"),
            &hypr.monitors().await.unwrap(),
            None,
        );
        let handle = hypr.create(&spec).await.expect("create");

        let session = start(CaptureConfig::new(&handle.name)).expect("start capture");
        let report = bench(
            &session,
            Duration::from_secs(3),
            Some(Box::new(Checksum(0))),
        )
        .await
        .expect("bench");
        eprintln!("{}", report.summary());
        session.stop();
        hypr.remove(&handle).await.expect("remove");

        assert!(
            report.frames > 0,
            "a headless output should damage at least once"
        );
        assert_eq!((report.width, report.height), (2732, 2048));
    }
}
