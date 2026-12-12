//! `zwlr_virtual_pointer_v1` injection (PLAN M6).
//!
//! Split in two on purpose:
//!
//! * [`PointerLogic`] — pure. Coordinate mapping, scroll conversion, the
//!   button state machine and the synthetic `axis_stop`. Every rule the
//!   milestone cares about is testable here with no compositor.
//! * [`VirtualPointer`] — a thread owning the Wayland connection that executes
//!   the [`PointerAction`]s `PointerLogic` produces.
//!
//! Two things are easy to get wrong and are handled explicitly:
//!
//! * **Timestamps.** `touch.t` is a *wall-clock* millisecond stamp in the
//!   sender's clock and must never be used as a Wayland event time. Wayland
//!   wants a monotonic millisecond counter, so one is kept here.
//! * **Scroll end.** pv 3 has no "scroll ended" message. Without an
//!   `axis_stop`, kinetic scrolling in GTK/Chromium never settles. We
//!   synthesise `axis_stop` + `frame()` after 100 ms with no delta, resetting
//!   the timer on every delta.
//!
//! This moves the compositor's **shared seat cursor**: there is one pointer,
//! and injecting here moves the same cursor the user's mouse moves. That is
//! inherent to `zwlr_virtual_pointer_v1` and is documented rather than worked
//! around.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_output::WlOutput, wl_pointer, wl_registry::WlRegistry, wl_seat::WlSeat,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, protocol::wl_output};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

use super::{InputEvent, PencilPhase, TouchPhase};
use crate::capture::wayland::OutputIdentity;

/// `BTN_LEFT` from `linux/input-event-codes.h`. `wl_pointer.button` takes the
/// evdev code directly.
pub const BTN_LEFT: u32 = 0x110;

/// How long without a scroll delta before we synthesise `axis_stop`.
pub const SCROLL_STOP_AFTER: Duration = Duration::from_millis(100);

/// How the normalised 0..1 coordinates map onto compositor absolute space.
///
/// `motion_absolute` takes `(x, y, x_extent, y_extent)` and the compositor
/// divides one by the other. When the pointer is bound to an output the extent
/// is that output, so `origin` is zero and `size == extent`. When the
/// compositor ignores the output binding we fall back to addressing the whole
/// layout, placing our output's box inside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AbsoluteMapping {
    /// Our output's top-left inside the addressable extent.
    pub origin_x: u32,
    pub origin_y: u32,
    /// Our output's logical size.
    pub width: u32,
    pub height: u32,
    /// The extent `motion_absolute` is measured against.
    pub extent_w: u32,
    pub extent_h: u32,
}

impl AbsoluteMapping {
    /// The pointer is bound to our output, so the extent *is* our output.
    pub fn output_bound(width: u32, height: u32) -> Self {
        Self {
            origin_x: 0,
            origin_y: 0,
            width,
            height,
            extent_w: width.max(1),
            extent_h: height.max(1),
        }
    }

    /// The pointer addresses the whole layout; place our output inside it.
    ///
    /// Both boxes are `(x, y, width, height)` in logical layout coordinates.
    /// The origins may be negative — a display placed to the left of the
    /// primary monitor makes the layout origin negative — but their difference
    /// never is.
    pub fn layout_bound(output: (i32, i32, u32, u32), layout: (i32, i32, u32, u32)) -> Self {
        let (ox, oy, width, height) = output;
        let (lx, ly, layout_w, layout_h) = layout;
        Self {
            origin_x: (ox - lx).max(0) as u32,
            origin_y: (oy - ly).max(0) as u32,
            width,
            height,
            extent_w: layout_w.max(1),
            extent_h: layout_h.max(1),
        }
    }

    /// Map a normalised video coordinate to `(x, y)` in extent units.
    ///
    /// Input is clamped to 0..1: a receiver may legitimately report a touch
    /// that slid a hair past the edge, and an out-of-extent `motion_absolute`
    /// would land the cursor on a neighbouring output.
    pub fn map(&self, nx: f64, ny: f64) -> (u32, u32) {
        let nx = nx.clamp(0.0, 1.0);
        let ny = ny.clamp(0.0, 1.0);
        // `width - 1` so nx == 1.0 stays inside our own box rather than on the
        // first column of the monitor to the right.
        let x = self.origin_x as f64 + nx * f64::from(self.width.saturating_sub(1));
        let y = self.origin_y as f64 + ny * f64::from(self.height.saturating_sub(1));
        (
            (x.round() as i64).clamp(0, i64::from(self.extent_w.saturating_sub(1))) as u32,
            (y.round() as i64).clamp(0, i64::from(self.extent_h.saturating_sub(1))) as u32,
        )
    }
}

/// Scroll axis, mirroring `wl_pointer.axis`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Vertical,
    Horizontal,
}

impl Axis {
    fn wl(self) -> wl_pointer::Axis {
        match self {
            Axis::Vertical => wl_pointer::Axis::VerticalScroll,
            Axis::Horizontal => wl_pointer::Axis::HorizontalScroll,
        }
    }
}

/// One primitive request to put on the wire.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PointerAction {
    MotionAbsolute {
        time: u32,
        x: u32,
        y: u32,
        x_extent: u32,
        y_extent: u32,
    },
    Button {
        time: u32,
        button: u32,
        pressed: bool,
    },
    /// `axis_source(finger)`, sent once per scroll group.
    AxisSourceFinger,
    Axis {
        time: u32,
        axis: Axis,
        value: f64,
    },
    AxisStop {
        time: u32,
        axis: Axis,
    },
    Frame,
}

/// Geometry and behaviour the conversion needs.
#[derive(Clone, Debug)]
pub struct PointerConfig {
    /// Output name to bind to and map against.
    pub output: String,
    /// Logical size of that output.
    pub logical_size: (u32, u32),
    /// Size of the encoded video the receiver measured its pixels against.
    /// Differs from `logical_size` whenever `maxEncodeWide/High` scales the
    /// stream down, and scroll conversion must follow it.
    pub video_size: (u32, u32),
    /// Mapping to use; replaced with a layout-bound one when the compositor
    /// turns out not to honour the output binding.
    pub mapping: AbsoluteMapping,
    /// Flip the vertical scroll sign. The wire uses natural-scrolling sign
    /// (fingers down → positive `dy` → content moves down), while `wl_pointer`
    /// vertical axis is positive-is-scroll-down, so the default inverts.
    pub invert_scroll: bool,
}

impl PointerConfig {
    /// Output-bound defaults for a display of `logical_size` streaming at
    /// `video_size`.
    pub fn new(
        output: impl Into<String>,
        logical_size: (u32, u32),
        video_size: (u32, u32),
    ) -> Self {
        Self {
            output: output.into(),
            logical_size,
            video_size,
            mapping: AbsoluteMapping::output_bound(logical_size.0, logical_size.1),
            invert_scroll: true,
        }
    }

    /// Scale factor from video pixels to logical output units, per axis.
    ///
    /// `logical_output_size / encoded_video_size`, exactly as the plan
    /// specifies, so a reduced-resolution encode still scrolls the same
    /// physical distance.
    pub fn scroll_scale(&self) -> (f64, f64) {
        let (lw, lh) = self.logical_size;
        let (vw, vh) = self.video_size;
        (
            if vw == 0 {
                1.0
            } else {
                f64::from(lw) / f64::from(vw)
            },
            if vh == 0 {
                1.0
            } else {
                f64::from(lh) / f64::from(vh)
            },
        )
    }
}

/// Pure conversion from wire events to pointer actions.
#[derive(Debug)]
pub struct PointerLogic {
    config: PointerConfig,
    /// Monotonic origin for Wayland timestamps.
    epoch: Instant,
    /// True while `BTN_LEFT` is held.
    button_down: bool,
    /// When the last scroll delta was emitted, for the synthetic stop.
    last_scroll: Option<Instant>,
    /// Axes that still need an `axis_stop`.
    scrolling_v: bool,
    scrolling_h: bool,
}

impl PointerLogic {
    pub fn new(config: PointerConfig) -> Self {
        Self::with_epoch(config, Instant::now())
    }

    /// Construct with an explicit monotonic origin, so tests can drive time.
    pub fn with_epoch(config: PointerConfig, epoch: Instant) -> Self {
        Self {
            config,
            epoch,
            button_down: false,
            last_scroll: None,
            scrolling_v: false,
            scrolling_h: false,
        }
    }

    pub fn config(&self) -> &PointerConfig {
        &self.config
    }

    /// Replace the geometry after a rotation or an encode-size change.
    /// A held button is released first so the drag cannot be left stuck.
    pub fn reconfigure(&mut self, config: PointerConfig, now: Instant) -> Vec<PointerAction> {
        let mut actions = self.release_if_held(now);
        actions.extend(self.stop_scrolling(now));
        self.config = config;
        actions
    }

    /// True while a drag is in progress.
    pub fn is_button_down(&self) -> bool {
        self.button_down
    }

    /// Wayland event timestamp: monotonic milliseconds, wrapping at 2^32 like
    /// every other Wayland client. Never `touch.t`.
    fn time(&self, now: Instant) -> u32 {
        now.saturating_duration_since(self.epoch).as_millis() as u32
    }

    /// Translate one wire event.
    pub fn handle(&mut self, event: InputEvent, now: Instant) -> Vec<PointerAction> {
        let time = self.time(now);
        match event {
            InputEvent::Touch { phase, x, y } => self.pointer_phase(
                match phase {
                    TouchPhase::Began => Contact::Down,
                    TouchPhase::Moved => Contact::Move,
                    TouchPhase::Ended => Contact::Up,
                    // `cancelled` must always release, or the drag sticks.
                    TouchPhase::Cancelled => Contact::Cancel,
                },
                x,
                y,
                time,
            ),
            InputEvent::Pencil { phase, x, y, .. } => self.pointer_phase(
                match phase {
                    PencilPhase::Down => Contact::Down,
                    PencilPhase::Move => Contact::Move,
                    PencilPhase::Up => Contact::Up,
                    // A hover is a move with the pen up; pressure and tilt are
                    // deferred to the uinput milestone.
                    PencilPhase::Hover => Contact::Hover,
                },
                x,
                y,
                time,
            ),
            InputEvent::Scroll { dx, dy } => self.scroll(dx, dy, now, time),
            // Proximity only ever moves the cursor; entering or leaving hover
            // range must not press or release.
            InputEvent::Proximity {
                entering: true,
                x,
                y,
            } => self.pointer_phase(Contact::Hover, x, y, time),
            InputEvent::Proximity {
                entering: false, ..
            } => Vec::new(),
        }
    }

    /// Called on a timer. Emits the synthetic `axis_stop` once the scroll has
    /// been quiet for [`SCROLL_STOP_AFTER`].
    pub fn tick(&mut self, now: Instant) -> Vec<PointerAction> {
        match self.last_scroll {
            Some(last) if now.saturating_duration_since(last) >= SCROLL_STOP_AFTER => {
                self.stop_scrolling(now)
            }
            _ => Vec::new(),
        }
    }

    /// How long until [`Self::tick`] would do something, for the thread's wait.
    pub fn next_tick(&self, now: Instant) -> Option<Duration> {
        let last = self.last_scroll?;
        Some(SCROLL_STOP_AFTER.saturating_sub(now.saturating_duration_since(last)))
    }

    /// Release everything, e.g. when the session ends or the device sleeps.
    pub fn release_all(&mut self, now: Instant) -> Vec<PointerAction> {
        let mut actions = self.release_if_held(now);
        actions.extend(self.stop_scrolling(now));
        actions
    }

    fn release_if_held(&mut self, now: Instant) -> Vec<PointerAction> {
        if !self.button_down {
            return Vec::new();
        }
        self.button_down = false;
        let time = self.time(now);
        vec![
            PointerAction::Button {
                time,
                button: BTN_LEFT,
                pressed: false,
            },
            PointerAction::Frame,
        ]
    }

    fn stop_scrolling(&mut self, now: Instant) -> Vec<PointerAction> {
        if !self.scrolling_v && !self.scrolling_h {
            self.last_scroll = None;
            return Vec::new();
        }
        let time = self.time(now);
        let mut actions = Vec::new();
        if self.scrolling_v {
            actions.push(PointerAction::AxisStop {
                time,
                axis: Axis::Vertical,
            });
        }
        if self.scrolling_h {
            actions.push(PointerAction::AxisStop {
                time,
                axis: Axis::Horizontal,
            });
        }
        actions.push(PointerAction::Frame);
        self.scrolling_v = false;
        self.scrolling_h = false;
        self.last_scroll = None;
        actions
    }

    fn pointer_phase(&mut self, contact: Contact, x: f64, y: f64, time: u32) -> Vec<PointerAction> {
        let (mx, my) = self.config.mapping.map(x, y);
        let mut actions = vec![PointerAction::MotionAbsolute {
            time,
            x: mx,
            y: my,
            x_extent: self.config.mapping.extent_w,
            y_extent: self.config.mapping.extent_h,
        }];
        match contact {
            Contact::Down if !self.button_down => {
                self.button_down = true;
                actions.push(PointerAction::Button {
                    time,
                    button: BTN_LEFT,
                    pressed: true,
                });
            }
            Contact::Up | Contact::Cancel if self.button_down => {
                self.button_down = false;
                actions.push(PointerAction::Button {
                    time,
                    button: BTN_LEFT,
                    pressed: false,
                });
            }
            // A move while down is a drag; a move while up is a hover. Neither
            // changes the button, and a redundant down/up is dropped rather
            // than duplicated onto the wire.
            _ => {}
        }
        actions.push(PointerAction::Frame);
        actions
    }

    fn scroll(&mut self, dx: f64, dy: f64, now: Instant, time: u32) -> Vec<PointerAction> {
        let (sx, sy) = self.config.scroll_scale();
        let sign = if self.config.invert_scroll { -1.0 } else { 1.0 };
        let vx = dx * sx * sign;
        let vy = dy * sy * sign;

        let mut actions = Vec::new();
        // Sub-pixel deltas are dropped rather than rounded to zero on the wire.
        if vx.abs() < 0.01 && vy.abs() < 0.01 {
            return actions;
        }
        actions.push(PointerAction::AxisSourceFinger);
        if vy.abs() >= 0.01 {
            actions.push(PointerAction::Axis {
                time,
                axis: Axis::Vertical,
                value: vy,
            });
            self.scrolling_v = true;
        }
        if vx.abs() >= 0.01 {
            actions.push(PointerAction::Axis {
                time,
                axis: Axis::Horizontal,
                value: vx,
            });
            self.scrolling_h = true;
        }
        actions.push(PointerAction::Frame);
        self.last_scroll = Some(now);
        actions
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Contact {
    Down,
    Move,
    Up,
    Cancel,
    Hover,
}

// ---------------------------------------------------------------------------
// Wayland side
// ---------------------------------------------------------------------------

/// Maximum queued input events per virtual pointer before excess events are dropped.
pub const MAX_PENDING_EVENTS: usize = 256;

struct QueueState {
    events: VecDeque<(InputEvent, Instant)>,
    pending_reconfigure: Option<Box<PointerConfig>>,
    pending_release_all: bool,
    overflowed: bool,
    closed: bool,
    dropped_events: u64,
}

struct PointerQueue {
    max_events: usize,
    state: Mutex<QueueState>,
    cv: Condvar,
}

enum QueueItem {
    Command(Command),
    Timeout,
    Closed,
}

impl PointerQueue {
    fn new(max_events: usize) -> Self {
        assert!(max_events > 0);
        Self {
            max_events,
            state: Mutex::new(QueueState {
                events: VecDeque::with_capacity(max_events),
                pending_reconfigure: None,
                pending_release_all: false,
                overflowed: false,
                closed: false,
                dropped_events: 0,
            }),
            cv: Condvar::new(),
        }
    }

    fn push_event(&self, event: InputEvent, at: Instant) -> Result<()> {
        let mut state = self.state.lock().expect("pointer queue mutex");
        if state.closed {
            bail!("the virtual pointer thread has stopped");
        }
        if state.events.len() >= self.max_events {
            // Keep the full queue closed to new input until the consumer
            // discards this entire batch and releases any in-flight press.
            state.overflowed = true;
            state.dropped_events = state.dropped_events.saturating_add(1);
            let dropped = state.dropped_events;
            if dropped == 1 || dropped.is_multiple_of(1024) {
                tracing::debug!(
                    dropped,
                    capacity = self.max_events,
                    "virtual pointer queue full; dropping excess input event"
                );
            }
            return Ok(());
        }
        state.events.push_back((event, at));
        self.cv.notify_one();
        Ok(())
    }

    fn reconfigure(&self, config: PointerConfig) -> Result<()> {
        let mut state = self.state.lock().expect("pointer queue mutex");
        if state.closed {
            bail!("the virtual pointer thread has stopped");
        }
        state.events.clear();
        state.overflowed = false;
        state.pending_reconfigure = Some(Box::new(config));
        self.cv.notify_one();
        Ok(())
    }

    fn release_all(&self) -> Result<()> {
        let mut state = self.state.lock().expect("pointer queue mutex");
        if state.closed {
            bail!("the virtual pointer thread has stopped");
        }
        state.events.clear();
        state.overflowed = false;
        state.pending_release_all = true;
        self.cv.notify_one();
        Ok(())
    }

    fn close(&self) {
        let mut state = self.state.lock().expect("pointer queue mutex");
        state.closed = true;
        state.events.clear();
        state.pending_release_all = true;
        self.cv.notify_all();
    }

    fn recv_timeout(&self, timeout: Duration) -> QueueItem {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().expect("pointer queue mutex");
        loop {
            if state.closed {
                return QueueItem::Closed;
            }
            if let Some(config) = state.pending_reconfigure.take() {
                return QueueItem::Command(Command::Reconfigure(config));
            }
            if std::mem::take(&mut state.overflowed) {
                state.events.clear();
                state.pending_release_all = true;
            }
            if state.pending_release_all {
                state.pending_release_all = false;
                return QueueItem::Command(Command::ReleaseAll);
            }
            if let Some((event, at)) = state.events.pop_front() {
                return QueueItem::Command(Command::Event(event, at));
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return QueueItem::Timeout;
            };
            if remaining.is_zero() {
                return QueueItem::Timeout;
            }
            let (guard, wait_res) = self
                .cv
                .wait_timeout(state, remaining)
                .expect("pointer queue condvar");
            state = guard;
            if wait_res.timed_out()
                && !state.closed
                && state.pending_reconfigure.is_none()
                && !state.pending_release_all
                && state.events.is_empty()
            {
                return QueueItem::Timeout;
            }
        }
    }
}

/// Handle on the injection thread.
pub struct VirtualPointer {
    queue: Arc<PointerQueue>,
    join: Option<std::thread::JoinHandle<()>>,
    /// True when the compositor accepted an output-bound pointer.
    output_bound: bool,
}

enum Command {
    Event(InputEvent, Instant),
    Reconfigure(Box<PointerConfig>),
    ReleaseAll,
}

impl VirtualPointer {
    /// Drive the real queue without a Wayland thread.
    #[cfg(test)]
    pub(crate) fn for_test() -> (Self, impl FnMut() -> bool) {
        let queue = Arc::new(PointerQueue::new(MAX_PENDING_EVENTS));
        let pointer = Self {
            queue: Arc::clone(&queue),
            join: None,
            output_bound: true,
        };
        let mut logic = PointerLogic::new(PointerConfig::new("test", (100, 100), (100, 100)));
        let button_down = move || {
            while let QueueItem::Command(command) = queue.recv_timeout(Duration::ZERO) {
                match command {
                    Command::Event(event, at) => logic.handle(event, at),
                    Command::ReleaseAll => logic.release_all(Instant::now()),
                    Command::Reconfigure(_) => panic!("unexpected reconfigure"),
                };
            }
            logic.is_button_down()
        };
        (pointer, button_down)
    }

    /// Create the virtual pointer and start its thread.
    ///
    /// Prefers `create_virtual_pointer_with_output` (manager v2) so absolute
    /// coordinates address our display only. If the manager is v1, the caller
    /// should supply a layout-bound [`AbsoluteMapping`] instead; the returned
    /// [`VirtualPointer::is_output_bound`] says which happened.
    pub fn spawn(config: PointerConfig) -> Result<Self> {
        let queue = Arc::new(PointerQueue::new(MAX_PENDING_EVENTS));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<bool>>();

        let thread_queue = Arc::clone(&queue);
        let join = std::thread::Builder::new()
            .name("od-pointer".into())
            .spawn(move || {
                if let Err(err) = run(config, Arc::clone(&thread_queue), ready_tx) {
                    tracing::error!(error = ?err, "virtual pointer thread exited with an error");
                }
                thread_queue.close();
            })
            .context("spawning the virtual pointer thread")?;

        let output_bound = match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(bound)) => bound,
            Ok(Err(err)) => {
                queue.close();
                let _ = join.join();
                return Err(err);
            }
            Err(_) => {
                queue.close();
                let _ = join.join();
                bail!("virtual pointer did not initialise within 5s");
            }
        };

        Ok(Self {
            queue,
            join: Some(join),
            output_bound,
        })
    }

    /// True when the compositor bound the pointer to our output, meaning
    /// `motion_absolute` extents are that output rather than the whole layout.
    pub fn is_output_bound(&self) -> bool {
        self.output_bound
    }

    /// Queue one wire event. Never blocks on the compositor; drops excess
    /// events when the bounded queue is full.
    pub fn send(&self, event: InputEvent) -> Result<()> {
        self.queue.push_event(event, Instant::now())
    }

    /// Replace the geometry after a rotation or encode-size change.
    pub fn reconfigure(&self, config: PointerConfig) -> Result<()> {
        self.queue.reconfigure(config)
    }

    /// Release any held button and stop any scroll. Called when the device
    /// sleeps or the session ends, so a drag is never left latched.
    pub fn release_all(&self) -> Result<()> {
        self.queue.release_all()
    }
}

impl Drop for VirtualPointer {
    fn drop(&mut self) {
        self.queue.close();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct State {
    outputs: Vec<(WlOutput, OutputIdentity)>,
    seat: Option<WlSeat>,
}

fn run(
    config: PointerConfig,
    cmd_queue: Arc<PointerQueue>,
    ready: mpsc::Sender<Result<bool>>,
) -> Result<()> {
    // `_conn` is held for the lifetime of the thread: dropping it would tear
    // the connection down under the queue.
    let (_conn, mut queue, mut state, manager) = match connect() {
        Ok(parts) => parts,
        Err(err) => {
            let _ = ready.send(Err(err));
            return Ok(());
        }
    };
    let qh = queue.handle();

    let output = state.find_output(&config.output);
    if output.is_none() {
        tracing::warn!(
            output = %config.output,
            "no wl_output with that name; the virtual pointer will address the whole layout"
        );
    }

    // v2 adds the output-bound constructor; v1 has no way to say which display.
    let output_bound = manager.version() >= 2 && output.is_some();
    let pointer = if output_bound {
        manager.create_virtual_pointer_with_output(state.seat.as_ref(), output.as_ref(), &qh, ())
    } else {
        manager.create_virtual_pointer(state.seat.as_ref(), &qh, ())
    };
    if !output_bound {
        tracing::warn!(
            manager_version = manager.version(),
            "zwlr_virtual_pointer_manager_v1 cannot bind a pointer to an output; \
             supply a layout-bound mapping so input does not land on another display"
        );
    }
    let _ = ready.send(Ok(output_bound));

    let mut logic = PointerLogic::new(config);

    loop {
        // Wake either on a new event or in time to emit the synthetic
        // `axis_stop`; without the second, a scroll never settles.
        let wait = logic
            .next_tick(Instant::now())
            .unwrap_or(Duration::from_millis(200))
            .min(Duration::from_millis(200));
        let actions = match cmd_queue.recv_timeout(wait) {
            QueueItem::Command(Command::Event(event, at)) => logic.handle(event, at),
            QueueItem::Command(Command::Reconfigure(config)) => {
                logic.reconfigure(*config, Instant::now())
            }
            QueueItem::Command(Command::ReleaseAll) => logic.release_all(Instant::now()),
            QueueItem::Timeout => logic.tick(Instant::now()),
            QueueItem::Closed => break,
        };
        apply(&pointer, &actions);
        queue
            .flush()
            .context("flushing the virtual pointer connection")?;
        // Drain anything the compositor sent so the connection cannot back up.
        queue.dispatch_pending(&mut state).ok();
    }

    let final_actions = logic.release_all(Instant::now());
    apply(&pointer, &final_actions);
    let _ = queue.flush();
    pointer.destroy();
    Ok(())
}

fn apply(pointer: &ZwlrVirtualPointerV1, actions: &[PointerAction]) {
    for action in actions {
        match *action {
            PointerAction::MotionAbsolute {
                time,
                x,
                y,
                x_extent,
                y_extent,
            } => {
                pointer.motion_absolute(time, x, y, x_extent, y_extent);
            }
            PointerAction::Button {
                time,
                button,
                pressed,
            } => {
                let state = if pressed {
                    wl_pointer::ButtonState::Pressed
                } else {
                    wl_pointer::ButtonState::Released
                };
                pointer.button(time, button, state);
            }
            PointerAction::AxisSourceFinger => {
                pointer.axis_source(wl_pointer::AxisSource::Finger);
            }
            PointerAction::Axis { time, axis, value } => {
                pointer.axis(time, axis.wl(), value);
            }
            PointerAction::AxisStop { time, axis } => {
                pointer.axis_stop(time, axis.wl());
            }
            PointerAction::Frame => pointer.frame(),
        }
    }
}

type Connected = (
    Connection,
    wayland_client::EventQueue<State>,
    State,
    ZwlrVirtualPointerManagerV1,
);

fn connect() -> Result<Connected> {
    let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).context("initialising the Wayland registry")?;
    let qh = queue.handle();

    if !has_manager(&globals) {
        bail!(
            "this compositor does not advertise zwlr_virtual_pointer_manager_v1; \
             touch and scroll injection are unavailable"
        );
    }
    let manager: ZwlrVirtualPointerManagerV1 = globals
        .bind(&qh, 1..=2, ())
        .context("binding zwlr_virtual_pointer_manager_v1")?;

    let mut state = State {
        outputs: Vec::new(),
        seat: None,
    };
    globals.contents().with_list(|list| {
        for g in list {
            match g.interface.as_str() {
                "wl_output" => {
                    let output: WlOutput =
                        globals.registry().bind(g.name, g.version.min(4), &qh, ());
                    state.outputs.push((output, OutputIdentity::default()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(globals.registry().bind(g.name, g.version.min(7), &qh, ()));
                }
                _ => {}
            }
        }
    });
    queue
        .roundtrip(&mut state)
        .context("reading wl_output identities")?;
    Ok((conn, queue, state, manager))
}

fn has_manager(globals: &GlobalList) -> bool {
    let mut found = false;
    globals.contents().with_list(|list| {
        found = list
            .iter()
            .any(|g| g.interface == "zwlr_virtual_pointer_manager_v1");
    });
    found
}

impl State {
    fn find_output(&self, name: &str) -> Option<WlOutput> {
        self.outputs
            .iter()
            .find(|(_, id)| id.matches(name))
            .map(|(o, _)| o.clone())
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_registry::Event;
        if let Event::Global {
            name,
            interface,
            version,
        } = event
            && interface == "wl_output"
        {
            let output: WlOutput = registry.bind(name, version.min(4), qh, ());
            state.outputs.push((output, OutputIdentity::default()));
        }
    }
}

impl Dispatch<WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &WlOutput,
        event: <WlOutput as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some((_, identity)) = state.outputs.iter_mut().find(|(o, _)| o == output) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => identity.name = Some(name),
            wl_output::Event::Description { description } => {
                identity.description = Some(description)
            }
            _ => {}
        }
    }
}

impl Dispatch<WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: <WlSeat as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerManagerV1,
        _: <ZwlrVirtualPointerManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrVirtualPointerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrVirtualPointerV1,
        _: <ZwlrVirtualPointerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// iPad panel at scale 2 on the verified layout.
    fn config() -> PointerConfig {
        PointerConfig::new("OD-a", (1366, 1024), (2732, 2048))
    }

    fn logic(epoch: Instant) -> PointerLogic {
        PointerLogic::with_epoch(config(), epoch)
    }

    fn motion(actions: &[PointerAction]) -> Option<(u32, u32, u32, u32)> {
        actions.iter().find_map(|a| match *a {
            PointerAction::MotionAbsolute {
                x,
                y,
                x_extent,
                y_extent,
                ..
            } => Some((x, y, x_extent, y_extent)),
            _ => None,
        })
    }

    fn buttons(actions: &[PointerAction]) -> Vec<bool> {
        actions
            .iter()
            .filter_map(|a| match *a {
                PointerAction::Button { pressed, .. } => Some(pressed),
                _ => None,
            })
            .collect()
    }

    fn axes(actions: &[PointerAction]) -> Vec<(Axis, f64)> {
        actions
            .iter()
            .filter_map(|a| match *a {
                PointerAction::Axis { axis, value, .. } => Some((axis, value)),
                _ => None,
            })
            .collect()
    }

    // -- mapping ------------------------------------------------------------

    #[test]
    fn output_bound_mapping_covers_the_whole_output() {
        let m = AbsoluteMapping::output_bound(1366, 1024);
        assert_eq!(m.map(0.0, 0.0), (0, 0));
        assert_eq!(m.map(1.0, 1.0), (1365, 1023));
        assert_eq!(m.map(0.5, 0.5), (683, 512));
        assert_eq!((m.extent_w, m.extent_h), (1366, 1024));
    }

    #[test]
    fn layout_bound_mapping_offsets_into_the_full_extent() {
        // Live layout: HDMI 0..2560, DP-1 2560..5120, ours at 5120, extent 6486.
        let m = AbsoluteMapping::layout_bound((5120, 0, 1366, 1024), (0, 0, 6486, 1440));
        assert_eq!(m.map(0.0, 0.0), (5120, 0));
        assert_eq!(m.map(1.0, 1.0), (6485, 1023));
        assert_eq!((m.extent_w, m.extent_h), (6486, 1440));
    }

    #[test]
    fn layout_bound_mapping_handles_a_negative_layout_origin() {
        // Display placed to the LEFT: layout origin is negative.
        let m = AbsoluteMapping::layout_bound((-1366, 0, 1366, 1024), (-1366, 0, 6486, 1440));
        assert_eq!(m.map(0.0, 0.0), (0, 0));
        assert_eq!(m.map(1.0, 0.0), (1365, 0));
    }

    #[test]
    fn out_of_range_coordinates_are_clamped_inside_our_output() {
        let m = AbsoluteMapping::layout_bound((5120, 0, 1366, 1024), (0, 0, 6486, 1440));
        // A touch reported slightly off the edge must not land on DP-1.
        assert_eq!(m.map(-0.2, 0.5), (5120, 512));
        assert_eq!(m.map(1.5, 1.5), (6485, 1023));
    }

    // -- touch --------------------------------------------------------------

    #[test]
    fn a_tap_is_motion_press_frame_then_motion_release_frame() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let down = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.25,
                y: 0.5,
            },
            t0,
        );
        assert_eq!(motion(&down), Some((341, 512, 1366, 1024)));
        assert_eq!(buttons(&down), vec![true]);
        assert_eq!(down.last(), Some(&PointerAction::Frame));
        assert!(l.is_button_down());

        let up = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Ended,
                x: 0.25,
                y: 0.5,
            },
            t0,
        );
        assert_eq!(buttons(&up), vec![false]);
        assert!(!l.is_button_down());
    }

    #[test]
    fn a_drag_moves_without_repeating_the_button() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.1,
                y: 0.1,
            },
            t0,
        );
        let moved = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Moved,
                x: 0.2,
                y: 0.2,
            },
            t0,
        );
        assert!(buttons(&moved).is_empty(), "a drag must not re-press");
        assert!(motion(&moved).is_some());
        assert!(l.is_button_down());
    }

    #[test]
    fn cancelled_always_releases() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.5,
                y: 0.5,
            },
            t0,
        );
        let cancelled = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Cancelled,
                x: 0.5,
                y: 0.5,
            },
            t0,
        );
        assert_eq!(buttons(&cancelled), vec![false]);
        assert!(!l.is_button_down());
    }

    #[test]
    fn a_duplicate_began_does_not_double_press() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.5,
                y: 0.5,
            },
            t0,
        );
        let again = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.5,
                y: 0.5,
            },
            t0,
        );
        assert!(buttons(&again).is_empty());
    }

    #[test]
    fn an_ended_without_a_began_does_not_release() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let up = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Ended,
                x: 0.5,
                y: 0.5,
            },
            t0,
        );
        assert!(buttons(&up).is_empty());
    }

    // -- pencil -------------------------------------------------------------

    #[test]
    fn pencil_follows_the_same_pointer_path_as_a_finger() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let down = l.handle(
            InputEvent::Pencil {
                phase: PencilPhase::Down,
                x: 0.5,
                y: 0.5,
                pressure: 0.7,
            },
            t0,
        );
        assert_eq!(buttons(&down), vec![true]);
        let up = l.handle(
            InputEvent::Pencil {
                phase: PencilPhase::Up,
                x: 0.5,
                y: 0.5,
                pressure: 0.0,
            },
            t0,
        );
        assert_eq!(buttons(&up), vec![false]);
    }

    #[test]
    fn pencil_hover_moves_without_pressing() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let hover = l.handle(
            InputEvent::Pencil {
                phase: PencilPhase::Hover,
                x: 0.9,
                y: 0.1,
                pressure: 0.0,
            },
            t0,
        );
        assert!(buttons(&hover).is_empty());
        assert!(motion(&hover).is_some());
        assert!(!l.is_button_down());
    }

    #[test]
    fn proximity_never_changes_the_button() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let enter = l.handle(
            InputEvent::Proximity {
                entering: true,
                x: 0.3,
                y: 0.3,
            },
            t0,
        );
        assert!(buttons(&enter).is_empty());
        assert!(motion(&enter).is_some());
        let leave = l.handle(
            InputEvent::Proximity {
                entering: false,
                x: 0.3,
                y: 0.3,
            },
            t0,
        );
        assert!(leave.is_empty());
    }

    // -- scroll -------------------------------------------------------------

    #[test]
    fn scroll_converts_video_pixels_to_logical_units_and_inverts() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        // 2732x2048 video, 1366x1024 logical: scale 0.5 on both axes.
        assert_eq!(l.config().scroll_scale(), (0.5, 0.5));
        let actions = l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t0);
        assert_eq!(axes(&actions), vec![(Axis::Vertical, -50.0)]);
        assert!(actions.contains(&PointerAction::AxisSourceFinger));
        assert_eq!(actions.last(), Some(&PointerAction::Frame));
    }

    #[test]
    fn reduced_encode_resolution_scrolls_the_same_distance() {
        // The stream is halved by maxEncodeWide/High; the receiver's pixel
        // deltas are against the smaller video, so the scale doubles.
        let t0 = Instant::now();
        let mut reduced =
            PointerLogic::with_epoch(PointerConfig::new("OD-a", (1366, 1024), (1366, 1024)), t0);
        assert_eq!(reduced.config().scroll_scale(), (1.0, 1.0));
        let actions = reduced.handle(InputEvent::Scroll { dx: 0.0, dy: 50.0 }, t0);
        // 50 px of a 1366-wide video == 100 px of a 2732-wide one: same result.
        assert_eq!(axes(&actions), vec![(Axis::Vertical, -50.0)]);
    }

    #[test]
    fn horizontal_and_vertical_scroll_ride_in_one_frame() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let actions = l.handle(InputEvent::Scroll { dx: 20.0, dy: 40.0 }, t0);
        assert_eq!(
            axes(&actions),
            vec![(Axis::Vertical, -20.0), (Axis::Horizontal, -10.0)]
        );
        assert_eq!(
            actions
                .iter()
                .filter(|a| **a == PointerAction::Frame)
                .count(),
            1
        );
    }

    #[test]
    fn natural_sign_can_be_turned_off() {
        let t0 = Instant::now();
        let mut l = PointerLogic::with_epoch(
            PointerConfig {
                invert_scroll: false,
                ..config()
            },
            t0,
        );
        assert_eq!(
            axes(&l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t0)),
            vec![(Axis::Vertical, 50.0)]
        );
    }

    #[test]
    fn sub_pixel_scroll_is_dropped() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        assert!(
            l.handle(InputEvent::Scroll { dx: 0.0, dy: 0.001 }, t0)
                .is_empty()
        );
    }

    #[test]
    fn axis_stop_fires_after_a_hundred_quiet_milliseconds() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t0);

        assert!(
            l.tick(t0 + Duration::from_millis(50)).is_empty(),
            "too early to stop"
        );
        let stopped = l.tick(t0 + Duration::from_millis(100));
        assert_eq!(
            stopped,
            vec![
                PointerAction::AxisStop {
                    time: 100,
                    axis: Axis::Vertical
                },
                PointerAction::Frame
            ]
        );
        // Only once.
        assert!(l.tick(t0 + Duration::from_millis(300)).is_empty());
    }

    #[test]
    fn every_delta_resets_the_stop_timer() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t0);
        let t1 = t0 + Duration::from_millis(80);
        l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t1);
        assert!(
            l.tick(t0 + Duration::from_millis(120)).is_empty(),
            "the second delta pushed the deadline out"
        );
        assert!(!l.tick(t1 + Duration::from_millis(100)).is_empty());
    }

    #[test]
    fn both_axes_are_stopped_when_both_scrolled() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(InputEvent::Scroll { dx: 20.0, dy: 40.0 }, t0);
        let stopped = l.tick(t0 + SCROLL_STOP_AFTER);
        assert_eq!(
            stopped
                .iter()
                .filter(|a| matches!(a, PointerAction::AxisStop { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn next_tick_reports_the_remaining_wait() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        assert_eq!(l.next_tick(t0), None, "no wait needed while not scrolling");
        l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t0);
        assert_eq!(
            l.next_tick(t0 + Duration::from_millis(40)),
            Some(Duration::from_millis(60))
        );
        assert_eq!(
            l.next_tick(t0 + Duration::from_millis(400)),
            Some(Duration::ZERO)
        );
    }

    // -- timestamps and lifecycle ------------------------------------------

    #[test]
    fn timestamps_are_monotonic_milliseconds_not_wall_clock() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        let a = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.0,
                y: 0.0,
            },
            t0,
        );
        let b = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Moved,
                x: 0.1,
                y: 0.1,
            },
            t0 + Duration::from_millis(1234),
        );
        let time_of = |actions: &[PointerAction]| {
            actions.iter().find_map(|x| match *x {
                PointerAction::MotionAbsolute { time, .. } => Some(time),
                _ => None,
            })
        };
        assert_eq!(time_of(&a), Some(0));
        assert_eq!(time_of(&b), Some(1234));
    }

    #[test]
    fn release_all_clears_a_held_button_and_a_live_scroll() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 0.5,
                y: 0.5,
            },
            t0,
        );
        l.handle(InputEvent::Scroll { dx: 0.0, dy: 100.0 }, t0);
        let actions = l.release_all(t0 + Duration::from_millis(10));
        assert_eq!(buttons(&actions), vec![false]);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, PointerAction::AxisStop { .. }))
        );
        assert!(
            l.release_all(t0 + Duration::from_millis(20)).is_empty(),
            "idempotent"
        );
    }

    #[test]
    fn reconfigure_releases_before_changing_geometry() {
        let t0 = Instant::now();
        let mut l = logic(t0);
        l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Began,
                x: 1.0,
                y: 1.0,
            },
            t0,
        );
        // Rotation: the panel is now portrait.
        let rotated = PointerConfig::new("OD-a", (1024, 1366), (2048, 2732));
        let actions = l.reconfigure(rotated, t0 + Duration::from_millis(5));
        assert_eq!(
            buttons(&actions),
            vec![false],
            "a drag must not survive a rotation"
        );
        let after = l.handle(
            InputEvent::Touch {
                phase: TouchPhase::Moved,
                x: 1.0,
                y: 1.0,
            },
            t0,
        );
        assert_eq!(motion(&after), Some((1023, 1365, 1024, 1366)));
    }

    #[test]
    fn zero_video_size_does_not_divide_by_zero() {
        let c = PointerConfig::new("OD-a", (1366, 1024), (0, 0));
        assert_eq!(c.scroll_scale(), (1.0, 1.0));
    }

    #[test]
    fn a_one_pixel_output_does_not_underflow() {
        let m = AbsoluteMapping::output_bound(1, 1);
        assert_eq!(m.map(1.0, 1.0), (0, 0));
    }

    #[test]
    fn pointer_overflow_releases_a_held_pencil() {
        let queue = PointerQueue::new(MAX_PENDING_EVENTS);
        let now = Instant::now();
        let mut logic = logic(now);
        let pencil = |phase| InputEvent::Pencil {
            phase,
            x: 0.5,
            y: 0.5,
            pressure: 0.5,
        };
        queue.push_event(pencil(PencilPhase::Down), now).unwrap();
        let QueueItem::Command(Command::Event(down, at)) = queue.recv_timeout(Duration::ZERO)
        else {
            panic!("expected a press");
        };
        logic.handle(down, at);
        assert!(logic.is_button_down());

        for _ in 1..MAX_PENDING_EVENTS {
            queue.push_event(pencil(PencilPhase::Move), now).unwrap();
        }
        // A queued down must not replay after the reset.
        queue.push_event(pencil(PencilPhase::Down), now).unwrap();
        queue.push_event(pencil(PencilPhase::Up), now).unwrap();
        assert_eq!(queue.state.lock().unwrap().dropped_events, 1);
        while let QueueItem::Command(command) = queue.recv_timeout(Duration::ZERO) {
            match command {
                Command::Event(event, at) => logic.handle(event, at),
                Command::ReleaseAll => logic.release_all(now),
                Command::Reconfigure(_) => panic!("unexpected reconfigure"),
            };
        }
        assert!(!logic.is_button_down());
    }

    #[test]
    fn pointer_queue_drops_excess_events_and_preserves_control_commands() {
        let queue = Arc::new(PointerQueue::new(MAX_PENDING_EVENTS));
        let now = Instant::now();
        for i in 0..(MAX_PENDING_EVENTS + 100) {
            queue
                .push_event(
                    InputEvent::Touch {
                        phase: TouchPhase::Moved,
                        x: (i % 100) as f64 / 100.0,
                        y: 0.5,
                    },
                    now,
                )
                .unwrap();
        }
        {
            let state = queue.state.lock().unwrap();
            assert_eq!(state.events.len(), MAX_PENDING_EVENTS);
            assert_eq!(state.dropped_events, 100);
        }

        // Control commands must never be dropped even when the queue is full.
        let new_cfg = PointerConfig::new("HEADLESS-2", (1024, 1366), (2048, 2732));
        queue.reconfigure(new_cfg.clone()).unwrap();
        queue.release_all().unwrap();

        match queue.recv_timeout(Duration::from_millis(10)) {
            QueueItem::Command(Command::Reconfigure(cfg)) => {
                assert_eq!(cfg.output, "HEADLESS-2");
                assert_eq!(cfg.logical_size, (1024, 1366));
            }
            _ => panic!("expected reconfigure command"),
        }
        assert!(matches!(
            queue.recv_timeout(Duration::from_millis(10)),
            QueueItem::Command(Command::ReleaseAll)
        ));

        // Closing wakes a blocked receiver immediately and rejects new sends.
        let waiter_queue = Arc::clone(&queue);
        let waiter = std::thread::spawn(move || waiter_queue.recv_timeout(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_millis(20));
        queue.close();
        assert!(matches!(waiter.join().unwrap(), QueueItem::Closed));
        assert!(
            queue
                .push_event(
                    InputEvent::Touch {
                        phase: TouchPhase::Ended,
                        x: 0.0,
                        y: 0.0,
                    },
                    now,
                )
                .is_err()
        );
        assert!(queue.reconfigure(new_cfg).is_err());
        assert!(queue.release_all().is_err());
    }

    /// Does Hyprland honour `create_virtual_pointer_with_output`?
    ///
    /// The plan makes this an explicit M6 question: if the compositor ignores
    /// the output binding, the daemon must fall back to a layout-bound
    /// mapping or input lands on the wrong display. This answers it by
    /// injecting motion onto a real headless output and reading the shared
    /// seat cursor back with `hyprctl cursorpos`.
    ///
    /// Moves the user's cursor for a moment; restores nothing, because the
    /// compositor has no "put it back" request and the next mouse movement
    /// does it anyway.
    #[tokio::test]
    #[ignore = "requires a live Hyprland session; moves the shared seat cursor"]
    async fn live_pointer_maps_onto_the_output() {
        use crate::compositor::Compositor;
        use crate::compositor::hypr::HyprCompositor;
        use crate::compositor::hypr::ctl::Hyprctl;
        use crate::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};

        let hypr = HyprCompositor::connect().await.expect("connect");
        let spec = plan(
            &PanelSize::new(2732, 2048, 2.0),
            &LayoutPrefs::new("OD-inputtest"),
            &hypr.monitors().await.unwrap(),
            None,
        );
        let handle = hypr.create(&spec).await.expect("create");
        let (lw, lh) = handle.spec.logical_size();
        let (ox, oy) = (handle.spec.x, handle.spec.y);

        let pointer = VirtualPointer::spawn(PointerConfig::new(
            &handle.name,
            (lw as u32, lh as u32),
            (2732, 2048),
        ))
        .expect("create the virtual pointer");
        eprintln!("output_bound = {}", pointer.is_output_bound());

        // `hyprctl cursorpos` reports the *shared seat* cursor, which the
        // user's real mouse also drives. Every sample is therefore taken
        // immediately after our own motion, and the assertions are about which
        // output the cursor is on rather than an exact pixel.
        let _ctl = Hyprctl::from_env().unwrap();
        let cursorpos = || {
            let out = std::process::Command::new("hyprctl")
                .arg("cursorpos")
                .output()
                .expect("hyprctl cursorpos");
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let (x, y) = text.split_once(',').unwrap_or(("-1", "-1"));
            (
                x.trim().parse::<i32>().unwrap_or(-1),
                y.trim().parse::<i32>().unwrap_or(-1),
            )
        };
        let inside = |x: i32, y: i32| x >= ox && x < ox + lw && y >= oy && y < oy + lh;

        let mut samples = Vec::new();
        for (nx, ny) in [(0.25_f64, 0.25_f64), (0.75, 0.75)] {
            pointer
                .send(InputEvent::Touch {
                    phase: TouchPhase::Moved,
                    x: nx,
                    y: ny,
                })
                .unwrap();
            tokio::time::sleep(Duration::from_millis(250)).await;
            let (cx, cy) = cursorpos();
            eprintln!("({nx},{ny}) -> cursor {cx},{cy} (output box {ox},{oy} {lw}x{lh})");
            samples.push((nx, cx, cy));
        }

        // Scrolling emits axis events only; it must never produce motion.
        pointer
            .send(InputEvent::Scroll { dx: 0.0, dy: 120.0 })
            .unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let (sx, sy) = cursorpos();
        eprintln!("after scroll: cursor {sx},{sy}");

        drop(pointer);
        hypr.remove(&handle).await.expect("remove");

        for (n, x, y) in &samples {
            assert!(
                inside(*x, *y),
                "motion_absolute at n={n} landed at {x},{y}, outside the output box \
                 {ox},{oy} {lw}x{lh}: this compositor needs a layout-bound mapping"
            );
        }
        assert!(
            samples[1].1 > samples[0].1,
            "0.75 must map right of 0.25 ({} vs {})",
            samples[1].1,
            samples[0].1
        );
        assert!(
            inside(sx, sy),
            "scrolling moved the cursor off the display: {sx},{sy}"
        );
    }
}
