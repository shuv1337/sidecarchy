//! `ext-image-copy-capture-v1` backend (PLAN D2, primary path).
//!
//! Flow, once per session:
//!
//! ```text
//! ext_output_image_capture_source_manager_v1.create_source(wl_output)
//! ext_image_copy_capture_manager_v1.create_session(source, paint_cursors?)
//!   <- buffer_size / shm_format ... done
//! loop:
//!   session.create_frame -> frame.attach_buffer -> frame.damage_buffer -> frame.capture
//!   <- transform / damage / presentation_time / ready
//! ```
//!
//! Two failure modes matter and both are handled by rebuilding rather than
//! erroring out, because the plan's rotation path deliberately changes the
//! output's mode underneath a live session:
//!
//! * `frame.failed(buffer_constraints)` — the buffer parameters changed; wait
//!   for the next `session.done` and reallocate.
//! * `session.stopped` or `frame.failed(stopped)` — tear the session down and
//!   build a new one from the source.
//!
//! The output is selected **by `wl_output` name**, which on Hyprland is the
//! monitor name, so this never captures the wrong display and never needs a
//! picker.

use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use wayland_client::globals::{GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_output::WlOutput, wl_registry::WlRegistry, wl_shm::WlShm,
    wl_shm_pool::WlShmPool,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, protocol::wl_output, protocol::wl_shm,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};

use super::shm::{ShmBuffer, bytes_per_pixel};
use super::{CaptureConfig, CaptureSink, PixelFormat, RawFrame};
use crate::compositor::Transform;

/// A `wl_output` we have bound, with whatever identity the compositor sent.
#[derive(Debug, Default, Clone)]
pub struct OutputIdentity {
    pub name: Option<String>,
    pub description: Option<String>,
}

impl OutputIdentity {
    /// Match by `wl_output.name` first, then by a description containing the
    /// name, so a compositor without `wl_output` v4 still works.
    pub fn matches(&self, wanted: &str) -> bool {
        if let Some(name) = &self.name {
            return name == wanted;
        }
        self.description
            .as_deref()
            .is_some_and(|d| d.contains(wanted))
    }
}

/// True when the compositor advertises both globals this backend needs.
///
/// Used by [`super::Backend::Auto`] to decide without paying for a full
/// session setup.
pub fn globals_available() -> Result<bool> {
    let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
    let (globals, _queue) =
        registry_queue_init::<ProbeState>(&conn).context("initialising the Wayland registry")?;
    Ok(has_globals(&globals))
}

fn has_globals(globals: &GlobalList) -> bool {
    let mut source_manager = false;
    let mut copy_manager = false;
    globals.contents().with_list(|list| {
        for g in list {
            match g.interface.as_str() {
                "ext_output_image_capture_source_manager_v1" => source_manager = true,
                "ext_image_copy_capture_manager_v1" => copy_manager = true,
                _ => {}
            }
        }
    });
    source_manager && copy_manager
}

struct ProbeState;
impl Dispatch<WlRegistry, GlobalListContents> for ProbeState {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

/// What the session told us about the buffers it wants.
#[derive(Clone, Debug, Default, PartialEq)]
struct BufferConstraints {
    width: u32,
    height: u32,
    shm_formats: Vec<wl_shm::Format>,
}

impl BufferConstraints {
    /// Pick the first format we can actually decode, preferring the opaque
    /// 32-bit ones the compositor is most likely to render natively.
    fn choose_format(&self) -> Option<wl_shm::Format> {
        const PREFERRED: [wl_shm::Format; 4] = [
            wl_shm::Format::Xrgb8888,
            wl_shm::Format::Argb8888,
            wl_shm::Format::Xbgr8888,
            wl_shm::Format::Abgr8888,
        ];
        PREFERRED
            .into_iter()
            .find(|f| self.shm_formats.contains(f))
            .or_else(|| {
                self.shm_formats
                    .iter()
                    .copied()
                    .find(|f| bytes_per_pixel(*f).is_some())
            })
    }

    fn is_usable(&self) -> bool {
        self.width > 0 && self.height > 0 && self.choose_format().is_some()
    }
}

/// Outcome of the last frame the compositor reported on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameOutcome {
    Pending,
    Ready,
    /// Buffer parameters changed; reallocate after the next `done`.
    Reconfigure,
    /// The session is finished; rebuild it.
    Stopped,
    /// Unknown failure; rebuild the session.
    Failed,
}

struct State {
    shm: WlShm,
    outputs: Vec<(WlOutput, OutputIdentity)>,
    constraints: BufferConstraints,
    /// Set on `session.done`, cleared once acted on.
    constraints_dirty: bool,
    session_stopped: bool,

    outcome: FrameOutcome,
    frame_transform: Transform,
    /// Damage rectangles reported for the current frame. An empty list after a
    /// `ready` means "no damage reported", which we treat as full damage.
    damaged: bool,
}

impl State {
    fn find_output(&self, name: &str) -> Option<WlOutput> {
        self.outputs
            .iter()
            .find(|(_, id)| id.matches(name))
            .map(|(o, _)| o.clone())
    }
}

/// Run the ext-image-copy capture loop until stopped.
pub(crate) fn run(
    config: CaptureConfig,
    mut sink: CaptureSink,
    ready: std::sync::mpsc::Sender<Result<super::Backend>>,
) -> Result<()> {
    let setup = match setup(&config) {
        Ok(setup) => setup,
        Err(err) => {
            let _ = ready.send(Err(err));
            return Ok(());
        }
    };
    let _ = ready.send(Ok(super::Backend::ExtImageCopy));
    capture_loop(config, setup, &mut sink)
}

struct Setup {
    conn: Connection,
    queue: wayland_client::EventQueue<State>,
    state: State,
    copy_manager: ExtImageCopyCaptureManagerV1,
    source: ExtImageCaptureSourceV1,
}

fn setup(config: &CaptureConfig) -> Result<Setup> {
    let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).context("initialising the Wayland registry")?;
    let qh = queue.handle();

    if !has_globals(&globals) {
        bail!(
            "this compositor does not advertise ext-image-copy-capture-v1; \
             run with --capture-backend wlr-screencopy"
        );
    }

    let shm: WlShm = globals
        .bind(&qh, 1..=2, ())
        .context("binding wl_shm (required for CPU capture)")?;
    let source_manager: ExtOutputImageCaptureSourceManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .context("binding ext_output_image_capture_source_manager_v1")?;
    let copy_manager: ExtImageCopyCaptureManagerV1 = globals
        .bind(&qh, 1..=1, ())
        .context("binding ext_image_copy_capture_manager_v1")?;

    let mut state = State {
        shm,
        outputs: Vec::new(),
        constraints: BufferConstraints::default(),
        constraints_dirty: false,
        session_stopped: false,
        outcome: FrameOutcome::Pending,
        frame_transform: Transform::Normal,
        damaged: false,
    };

    // Bind every advertised output; names arrive on the following roundtrip.
    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == "wl_output" {
                let version = g.version.min(4);
                let output: WlOutput = globals.registry().bind(g.name, version, &qh, ());
                state.outputs.push((output, OutputIdentity::default()));
            }
        }
    });
    queue
        .roundtrip(&mut state)
        .context("reading wl_output identities")?;

    let output = state.find_output(&config.output).ok_or_else(|| {
        anyhow!(
            "no wl_output named {:?} (known: {})",
            config.output,
            state
                .outputs
                .iter()
                .filter_map(|(_, id)| id.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;

    let source = source_manager.create_source(&output, &qh, ());
    Ok(Setup {
        conn,
        queue,
        state,
        copy_manager,
        source,
    })
}

fn capture_loop(config: CaptureConfig, setup: Setup, sink: &mut CaptureSink) -> Result<()> {
    let Setup {
        conn,
        mut queue,
        mut state,
        copy_manager,
        source,
    } = setup;
    let qh = queue.handle();

    let options = if config.show_cursor {
        ext_image_copy_capture_manager_v1::Options::PaintCursors
    } else {
        ext_image_copy_capture_manager_v1::Options::empty()
    };

    let mut buffer: Option<ShmBuffer> = None;

    'session: while !sink.should_stop() {
        state.constraints = BufferConstraints::default();
        state.constraints_dirty = false;
        state.session_stopped = false;
        buffer = None;

        let session = copy_manager.create_session(&source, options, &qh, ());
        // The compositor answers with buffer_size/shm_format/done.
        if let Err(err) = wait_for(&conn, &mut queue, &mut state, sink, |s| {
            s.constraints_dirty || s.session_stopped
        }) {
            session.destroy();
            return Err(err);
        }

        loop {
            if sink.should_stop() {
                session.destroy();
                return Ok(());
            }
            if state.session_stopped {
                tracing::info!("capture session stopped by the compositor; rebuilding");
                session.destroy();
                // A stopped session usually means the output was reconfigured;
                // give the compositor a moment before trying again.
                std::thread::sleep(Duration::from_millis(100));
                continue 'session;
            }

            if state.constraints_dirty {
                state.constraints_dirty = false;
                if !state.constraints.is_usable() {
                    tracing::warn!(
                        constraints = ?state.constraints,
                        "capture session offered no usable shm format; retrying"
                    );
                    session.destroy();
                    std::thread::sleep(Duration::from_millis(250));
                    continue 'session;
                }
                buffer = None;
            }

            let constraints = state.constraints.clone();
            if !constraints.is_usable() {
                if wait_for(&conn, &mut queue, &mut state, sink, |s| {
                    s.constraints_dirty || s.session_stopped
                })
                .is_err()
                {
                    session.destroy();
                    return Ok(());
                }
                continue;
            }

            let format = constraints
                .choose_format()
                .expect("usable implies a format");
            let stride = constraints.width * bytes_per_pixel(format).unwrap_or(4);
            if buffer
                .as_ref()
                .is_none_or(|b| !b.matches(constraints.width, constraints.height, stride, format))
            {
                buffer = Some(
                    ShmBuffer::new(
                        &state.shm,
                        &qh,
                        constraints.width,
                        constraints.height,
                        stride,
                        format,
                    )
                    .context("allocating the capture buffer")?,
                );
                tracing::debug!(
                    width = constraints.width,
                    height = constraints.height,
                    stride,
                    ?format,
                    "capture buffer allocated"
                );
            }
            let shm_buffer = buffer.as_ref().expect("just allocated");

            // Frame pacing: sleep before asking rather than after receiving, so
            // the compositor is never made to render a frame we will discard.
            if let Some(delay) = sink.pacing_delay() {
                std::thread::sleep(delay);
                if sink.should_stop() {
                    session.destroy();
                    return Ok(());
                }
            }

            state.outcome = FrameOutcome::Pending;
            state.damaged = false;
            let frame = session.create_frame(&qh, ());
            frame.attach_buffer(shm_buffer.wl_buffer());
            // Ask for everything: we re-encode whole frames, so partial damage
            // would only complicate the copy for no gain at this milestone.
            frame.damage_buffer(0, 0, constraints.width as i32, constraints.height as i32);
            frame.capture();

            let waited = wait_for(&conn, &mut queue, &mut state, sink, |s| {
                s.outcome != FrameOutcome::Pending || s.session_stopped
            });
            let outcome = state.outcome;
            frame.destroy();
            if waited.is_err() {
                session.destroy();
                return Ok(());
            }

            match outcome {
                FrameOutcome::Ready => {
                    let raw = copy_out(shm_buffer, state.frame_transform)?;
                    sink.publish(raw);
                }
                FrameOutcome::Reconfigure => {
                    tracing::debug!("capture buffer constraints changed; reallocating");
                    buffer = None;
                    // `done` follows; loop round and pick the new constraints up.
                }
                FrameOutcome::Stopped => {
                    session.destroy();
                    continue 'session;
                }
                FrameOutcome::Failed => {
                    tracing::warn!("capture frame failed; rebuilding the session");
                    session.destroy();
                    std::thread::sleep(Duration::from_millis(100));
                    continue 'session;
                }
                FrameOutcome::Pending => {
                    session.destroy();
                    return Ok(());
                }
            }
        }
    }
    drop(buffer);
    source.destroy();
    copy_manager.destroy();
    Ok(())
}

/// Copy the mapped buffer into an owned frame.
fn copy_out(buffer: &ShmBuffer, transform: Transform) -> Result<RawFrame> {
    let format = PixelFormat::from_wl(buffer.format).ok_or_else(|| {
        anyhow!(
            "compositor delivered an unsupported format {:?}",
            buffer.format
        )
    })?;
    Ok(RawFrame {
        width: buffer.width,
        height: buffer.height,
        stride: buffer.stride,
        format,
        transform,
        data: buffer.as_slice().to_vec(),
        captured_at: Instant::now(),
        sequence: 0,
    })
}

/// Block on the Wayland queue until `done` is satisfied or the sink stops.
///
/// Returns `Err` only when the caller should unwind (sink stopped or the
/// connection died); protocol-level problems are reported through `State`.
fn wait_for<F>(
    conn: &Connection,
    queue: &mut wayland_client::EventQueue<State>,
    state: &mut State,
    sink: &CaptureSink,
    done: F,
) -> Result<()>
where
    F: Fn(&State) -> bool,
{
    // A bounded wait keeps a wedged compositor from hanging the thread forever
    // and lets `should_stop` be observed.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if done(state) {
            return Ok(());
        }
        if sink.should_stop() {
            bail!("capture stopped");
        }
        queue.flush().context("flushing the Wayland connection")?;
        let Some(guard) = queue.prepare_read() else {
            queue
                .dispatch_pending(state)
                .context("dispatching Wayland events")?;
            continue;
        };
        // Poll the connection fd so the loop can notice `should_stop`.
        match poll_readable(conn, Duration::from_millis(50))? {
            true => {
                guard.read().context("reading Wayland events")?;
            }
            false => drop(guard),
        }
        queue
            .dispatch_pending(state)
            .context("dispatching Wayland events")?;
        if !done(state) && Instant::now() > deadline {
            // Not fatal: a damage-driven capture legitimately produces nothing
            // on a static desktop, so extend and keep waiting.
            if state.outcome == FrameOutcome::Pending && !state.session_stopped {
                continue;
            }
            return Ok(());
        }
    }
}

fn poll_readable(conn: &Connection, timeout: Duration) -> Result<bool> {
    use std::os::fd::AsRawFd;
    let fd = conn.as_fd().as_raw_fd();
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `pfd` is a single valid pollfd for the lifetime of the call.
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout.as_millis() as libc::c_int) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err).context("polling the Wayland connection");
    }
    Ok(rc > 0 && pfd.revents & libc::POLLIN != 0)
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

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
        // Outputs can appear after we started, e.g. when the daemon races the
        // compositor's own announcement of the output it just created.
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

impl Dispatch<WlShm, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlShm,
        _: <WlShm as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShmPool, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlShmPool,
        _: <WlShmPool as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlBuffer, ()> for State {
    fn event(
        _: &mut Self,
        _: &WlBuffer,
        _: <WlBuffer as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtOutputImageCaptureSourceManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtOutputImageCaptureSourceManagerV1,
        _: <ExtOutputImageCaptureSourceManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCaptureSourceV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtImageCaptureSourceV1,
        _: <ExtImageCaptureSourceV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ExtImageCopyCaptureManagerV1,
        _: <ExtImageCopyCaptureManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: <ExtImageCopyCaptureSessionV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_session_v1::Event;
        match event {
            Event::BufferSize { width, height } => {
                state.constraints.width = width;
                state.constraints.height = height;
            }
            Event::ShmFormat {
                format: WEnum::Value(format),
            } => {
                state.constraints.shm_formats.push(format);
            }
            // DMA-BUF is a later milestone (PLAN D5); ignoring these keeps the
            // shm path authoritative.
            Event::DmabufDevice { .. } | Event::DmabufFormat { .. } => {}
            Event::Done => state.constraints_dirty = true,
            Event::Stopped => state.session_stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: <ExtImageCopyCaptureFrameV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use ext_image_copy_capture_frame_v1::{Event, FailureReason};
        match event {
            Event::Transform {
                transform: WEnum::Value(t),
            } => {
                state.frame_transform = Transform::from_u32(u32::from(t));
            }
            Event::Damage { .. } => state.damaged = true,
            Event::PresentationTime { .. } => {}
            Event::Ready => state.outcome = FrameOutcome::Ready,
            Event::Failed { reason } => {
                state.outcome = match reason {
                    WEnum::Value(FailureReason::BufferConstraints) => FrameOutcome::Reconfigure,
                    WEnum::Value(FailureReason::Stopped) => FrameOutcome::Stopped,
                    _ => FrameOutcome::Failed,
                };
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_matches_by_name_first() {
        let id = OutputIdentity {
            name: Some("OD-1a2b".into()),
            description: Some("something else".into()),
        };
        assert!(id.matches("OD-1a2b"));
        assert!(!id.matches("OD-other"));
        assert!(!id.matches("something else"), "name wins when present");
    }

    #[test]
    fn output_falls_back_to_description_without_wl_output_v4() {
        let id = OutputIdentity {
            name: None,
            description: Some("OD-1a2b headless".into()),
        };
        assert!(id.matches("OD-1a2b"));
        assert!(!OutputIdentity::default().matches("OD-1a2b"));
    }

    #[test]
    fn format_choice_prefers_opaque_xrgb() {
        let c = BufferConstraints {
            width: 2732,
            height: 2048,
            shm_formats: vec![wl_shm::Format::Abgr8888, wl_shm::Format::Xrgb8888],
        };
        assert_eq!(c.choose_format(), Some(wl_shm::Format::Xrgb8888));
        assert!(c.is_usable());
    }

    #[test]
    fn format_choice_accepts_any_known_32bit() {
        let c = BufferConstraints {
            width: 16,
            height: 16,
            shm_formats: vec![wl_shm::Format::Bgra8888],
        };
        assert_eq!(c.choose_format(), Some(wl_shm::Format::Bgra8888));
    }

    #[test]
    fn constraints_without_a_usable_format_are_rejected() {
        let c = BufferConstraints {
            width: 100,
            height: 100,
            shm_formats: vec![wl_shm::Format::Rgb565],
        };
        assert_eq!(c.choose_format(), None);
        assert!(!c.is_usable());
    }

    #[test]
    fn zero_sized_constraints_are_rejected() {
        let c = BufferConstraints {
            width: 0,
            height: 1080,
            shm_formats: vec![wl_shm::Format::Xrgb8888],
        };
        assert!(!c.is_usable());
    }
}
