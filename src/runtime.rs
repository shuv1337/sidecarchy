use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use tokio::sync::{Notify, mpsc, oneshot};

use crate::capture::{self, CaptureConfig, CaptureSession};
use crate::compositor::hypr::layout::{
    Align, LayoutPrefs, PanelSize, Placement, output_name_for_device, plan,
};
use crate::compositor::hypr::{HyprCompositor, OutputGuard};
use crate::compositor::{Compositor, CompositorEvent, OutputHandle, WorkspaceSnapshot};
use crate::config::{Config, DevicePreference, DevicePreferences, EncoderKind};
use crate::control::{EncoderInfo, OutputInfo, Position, Status};
use crate::encode::{FfmpegEncoder, select_backend};
use crate::input::pointer::{PointerConfig, VirtualPointer};
use crate::input::{self, PencilPhase, TouchPhase};
use crate::session::{SenderHealth, SessionHandler};
use crate::state::{ManagedOutput, StateStore, SweepPlan};
use crate::telemetry::{log_phone_stats, unix_millis, video_prefix};
use crate::transport::WriterHandle;
use crate::wire::{self, Hello};

#[derive(Clone, Debug)]
pub struct UsbIdentity {
    pub udid: String,
    pub name: Option<String>,
}

enum RuntimeInput {
    Event(input::InputEvent),
    ReleaseAll,
}

/// Generation of receiver input state.
///
/// Every input event is tagged with the epoch it was accepted under. The
/// epoch advances whenever what is queued or held can no longer be trusted:
/// a bounded queue overflowed, or the connection that produced the input
/// ended or was replaced. [`InputStateGuard`] then discards everything from
/// older epochs and releases the pointer before it injects anything newer.
struct InputEpoch {
    current: AtomicU64,
    /// Wakes the actor for a reset even if no further input arrives.
    advanced: Notify,
}

impl InputEpoch {
    fn new() -> Self {
        Self {
            current: AtomicU64::new(0),
            advanced: Notify::new(),
        }
    }

    fn current(&self) -> u64 {
        self.current.load(Ordering::Acquire)
    }

    fn advance(&self) {
        self.current.fetch_add(1, Ordering::AcqRel);
        // One pending wakeup survives even if input stops here.
        self.advanced.notify_one();
    }
}

type TaggedInput = (u64, wire::InputEvent);

/// The actor's end of the input queue. Nothing reaches the pointer except
/// through here, so an epoch change is always answered with a release before
/// the first event of the new epoch, and stale events never replay.
struct InputStateGuard {
    rx: mpsc::Receiver<TaggedInput>,
    /// The epoch the pointer was last reset for.
    epoch: u64,
    /// An event read from the queue but not yet checked against the epoch.
    next: Option<TaggedInput>,
}

impl InputStateGuard {
    fn new(rx: mpsc::Receiver<TaggedInput>) -> Self {
        Self {
            rx,
            epoch: 0,
            next: None,
        }
    }

    /// The reset owed to the pointer if the epoch moved since the last one.
    fn take_reset(&mut self, epoch: &InputEpoch) -> Option<RuntimeInput> {
        let current = epoch.current();
        if current == self.epoch {
            return None;
        }
        self.epoch = current;
        // The handler tags and advances in order, so everything older is
        // already queued. Discard it now, at most what is queued plus the
        // event in hand, so the queue has room for the new epoch.
        for _ in 0..=self.rx.len() {
            if matches!(self.next, Some((tagged, _)) if tagged >= current) {
                break;
            }
            self.next = self.rx.try_recv().ok();
        }
        Some(RuntimeInput::ReleaseAll)
    }

    /// Cancel-safe: an event that has been read waits in `self.next`.
    async fn recv(&mut self, epoch: &InputEpoch) -> Option<RuntimeInput> {
        loop {
            // Checked again after every read, so an event is only compared
            // with an epoch at least as new as the one it was tagged with.
            if let Some(reset) = self.take_reset(epoch) {
                return Some(reset);
            }
            let Some((tagged, event)) = self.next.take() else {
                tokio::select! {
                    biased;
                    _ = epoch.advanced.notified() => {}
                    next = self.rx.recv() => self.next = Some(next?),
                }
                continue;
            };
            if tagged == self.epoch {
                return Some(RuntimeInput::Event(RuntimeActor::pointer_event(event)));
            }
            // Accepted before the last reset; it must not replay.
        }
    }
}

struct Shared {
    input: InputEpoch,
    writer: Mutex<Option<WriterHandle>>,
    idr_requested: AtomicU64,
    idr_sent: AtomicU64,
    keyframe_sent: AtomicBool,
    enc_drops: AtomicU64,
    capture_frames: AtomicU64,
    last_health: Mutex<Instant>,
}

impl Shared {
    fn new() -> Self {
        Self {
            input: InputEpoch::new(),
            writer: Mutex::new(None),
            idr_requested: AtomicU64::new(1),
            idr_sent: AtomicU64::new(0),
            keyframe_sent: AtomicBool::new(false),
            enc_drops: AtomicU64::new(0),
            capture_frames: AtomicU64::new(0),
            last_health: Mutex::new(Instant::now()),
        }
    }
}

const MAX_PENDING_LIFECYCLE_EVENTS: usize = 256;
const MAX_PENDING_INPUT_EVENTS: usize = 256;

enum LifecycleEvent {
    UsbIdentity(Option<UsbIdentity>),
    Create(Hello),
    Ensure { hello: Hello, settled: bool },
    Resize(Hello),
    Sleep,
    Wake(Hello),
}

pub struct RuntimeHandler {
    lifecycle_tx: mpsc::Sender<LifecycleEvent>,
    input_tx: mpsc::Sender<TaggedInput>,
    shared: Arc<Shared>,
    pending_writer: Option<WriterHandle>,
    unknown: HashSet<String>,
    dropped_input: u64,
    dropped_lifecycle: u64,
}

impl RuntimeHandler {
    fn activate_writer(&mut self) {
        *self.shared.writer.lock().expect("writer mutex") = self.pending_writer.clone();
    }

    fn send_lifecycle(&mut self, event: LifecycleEvent) {
        if let Err(mpsc::error::TrySendError::Full(_)) = self.lifecycle_tx.try_send(event) {
            self.dropped_lifecycle = self.dropped_lifecycle.saturating_add(1);
            if self.dropped_lifecycle == 1 || self.dropped_lifecycle.is_multiple_of(128) {
                tracing::warn!(
                    dropped = self.dropped_lifecycle,
                    "runtime lifecycle queue full; dropping excess event"
                );
            }
        }
    }
}

impl SessionHandler for RuntimeHandler {
    fn on_usb_transport(&mut self, udid: Option<&str>, name: Option<&str>) {
        let identity = udid.map(|udid| UsbIdentity {
            udid: udid.to_owned(),
            name: name.map(str::to_owned),
        });
        self.send_lifecycle(LifecycleEvent::UsbIdentity(identity));
    }

    fn on_writer(&mut self, writer: Option<WriterHandle>) {
        self.pending_writer = writer;
        *self.shared.writer.lock().expect("writer mutex") = None;
        self.shared.idr_requested.fetch_add(1, Ordering::AcqRel);
        // A connection ended or a new one began. Nothing queued or held for
        // the old one may reach the pointer on behalf of the next.
        self.shared.input.advance();
    }

    fn on_need_keyframe(&mut self) {
        self.shared.idr_requested.fetch_add(1, Ordering::AcqRel);
        if let Some(writer) = self.shared.writer.lock().expect("writer mutex").as_ref() {
            writer.clear_video();
        }
    }

    fn on_peer_hello(&mut self, hello: &Hello, settled: bool) {
        self.activate_writer();
        self.send_lifecycle(LifecycleEvent::Ensure {
            hello: hello.clone(),
            settled,
        });
    }

    fn take_keyframe_sent(&self) -> bool {
        self.shared.keyframe_sent.swap(false, Ordering::AcqRel)
    }

    fn on_hello(&mut self, hello: &Hello) {
        self.activate_writer();
        self.send_lifecycle(LifecycleEvent::Create(hello.clone()));
    }

    fn on_rebuild(&mut self, hello: &Hello) {
        self.activate_writer();
        self.send_lifecycle(LifecycleEvent::Resize(hello.clone()));
    }

    fn on_sleeping(&mut self) {
        self.send_lifecycle(LifecycleEvent::Sleep);
    }

    fn on_waking(&mut self, hello: &Hello) {
        self.activate_writer();
        self.send_lifecycle(LifecycleEvent::Wake(hello.clone()));
    }

    fn on_input(&mut self, event: wire::InputEvent) {
        let tagged = (self.shared.input.current(), event);
        if let Err(mpsc::error::TrySendError::Full(_)) = self.input_tx.try_send(tagged) {
            // The dropped event may have been a release: discard the queue
            // and release the pointer rather than trust what is left.
            self.shared.input.advance();
            self.dropped_input = self.dropped_input.saturating_add(1);
            if self.dropped_input == 1 || self.dropped_input.is_multiple_of(1024) {
                tracing::debug!(
                    dropped = self.dropped_input,
                    "runtime input queue full; dropping excess receiver input"
                );
            }
        }
    }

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
        let writer = self.shared.writer.lock().expect("writer mutex").clone();
        let stats = writer.as_ref().map(WriterHandle::stats).unwrap_or_default();
        let now = Instant::now();
        let mut last = self.shared.last_health.lock().expect("health mutex");
        let elapsed = now.saturating_duration_since(*last).as_secs_f64();
        *last = now;
        let frames = self.shared.capture_frames.swap(0, Ordering::Relaxed);
        SenderHealth {
            enc_drops: self.shared.enc_drops.load(Ordering::Relaxed),
            net_drops: stats.video_drops,
            pending: stats.pending_bytes as u64,
            cap_fps: if elapsed > 0.0 {
                (frames as f64 / elapsed).round() as u32
            } else {
                0
            },
            ..SenderHealth::default()
        }
    }
}

const REMOVE_READBACK_TIMEOUT: Duration = Duration::from_secs(2);

pub struct Runtime {
    shutdown_tx: Option<oneshot::Sender<oneshot::Sender<Result<()>>>>,
    join: tokio::task::JoinHandle<()>,
}

impl Runtime {
    pub async fn start(
        config: Config,
        compositor: HyprCompositor,
        state: StateStore,
        usb: Option<UsbIdentity>,
        status: Status,
    ) -> Result<(Self, RuntimeHandler)> {
        let shared = Arc::new(Shared::new());
        let (lifecycle_tx, lifecycle_rx) = mpsc::channel(MAX_PENDING_LIFECYCLE_EVENTS);
        let (input_tx, input_rx) = mpsc::channel(MAX_PENDING_INPUT_EVENTS);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let compositor_events = compositor.events().await?;
        let actor = RuntimeActor {
            config,
            compositor,
            state,
            shared: Arc::clone(&shared),
            usb,
            status,
            output: None,
            guard: None,
            capture: None,
            encoder: None,
            pointer: None,
            parked: None,
            hello: None,
        };
        let input = InputStateGuard::new(input_rx);
        let join = tokio::spawn(actor.run(lifecycle_rx, input, compositor_events, shutdown_rx));
        Ok((
            Self {
                shutdown_tx: Some(shutdown_tx),
                join,
            },
            RuntimeHandler {
                lifecycle_tx,
                input_tx,
                shared,
                unknown: HashSet::new(),
                pending_writer: None,
                dropped_input: 0,
                dropped_lifecycle: 0,
            },
        ))
    }

    pub async fn shutdown(mut self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        if let Some(shutdown_tx) = self.shutdown_tx.take() {
            let _ = shutdown_tx.send(tx);
        }
        let result = rx.await.unwrap_or_else(|_| Ok(()));
        let _ = self.join.await;
        result
    }
}

struct RuntimeActor {
    config: Config,
    compositor: HyprCompositor,
    state: StateStore,
    shared: Arc<Shared>,
    usb: Option<UsbIdentity>,
    status: Status,
    output: Option<OutputHandle>,
    guard: Option<OutputGuard>,
    capture: Option<CaptureSession>,
    encoder: Option<EncoderWorker>,
    pointer: Option<VirtualPointer>,
    parked: Option<WorkspaceSnapshot>,
    hello: Option<Hello>,
}

impl RuntimeActor {
    async fn run(
        mut self,
        mut lifecycle_rx: mpsc::Receiver<LifecycleEvent>,
        mut input: InputStateGuard,
        mut compositor_rx: mpsc::Receiver<CompositorEvent>,
        mut shutdown_rx: oneshot::Receiver<oneshot::Sender<Result<()>>>,
    ) {
        let mut compositor_open = true;
        let mut input_open = true;
        let mut shutdown_open = true;
        loop {
            // Apply a pending input reset before the biased selection.
            // Busy lifecycle traffic can't defer it, and shutdown still gets a turn.
            if let Some(reset) = input.take_reset(&self.shared.input) {
                self.inject(reset);
            }
            tokio::select! {
                biased;
                reply = &mut shutdown_rx, if shutdown_open => {
                    match reply {
                        Ok(reply) => {
                            let result = self.teardown().await;
                            let _ = reply.send(result);
                            return;
                        }
                        Err(_) => shutdown_open = false,
                    }
                }
                event = lifecycle_rx.recv() => {
                    let Some(event) = event else {
                        break;
                    };
                    let result = match event {
                        LifecycleEvent::UsbIdentity(identity) => {
                            self.usb = identity;
                            Ok(())
                        }
                        LifecycleEvent::Create(hello) => self.create(hello, false).await,
                        LifecycleEvent::Ensure { hello, settled } => {
                            if self.output.is_none() {
                                self.create(hello, false).await
                            } else if settled
                                && self.hello.as_ref().is_some_and(|current| {
                                    display_geometry(current) != display_geometry(&hello)
                                })
                            {
                                self.resize(hello).await
                            } else if self.capture.is_none() {
                                self.start_pipeline(&hello)
                            } else {
                                self.associate_device(&hello)
                            }
                        }
                        LifecycleEvent::Resize(hello) => self.resize(hello).await,
                        LifecycleEvent::Sleep => self.sleep().await,
                        LifecycleEvent::Wake(hello) => self.create(hello, true).await,
                    };
                    if let Err(error) = result {
                        tracing::error!(%error, "runtime action failed");
                    }
                }
                event = compositor_rx.recv(), if compositor_open => {
                    match event {
                        Some(event) => {
                            if let Err(error) = self.compositor_event(event).await {
                                tracing::error!(%error, "runtime action failed");
                            }
                        }
                        None => compositor_open = false,
                    }
                }
                event = input.recv(&self.shared.input), if input_open => {
                    match event {
                        Some(event) => self.inject(event),
                        None => input_open = false,
                    }
                }
            }
        }
        let _ = self.teardown().await;
    }

    async fn create(&mut self, hello: Hello, waking: bool) -> Result<()> {
        self.associate_device(&hello)?;
        let device_id = hello.id.as_deref().unwrap_or("device").to_owned();
        if let Some(output) = self.output.as_ref() {
            let output_name = output.name.clone();
            self.hello = Some(hello.clone());
            if self.capture.is_none() {
                self.start_pipeline(&hello)?;
            }
            if waking {
                self.restore_parked(&device_id, &output_name).await?;
            }
            return Ok(());
        }
        let monitors = self.compositor.monitors().await?;
        let id = hello.id.as_deref().unwrap_or("device");
        self.persist_layout_prefs(id)?;
        let prefs = self.layout_prefs(id)?;
        let spec = plan(
            &PanelSize::new(hello.pixels_wide, hello.pixels_high, hello.scale),
            &prefs,
            &monitors,
            None,
        );
        let handle = self.compositor.create(&spec).await?;
        self.state.record_output(
            ManagedOutput::new(&handle.requested_name, &handle.name).with_device(id),
        )?;
        self.guard = Some(OutputGuard::new(
            self.compositor.ctl().clone(),
            &handle.name,
        ));
        self.output = Some(handle);
        self.publish_output();
        self.hello = Some(hello.clone());
        self.start_pipeline(&hello)?;

        if waking {
            let output_name = self.output.as_ref().expect("output created").name.clone();
            self.restore_parked(&device_id, &output_name).await?;
        }
        Ok(())
    }

    async fn resize(&mut self, hello: Hello) -> Result<()> {
        let Some(current) = self.output.as_ref() else {
            return self.create(hello, false).await;
        };
        let monitors = self.compositor.monitors().await?;
        let id = hello.id.as_deref().unwrap_or("device");
        self.persist_layout_prefs(id)?;
        let prefs = self.layout_prefs(id)?;
        let spec = plan(
            &PanelSize::new(hello.pixels_wide, hello.pixels_high, hello.scale),
            &prefs,
            &monitors,
            Some(&current.name),
        );
        self.compositor
            .resize(self.output.as_mut().expect("output"), &spec)
            .await?;
        self.publish_output();
        self.stop_pipeline();
        self.hello = Some(hello.clone());
        self.shared.idr_requested.fetch_add(1, Ordering::AcqRel);
        self.start_pipeline(&hello)
    }

    async fn sleep(&mut self) -> Result<()> {
        let Some(output) = self.output.clone() else {
            return Ok(());
        };
        let snapshot = self.compositor.snapshot_workspaces(&output.name).await?;
        let device_id = self
            .hello
            .as_ref()
            .and_then(|hello| hello.id.as_deref())
            .unwrap_or("device")
            .to_owned();
        self.state
            .park_device_workspaces(&device_id, &snapshot.workspaces)?;
        self.stop_pipeline();
        self.compositor.remove(&output).await?;
        let output = self.output.take().expect("output retained until remove");
        self.publish_output();
        self.state.clear_output(&output.name)?;
        if let Some(mut guard) = self.guard.take() {
            guard.disarm();
        }
        self.parked = Some(snapshot);
        Ok(())
    }

    fn publish_output(&self) {
        self.status
            .set_output(self.output.as_ref().map(|output| OutputInfo {
                name: output.name.clone(),
                width: output.spec.width,
                height: output.spec.height,
                scale: output.spec.scale,
                position: Position {
                    x: output.spec.x,
                    y: output.spec.y,
                },
            }));
    }

    /// Removal is only reported once the compositor no longer lists the
    /// output. On failure the ledger entry is kept for the next sweep.
    async fn confirm_removed(&self, name: &str) -> Result<()> {
        let deadline = Instant::now() + REMOVE_READBACK_TIMEOUT;
        loop {
            let live = self.compositor.live_outputs().await?;
            if !live.iter().any(|output| output.name == name) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                bail!("output {name} is still present after removal");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn teardown(&mut self) -> Result<()> {
        self.stop_pipeline();
        if let Some(output) = self.output.take() {
            self.compositor.remove(&output).await?;
            self.confirm_removed(&output.name).await?;
            self.publish_output();
            self.state.clear_output(&output.name)?;
            if let Some(mut guard) = self.guard.take() {
                guard.disarm();
            }
        }
        Ok(())
    }

    async fn compositor_event(&mut self, event: CompositorEvent) -> Result<()> {
        match event {
            CompositorEvent::ConfigReloaded => {
                if let Some(output) = &self.output {
                    self.compositor.reapply(output).await?;
                }
            }
            CompositorEvent::MonitorRemoved(name)
                if self
                    .output
                    .as_ref()
                    .is_some_and(|output| output.name == name) =>
            {
                self.stop_pipeline();
                self.output = None;
                if let Some(mut guard) = self.guard.take() {
                    guard.disarm();
                }
                self.state.clear_output(&name)?;
                if let Some(hello) = self.hello.clone() {
                    self.create(hello, false).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn start_pipeline(&mut self, hello: &Hello) -> Result<()> {
        let output = self
            .output
            .as_ref()
            .context("cannot capture without output")?;
        let video_size = encoded_size(hello);
        let logical = output.spec.logical_size();
        let pointer_config = PointerConfig::new(
            &output.name,
            (logical.0.max(1) as u32, logical.1.max(1) as u32),
            video_size,
        );
        match VirtualPointer::spawn(pointer_config) {
            Ok(pointer) => self.pointer = Some(pointer),
            Err(error) => tracing::warn!(%error, "touch input is unavailable"),
        }

        let mut capture_config = CaptureConfig::new(&output.name);
        capture_config.show_cursor = !self.config.hidden_cursor;
        capture_config.max_fps = self.config.fps;
        let capture = capture::start(capture_config)?;
        let rx = capture.frames();
        let bitrate = self
            .config
            .bitrate
            .unwrap_or_else(|| bitrate_for(video_size));
        self.status
            .set_encoder(
                select_backend(self.config.encoder)
                    .ok()
                    .map(|backend| EncoderInfo {
                        backend: backend.codec_name().to_owned(),
                        fps_target: self.config.fps,
                        bitrate,
                    }),
            );
        self.encoder = Some(EncoderWorker::spawn(
            rx,
            Arc::clone(&self.shared),
            self.config.encoder,
            video_size,
            self.config.fps,
            bitrate,
            self.config.max_pending_bytes,
        ));
        self.capture = Some(capture);
        Ok(())
    }

    fn stop_pipeline(&mut self) {
        if let Some(pointer) = &self.pointer {
            let _ = pointer.release_all();
        }
        self.pointer = None;
        self.capture = None;
        if let Some(worker) = self.encoder.take() {
            worker.stop();
        }
    }

    fn inject(&self, event: RuntimeInput) {
        let Some(pointer) = &self.pointer else { return };
        let result = match event {
            RuntimeInput::Event(event) => pointer.send(event),
            RuntimeInput::ReleaseAll => pointer.release_all(),
        };
        if let Err(error) = result {
            tracing::warn!(%error, "failed to inject input");
        }
    }

    fn pointer_event(event: wire::InputEvent) -> input::InputEvent {
        match event {
            wire::InputEvent::Touch(value) => input::InputEvent::Touch {
                phase: match value.phase {
                    wire::TouchPhase::Began => TouchPhase::Began,
                    wire::TouchPhase::Moved => TouchPhase::Moved,
                    wire::TouchPhase::Ended => TouchPhase::Ended,
                    wire::TouchPhase::Cancelled => TouchPhase::Cancelled,
                },
                x: value.x,
                y: value.y,
            },
            wire::InputEvent::Scroll(value) => input::InputEvent::Scroll {
                dx: value.dx,
                dy: value.dy,
            },
            wire::InputEvent::Pencil(value) => input::InputEvent::Pencil {
                phase: match value.phase {
                    wire::PencilPhase::Down => PencilPhase::Down,
                    wire::PencilPhase::Move => PencilPhase::Move,
                    wire::PencilPhase::Up => PencilPhase::Up,
                    wire::PencilPhase::Hover => PencilPhase::Hover,
                },
                x: value.x,
                y: value.y,
                pressure: value.pressure,
            },
            wire::InputEvent::Proximity(value) => input::InputEvent::Proximity {
                entering: value.entering,
                x: value.x,
                y: value.y,
            },
        }
    }

    fn layout_prefs(&self, id: &str) -> Result<LayoutPrefs> {
        let mut prefs = LayoutPrefs::new(output_name_for_device(id));
        prefs.scale_override = self.config.scale;
        let stored = DevicePreferences::load()?;
        let position = self.config.position.as_deref().or_else(|| {
            stored
                .devices
                .get(id)
                .and_then(|value| value.position.as_deref())
        });
        if self.config.scale.is_none() {
            prefs.scale_override = stored.devices.get(id).and_then(|value| value.scale);
        }
        if let Some(value) = position {
            prefs.placement = parse_placement(value)?;
        }
        prefs.align = match self.config.align.as_str() {
            "start" => Align::Start,
            "center" => Align::Center,
            "end" => Align::End,
            value => bail!("invalid alignment {value:?}; use start, center, or end"),
        };
        Ok(prefs)
    }

    fn persist_layout_prefs(&self, id: &str) -> Result<()> {
        if self.config.position.is_none() && self.config.scale.is_none() {
            return Ok(());
        }
        let mut stored = DevicePreferences::load()?;
        let entry = stored
            .devices
            .entry(id.to_owned())
            .or_insert_with(DevicePreference::default);
        if let Some(position) = &self.config.position {
            entry.position = Some(position.clone());
        }
        if let Some(scale) = self.config.scale {
            entry.scale = Some(scale);
        }
        stored.save()
    }

    fn associate_device(&mut self, hello: &Hello) -> Result<()> {
        if let (Some(usb), Some(install_id)) = (&self.usb, hello.id.as_deref()) {
            self.state
                .associate(&usb.udid, install_id, usb.name.as_deref())?;
        }
        Ok(())
    }

    async fn restore_parked(&mut self, device_id: &str, output_name: &str) -> Result<()> {
        let snapshot = self.parked.take().unwrap_or_else(|| WorkspaceSnapshot {
            output: output_name.to_owned(),
            workspaces: self.state.device_workspaces(device_id).to_vec(),
        });
        if !snapshot.is_empty() {
            self.compositor
                .restore_workspaces(&snapshot, output_name)
                .await?;
        }
        self.state.take_device_workspaces(device_id)?;
        Ok(())
    }
}

fn wait_for_capture(
    runtime: &tokio::runtime::Runtime,
    rx: &mut tokio::sync::watch::Receiver<Option<Arc<capture::RawFrame>>>,
    timeout: Duration,
) -> Result<Result<(), tokio::sync::watch::error::RecvError>, tokio::time::error::Elapsed> {
    // Construct the timer while polling inside the runtime, not on the plain encoder thread.
    runtime.block_on(async { tokio::time::timeout(timeout, rx.changed()).await })
}

struct EncoderWorker {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl EncoderWorker {
    fn spawn(
        mut rx: tokio::sync::watch::Receiver<Option<Arc<capture::RawFrame>>>,
        shared: Arc<Shared>,
        requested: EncoderKind,
        video_size: (u32, u32),
        fps: u32,
        bitrate: usize,
        max_pending: usize,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let join = std::thread::Builder::new()
            .name("od-encoder".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("encoder event runtime");
                let backend = match select_backend(requested) {
                    Ok(value) => value,
                    Err(error) => {
                        tracing::error!(%error, "no H.264 encoder available");
                        return;
                    }
                };
                tracing::info!(
                    encoder = backend.codec_name(),
                    width = video_size.0,
                    height = video_size.1,
                    bitrate,
                    "encoder selected"
                );
                let mut encoder: Option<FfmpegEncoder> = None;
                let mut input_size = None;
                let mut raw_pending = false;
                let mut last_writer_drops: u64 = 0;
                while !thread_stop.load(Ordering::Acquire) {
                    let has_writer = shared
                        .writer
                        .lock()
                        .expect("writer mutex")
                        .as_ref()
                        .is_some_and(|writer| !writer.is_closed());
                    let pending_idr = shared.idr_requested.load(Ordering::Acquire)
                        != shared.idr_sent.load(Ordering::Acquire);
                    let wait_timeout = if has_writer && (raw_pending || pending_idr) {
                        Duration::from_millis(5)
                    } else {
                        Duration::from_millis(25)
                    };
                    let changed = wait_for_capture(&runtime, &mut rx, wait_timeout);
                    if matches!(changed, Ok(Err(_))) {
                        break;
                    }
                    let requested_epoch = shared.idr_requested.load(Ordering::Acquire);
                    let force_requested = requested_epoch != shared.idr_sent.load(Ordering::Acquire);
                    if changed.is_err() && !force_requested && !raw_pending {
                        continue;
                    }
                    let Some(frame) = (if changed.is_ok() {
                        rx.borrow_and_update().clone()
                    } else {
                        rx.borrow().clone()
                    }) else {
                        continue;
                    };
                    if changed.is_ok() {
                        shared.capture_frames.fetch_add(1, Ordering::Relaxed);
                    }
                    let writer = shared.writer.lock().expect("writer mutex").clone();
                    let Some(writer) = writer.filter(|writer| !writer.is_closed()) else {
                        raw_pending = false;
                        last_writer_drops = 0;
                        continue;
                    };
                    let writer_drops = writer.stats().video_drops;
                    if writer_drops > last_writer_drops {
                        // A queued inter-frame was replaced before transmission;
                        // force an IDR so the decoder reference chain never stalls.
                        shared.idr_requested.fetch_add(1, Ordering::AcqRel);
                    }
                    last_writer_drops = writer_drops;
                    if !writer.can_accept_video(max_pending) {
                        if !raw_pending || changed.is_ok() {
                            shared.enc_drops.fetch_add(1, Ordering::Relaxed);
                        }
                        raw_pending = true;
                        continue;
                    }
                    raw_pending = false;
                    if input_size != Some((frame.width, frame.height)) {
                        match FfmpegEncoder::new_scaled(
                            backend,
                            frame.width,
                            frame.height,
                            video_size.0,
                            video_size.1,
                            fps,
                            bitrate,
                        ) {
                            Ok(value) => {
                                encoder = Some(value);
                                input_size = Some((frame.width, frame.height));
                                shared.idr_requested.fetch_add(1, Ordering::AcqRel);
                            }
                            Err(error) => {
                                tracing::error!(%error, "opening encoder at capture dimensions failed");
                                continue;
                            }
                        }
                    }
                    let encoder = encoder.as_mut().expect("encoder initialized");
                    let requested_epoch = shared.idr_requested.load(Ordering::Acquire);
                    let force = requested_epoch != shared.idr_sent.load(Ordering::Acquire);
                    match encoder.encode_capture(&frame, force) {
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
                                    shared.idr_sent.store(requested_epoch, Ordering::Release);
                                    shared.keyframe_sent.store(true, Ordering::Release);
                                    awaiting_idr = false;
                                }
                                if writer.submit_video(payload).is_err() {
                                    shared.enc_drops.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                        Err(error) => tracing::error!(%error, "encoding frame failed"),
                    }
                }
            })
            .expect("spawning encoder thread");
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

pub fn encoded_size(hello: &Hello) -> (u32, u32) {
    let max_w = hello
        .max_encode_wide
        .filter(|value| *value >= 2)
        .unwrap_or(hello.pixels_wide);
    let max_h = hello
        .max_encode_high
        .filter(|value| *value >= 2)
        .unwrap_or(hello.pixels_high);
    let scale = (max_w as f64 / hello.pixels_wide.max(1) as f64)
        .min(max_h as f64 / hello.pixels_high.max(1) as f64)
        .min(1.0);
    let even = |value: u32| value.max(2) & !1;
    (
        even((hello.pixels_wide as f64 * scale).floor() as u32),
        even((hello.pixels_high as f64 * scale).floor() as u32),
    )
}

pub fn bitrate_for(size: (u32, u32)) -> usize {
    match u64::from(size.0) * u64::from(size.1) {
        pixels if pixels >= 4_000_000 => 18_000_000,
        pixels if pixels >= 2_000_000 => 12_000_000,
        _ => 8_000_000,
    }
}

fn display_geometry(hello: &Hello) -> (u32, u32, u64) {
    (hello.pixels_wide, hello.pixels_high, hello.scale.to_bits())
}

fn parse_placement(value: &str) -> Result<Placement> {
    Ok(match value {
        "right" => Placement::Right,
        "left" => Placement::Left,
        "above" | "top" => Placement::Above,
        "below" | "bottom" => Placement::Below,
        value => {
            let (x, y) = value
                .split_once(',')
                .or_else(|| value.split_once('x'))
                .context("position must be right/left/above/below or X,Y")?;
            Placement::Manual {
                x: x.parse()?,
                y: y.parse()?,
            }
        }
    })
}

pub async fn sweep_stale(compositor: &HyprCompositor, state: &mut StateStore) -> Result<SweepPlan> {
    let live = compositor.live_outputs().await?;
    let sweep = state.plan_sweep(&live);
    for output in &sweep.remove {
        compositor.remove_named(&output.name).await?;
    }
    for output in &sweep.skipped {
        tracing::warn!(output = %output.name, "ledger name now belongs to a non-virtual output; leaving it untouched");
    }
    state.commit_sweep(&sweep)?;
    Ok(sweep)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(width: u32, height: u32, max_width: Option<u32>, max_height: Option<u32>) -> Hello {
        Hello {
            pixels_wide: width,
            pixels_high: height,
            scale: 2.0,
            device: None,
            id: None,
            pv: Some(3),
            cursor_port: None,
            addrs: None,
            max_encode_wide: max_width,
            max_encode_high: max_height,
        }
    }

    #[test]
    fn decode_ceiling_preserves_aspect_and_even_dimensions() {
        assert_eq!(
            encoded_size(&hello(2732, 2048, Some(1920), Some(1080))),
            (1440, 1080)
        );
        assert_eq!(encoded_size(&hello(2733, 2049, None, None)), (2732, 2048));
        assert_eq!(
            encoded_size(&hello(2732, 2048, Some(0), Some(0))),
            (2732, 2048)
        );
    }

    #[test]
    fn capture_wait_enters_runtime_on_plain_thread() {
        std::thread::spawn(|| {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let (tx, mut rx) = tokio::sync::watch::channel(None);
            let timeout = Duration::from_millis(25);
            assert!(wait_for_capture(&runtime, &mut rx, timeout).is_err());
            tx.send(None).unwrap();
            assert!(matches!(
                wait_for_capture(&runtime, &mut rx, timeout),
                Ok(Ok(()))
            ));
            drop(tx);
            assert!(matches!(
                wait_for_capture(&runtime, &mut rx, timeout),
                Ok(Err(_))
            ));
        })
        .join()
        .unwrap();
    }

    #[test]
    fn bitrate_ladder_tops_out_at_eighteen_megabits() {
        assert_eq!(bitrate_for((2732, 2048)), 18_000_000);
        assert_eq!(bitrate_for((1920, 1080)), 12_000_000);
        assert_eq!(bitrate_for((1280, 720)), 8_000_000);
    }

    #[test]
    fn parses_relative_and_manual_placement() {
        assert_eq!(parse_placement("left").unwrap(), Placement::Left);
        assert_eq!(
            parse_placement("5120,0").unwrap(),
            Placement::Manual { x: 5120, y: 0 }
        );
    }

    fn input_handler() -> (
        RuntimeHandler,
        mpsc::Receiver<LifecycleEvent>,
        InputStateGuard,
    ) {
        let (lifecycle_tx, lifecycle_rx) = mpsc::channel(MAX_PENDING_LIFECYCLE_EVENTS);
        let (input_tx, input_rx) = mpsc::channel(MAX_PENDING_INPUT_EVENTS);
        let handler = RuntimeHandler {
            lifecycle_tx,
            input_tx,
            shared: Arc::new(Shared::new()),
            pending_writer: None,
            unknown: HashSet::new(),
            dropped_input: 0,
            dropped_lifecycle: 0,
        };

        (handler, lifecycle_rx, InputStateGuard::new(input_rx))
    }

    fn touch(phase: wire::TouchPhase) -> wire::InputEvent {
        wire::InputEvent::Touch(wire::Touch {
            phase,
            x: 0.5,
            y: 0.5,
            t: None,
        })
    }

    /// The real actor with a live output and pipeline but no compositor
    /// behind it, plus a probe for the button its pointer is holding. The
    /// Hyprland socket path is `hypr.sock` in the returned directory.
    async fn test_actor(
        handler: &RuntimeHandler,
        panel: &Hello,
    ) -> (
        RuntimeActor,
        impl FnMut() -> bool + use<>,
        tempfile::TempDir,
    ) {
        use crate::compositor::hypr::ctl::Hyprctl;
        use clap::Parser;

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("hypr.sock");
        let compositor = HyprCompositor::with_ctl(Hyprctl::for_test_socket(socket))
            .await
            .unwrap();
        let (pointer, button_down) = VirtualPointer::for_test();
        let actor = RuntimeActor {
            config: Config::parse_from(["test"]),
            compositor,
            state: StateStore::open_at(dir.path()).unwrap(),
            shared: Arc::clone(&handler.shared),
            usb: None,
            status: Status::new(Default::default(), 0),
            output: Some(OutputHandle {
                name: "test".into(),
                requested_name: "test".into(),
                name_preserved: true,
                spec: plan(
                    &PanelSize::new(panel.pixels_wide, panel.pixels_high, panel.scale),
                    &LayoutPrefs::new("test"),
                    &[],
                    None,
                ),
            }),
            guard: None,
            capture: Some(CaptureSession::for_test()),
            encoder: None,
            pointer: Some(pointer),
            parked: None,
            hello: Some(panel.clone()),
        };
        (actor, button_down, dir)
    }

    #[tokio::test]
    async fn lifecycle_traffic_cannot_starve_an_overflow_release() {
        let (mut handler, lifecycle_rx, input) = input_handler();
        let (compositor_tx, compositor_rx) = mpsc::channel(1);
        let (_shutdown_tx, shutdown_rx) = oneshot::channel();
        let panel = hello(200, 200, None, None);
        let (actor, mut button_down, dir) = test_actor(&handler, &panel).await;
        let listener = tokio::net::UnixListener::bind(dir.path().join("hypr.sock")).unwrap();
        let run = actor.run(lifecycle_rx, input, compositor_rx, shutdown_rx);
        tokio::pin!(run);
        handler.on_input(touch(wire::TouchPhase::Began));
        tokio::select! {
            biased;
            _ = &mut run => panic!("actor stopped"),
            _ = handler.input_tx.reserve_many(MAX_PENDING_INPUT_EVENTS) => {}
        }
        assert!(button_down());

        for _ in 0..MAX_PENDING_INPUT_EVENTS {
            handler.on_input(touch(wire::TouchPhase::Moved));
        }
        handler.on_input(touch(wire::TouchPhase::Cancelled));
        assert_eq!(handler.dropped_input, 1);
        for _ in 0..MAX_PENDING_LIFECYCLE_EVENTS {
            handler.on_peer_hello(&panel, true);
        }
        // The reload is next after the hellos, ahead of normal input. Hold its
        // reply so we can inspect the pointer before the actor selects again.
        compositor_tx
            .try_send(CompositorEvent::ConfigReloaded)
            .unwrap();
        tokio::select! {
            _ = &mut run => panic!("actor stopped"),
            connection = listener.accept() => { connection.unwrap(); }
        }
        assert_eq!(
            handler.lifecycle_tx.capacity(),
            MAX_PENDING_LIFECYCLE_EVENTS
        );
        assert!(!button_down());
    }

    #[tokio::test]
    async fn runtime_overflow_releases_a_held_touch() {
        let (mut handler, _, mut input) = input_handler();
        let mut logic =
            input::pointer::PointerLogic::new(PointerConfig::new("test", (100, 100), (100, 100)));
        let now = Instant::now();
        handler.on_input(touch(wire::TouchPhase::Began));
        let Some(RuntimeInput::Event(down)) = input.recv(&handler.shared.input).await else {
            panic!("expected a press");
        };
        logic.handle(down, now);
        assert!(logic.is_button_down());

        for _ in 1..MAX_PENDING_INPUT_EVENTS {
            handler.on_input(touch(wire::TouchPhase::Moved));
        }
        // A queued press must not replay after the reset.
        handler.on_input(touch(wire::TouchPhase::Began));
        handler.on_input(touch(wire::TouchPhase::Cancelled));
        assert_eq!(handler.dropped_input, 1);
        assert!(matches!(
            input.recv(&handler.shared.input).await,
            Some(RuntimeInput::ReleaseAll)
        ));
        logic.release_all(now);
        assert!(!logic.is_button_down());

        // The whole pre-overflow queue is skipped: each event below is the
        // next one delivered, and nothing is left behind it.
        for (phase, held) in [
            (wire::TouchPhase::Moved, false),
            (wire::TouchPhase::Began, true),
            (wire::TouchPhase::Ended, false),
        ] {
            handler.on_input(touch(phase));
            let Some(RuntimeInput::Event(event)) = input.recv(&handler.shared.input).await else {
                panic!("expected {phase:?} after the reset");
            };
            logic.handle(event, now);
            assert_eq!(logic.is_button_down(), held, "{phase:?}");
        }
        assert!(input.rx.is_empty());
    }

    /// A transport whose reads fail with a hard I/O error on demand, like a
    /// link that dies without closing.
    struct Link {
        stream: tokio::io::DuplexStream,
        cut: Option<oneshot::Receiver<()>>,
    }

    impl tokio::io::AsyncRead for Link {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            use std::future::Future;
            if let Some(cut) = self.cut.as_mut()
                && let std::task::Poll::Ready(cut) = std::pin::Pin::new(cut).poll(cx)
            {
                self.cut = None;
                if cut.is_ok() {
                    // Not one of the kinds `FrameError::is_closed` accepts.
                    return std::task::Poll::Ready(Err(std::io::ErrorKind::TimedOut.into()));
                }
            }
            std::pin::Pin::new(&mut self.stream).poll_read(cx, buf)
        }
    }

    impl tokio::io::AsyncWrite for Link {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::pin::Pin::new(&mut self.stream).poll_write(cx, buf)
        }
        fn poll_flush(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.stream).poll_flush(cx)
        }
        fn poll_shutdown(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::pin::Pin::new(&mut self.stream).poll_shutdown(cx)
        }
    }

    /// The receiver's end of a [`Link`].
    struct Peer {
        stream: tokio::io::DuplexStream,
        cut: Option<oneshot::Sender<()>>,
    }

    impl Peer {
        fn connect() -> (Self, Link) {
            Self::connect_buffered(64 * 1024)
        }

        /// `capacity` bytes fit in each direction before a writer stalls.
        fn connect_buffered(capacity: usize) -> (Self, Link) {
            let (ours, theirs) = tokio::io::duplex(capacity);
            let (cut_tx, cut_rx) = oneshot::channel();
            (
                Self {
                    stream: ours,
                    cut: Some(cut_tx),
                },
                Link {
                    stream: theirs,
                    cut: Some(cut_rx),
                },
            )
        }

        async fn send(&mut self, json: &str) {
            use tokio::io::AsyncWriteExt;
            self.stream
                .write_all(&wire::encode_frame(json.as_bytes()))
                .await
                .unwrap();
        }

        async fn touch(&mut self, phase: &str) {
            self.send(&format!(
                r#"{{"type":"touch","phase":"{phase}","x":0.5,"y":0.5}}"#
            ))
            .await;
        }

        /// Read until the backend sends a `kind` message.
        async fn expect(&mut self, kind: &str) {
            loop {
                let limits = wire::LengthLimits::sender_to_receiver();
                let frame = wire::read_frame(&mut self.stream, limits).await.unwrap();
                let value: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                if value["type"] == kind {
                    return;
                }
            }
        }

        async fn handshake(&mut self) {
            self.send(
                r#"{"type":"hello","pixelsWide":200,"pixelsHigh":200,"scale":2,"id":"FAKE-3","pv":3}"#,
            )
            .await;
            self.expect("welcome").await;
        }

        /// Returns once the backend has handled everything sent so far:
        /// frames are handled in order, so the pong follows all of it.
        async fn flush(&mut self) {
            self.send(r#"{"type":"ping","t":1}"#).await;
            self.expect("pong").await;
        }

        fn cut(&mut self) {
            self.cut.take().expect("link already cut").send(()).unwrap();
        }
    }

    /// Run `$step` while the listed background futures make progress. None of
    /// them may finish first.
    macro_rules! drive {
        ($step:expr, $($background:expr),+) => {
            tokio::select! {
                biased;
                value = $step => value,
                $(_ = &mut $background => panic!("stopped before the step finished"),)+
            }
        };
    }

    /// Completes once the actor has taken everything queued for it and has
    /// been polled again after that, which is when a pending reset lands.
    async fn settled(queues: &HandlerQueues) {
        loop {
            let idle = queues.lifecycle.capacity() == MAX_PENDING_LIFECYCLE_EVENTS
                && queues.input.capacity() == MAX_PENDING_INPUT_EVENTS;
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            if idle {
                return;
            }
        }
    }

    struct HandlerQueues {
        lifecycle: mpsc::Sender<LifecycleEvent>,
        input: mpsc::Sender<TaggedInput>,
    }

    #[tokio::test]
    async fn io_error_reconnect_releases_held_input_and_drops_what_was_queued() {
        tokio::time::timeout(Duration::from_secs(10), check_reconnect_input_reset())
            .await
            .expect("reconnect input scenario did not finish");
    }

    async fn check_reconnect_input_reset() {
        use crate::session::{ConnectionEnd, Session, SessionConfig};

        let (mut handler, lifecycle_rx, input) = input_handler();
        let queues = HandlerQueues {
            lifecycle: handler.lifecycle_tx.clone(),
            input: handler.input_tx.clone(),
        };
        let panel = hello(200, 200, None, None);
        let (actor, mut button_down, _dir) = test_actor(&handler, &panel).await;
        let (_compositor_tx, compositor_rx) = mpsc::channel(1);
        let (_shutdown_tx, shutdown_rx) = oneshot::channel();
        // Polled only where named below, so the test decides what is still
        // queued when a connection is lost.
        let actor = actor.run(lifecycle_rx, input, compositor_rx, shutdown_rx);
        tokio::pin!(actor);
        let mut session = Session::new(SessionConfig::default());
        let lost = |end| assert!(matches!(end, Ok(ConnectionEnd::Disconnected { .. })));

        // First connection: a press is held, and a release followed by a
        // second press are still queued, when the link fails.
        let (mut peer, link) = Peer::connect();
        {
            let connection = session.run(link, &mut handler);
            tokio::pin!(connection);
            drive!(peer.handshake(), connection, actor);
            peer.touch("began").await;
            drive!(peer.flush(), connection, actor);
            drive!(settled(&queues), connection, actor);
            assert!(button_down());

            for phase in ["moved", "ended", "began"] {
                peer.touch(phase).await;
            }
            drive!(peer.flush(), connection);
            peer.cut();
            lost(connection.await);
        }
        // Before any new connection exists: the held press is released and
        // the queued one is never injected.
        drive!(settled(&queues), actor);
        assert!(!button_down());

        // Second connection, fresh handshake. Its press is queued behind the
        // reset and must be the one that lands.
        let (mut peer, link) = Peer::connect();
        {
            let connection = session.run(link, &mut handler);
            tokio::pin!(connection);
            drive!(peer.handshake(), connection);
            peer.touch("began").await;
            drive!(peer.flush(), connection);
            drive!(settled(&queues), connection, actor);
            assert!(button_down());

            // Lost again with the press held and nothing queued behind it.
            peer.cut();
            lost(connection.await);
        }
        drive!(settled(&queues), actor);
        assert!(!button_down());

        // Third connection: an ordinary tap still works.
        let (mut peer, link) = Peer::connect();
        let connection = session.run(link, &mut handler);
        tokio::pin!(connection);
        drive!(peer.handshake(), connection, actor);
        for (phase, held) in [("began", true), ("moved", true), ("ended", false)] {
            peer.touch(phase).await;
            drive!(peer.flush(), connection, actor);
            drive!(settled(&queues), connection, actor);
            assert_eq!(button_down(), held, "{phase}");
        }
    }

    #[tokio::test]
    async fn a_stalled_flush_cannot_keep_lost_input_held() {
        tokio::time::timeout(Duration::from_secs(10), check_stalled_flush_input_reset())
            .await
            .expect("stalled flush input scenario did not finish");
    }

    async fn check_stalled_flush_input_reset() {
        use crate::session::{Session, SessionConfig};

        let (mut handler, lifecycle_rx, input) = input_handler();
        let queues = HandlerQueues {
            lifecycle: handler.lifecycle_tx.clone(),
            input: handler.input_tx.clone(),
        };
        let panel = hello(200, 200, None, None);
        let (actor, mut button_down, _dir) = test_actor(&handler, &panel).await;
        let (_compositor_tx, compositor_rx) = mpsc::channel(1);
        let (_shutdown_tx, shutdown_rx) = oneshot::channel();
        let actor = actor.run(lifecycle_rx, input, compositor_rx, shutdown_rx);
        tokio::pin!(actor);
        let mut session = Session::new(SessionConfig::default());

        let (mut peer, link) = Peer::connect_buffered(512);
        let connection = session.run(link, &mut handler);
        tokio::pin!(connection);
        drive!(peer.handshake(), connection, actor);
        peer.touch("began").await;
        drive!(peer.flush(), connection, actor);
        drive!(settled(&queues), connection, actor);
        assert!(button_down());

        // The receiver stops reading. Once the trailing touch is queued, the
        // backend owes it more replies than the link can hold, so the final
        // flush cannot finish after the link fails.
        let unanswered = async {
            for _ in 0..32 {
                peer.send(r#"{"type":"ping","t":1}"#).await;
            }
            peer.touch("moved").await;
            while queues.input.capacity() == MAX_PENDING_INPUT_EVENTS {
                tokio::task::yield_now().await;
            }
        };
        drive!(unanswered, connection);
        peer.cut();
        let released = async {
            while button_down() {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            drive!(released, connection, actor)
        })
        .await
        .expect("the press stayed held while the dead connection was flushed");
    }

    #[test]
    fn runtime_handler_caps_unknown_history_and_bounds_input_queue() {
        let (mut handler, mut lifecycle_rx, mut input) = input_handler();
        for i in 0..(crate::session::MAX_UNKNOWN_TYPES + 200) {
            handler.on_unknown(&format!("unknown_msg_{i}"));
        }
        assert_eq!(handler.unknown.len(), crate::session::MAX_UNKNOWN_TYPES);

        for i in 0..(MAX_PENDING_INPUT_EVENTS + 100) {
            handler.on_input(wire::InputEvent::Touch(wire::Touch {
                phase: wire::TouchPhase::Moved,
                x: (i % 100) as f64 / 100.0,
                y: 0.5,
                t: None,
            }));
        }
        assert_eq!(handler.dropped_input, 100);

        // Lifecycle messages remain deliverable even when input queue is full.
        handler.on_sleeping();
        assert!(matches!(lifecycle_rx.try_recv(), Ok(LifecycleEvent::Sleep)));

        let mut received = 0usize;
        while input.rx.try_recv().is_ok() {
            received += 1;
        }
        assert_eq!(received, MAX_PENDING_INPUT_EVENTS);
    }
}
