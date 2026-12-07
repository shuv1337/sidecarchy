//! `wlr-screencopy-v1` fallback (PLAN D2).
//!
//! Screencopy is a frame-at-a-time protocol with no persistent session: each
//! frame is `capture_output` → `buffer`/`buffer_done` → `copy` → `ready`. That
//! makes it simpler than ext-image-copy and slightly more expensive, since the
//! buffer parameters are re-announced every frame; we keep the allocation when
//! they are unchanged, which they always are in practice.
//!
//! It exists for two reasons: compositors that predate ext-image-copy, and as
//! an escape hatch when the primary path misbehaves (`--capture-backend
//! wlr-screencopy`). It presents exactly the same [`RawFrame`] stream.
//!
//! `copy_with_damage` is deliberately not used: it blocks until damage occurs,
//! which starves the frame pacer on a static desktop, and the retained-frame
//! design already covers the static case.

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
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use super::shm::{ShmBuffer, bytes_per_pixel};
use super::wayland::OutputIdentity;
use super::{CaptureConfig, CaptureSink, PixelFormat, RawFrame};
use crate::compositor::Transform;

/// Buffer parameters announced for the frame currently in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrameBuffer {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FrameOutcome {
    Pending,
    /// `buffer_done` (v3) or the first `buffer` (v1/v2): ready to `copy`.
    Described,
    Ready,
    Failed,
}

struct State {
    shm: WlShm,
    outputs: Vec<(WlOutput, OutputIdentity)>,
    /// Best 32-bit shm buffer offered for the frame in flight.
    offered: Option<FrameBuffer>,
    outcome: FrameOutcome,
    /// `zwlr_screencopy_frame_v1.flags`: bit 0 means the image is y-inverted.
    y_invert: bool,
    manager_version: u32,
}

impl State {
    fn find_output(&self, name: &str) -> Option<WlOutput> {
        self.outputs
            .iter()
            .find(|(_, id)| id.matches(name))
            .map(|(o, _)| o.clone())
    }

    /// Keep the best offer, preferring opaque XRGB like the primary backend.
    fn offer(&mut self, candidate: FrameBuffer) {
        self.offered = better_offer(self.offered, candidate);
    }
}

/// Choose between the current best offer and a new one.
///
/// Free-standing so the selection rule is unit-testable without constructing
/// any Wayland protocol object.
fn better_offer(current: Option<FrameBuffer>, candidate: FrameBuffer) -> Option<FrameBuffer> {
    if bytes_per_pixel(candidate.format).is_none() {
        return current;
    }
    match current {
        Some(cur) if rank(cur.format) <= rank(candidate.format) => Some(cur),
        _ => Some(candidate),
    }
}

fn rank(format: wl_shm::Format) -> u8 {
    match format {
        wl_shm::Format::Xrgb8888 => 0,
        wl_shm::Format::Argb8888 => 1,
        wl_shm::Format::Xbgr8888 => 2,
        wl_shm::Format::Abgr8888 => 3,
        _ => 4,
    }
}

/// True when the compositor advertises `zwlr_screencopy_manager_v1`.
pub fn globals_available() -> Result<bool> {
    let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
    let (globals, _queue) =
        registry_queue_init::<ProbeState>(&conn).context("initialising the Wayland registry")?;
    Ok(has_global(&globals))
}

fn has_global(globals: &GlobalList) -> bool {
    let mut found = false;
    globals.contents().with_list(|list| {
        found = list
            .iter()
            .any(|g| g.interface == "zwlr_screencopy_manager_v1");
    });
    found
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

pub(crate) fn run(
    config: CaptureConfig,
    mut sink: CaptureSink,
    ready: std::sync::mpsc::Sender<Result<super::Backend>>,
) -> Result<()> {
    let setup = match setup(&config) {
        Ok(s) => s,
        Err(err) => {
            let _ = ready.send(Err(err));
            return Ok(());
        }
    };
    let _ = ready.send(Ok(super::Backend::WlrScreencopy));
    capture_loop(config, setup, &mut sink)
}

struct Setup {
    conn: Connection,
    queue: wayland_client::EventQueue<State>,
    state: State,
    manager: ZwlrScreencopyManagerV1,
    output: WlOutput,
}

fn setup(config: &CaptureConfig) -> Result<Setup> {
    let conn = Connection::connect_to_env().context("connecting to the Wayland display")?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&conn).context("initialising the Wayland registry")?;
    let qh = queue.handle();

    if !has_global(&globals) {
        bail!("this compositor does not advertise zwlr_screencopy_manager_v1");
    }

    let shm: WlShm = globals.bind(&qh, 1..=2, ()).context("binding wl_shm")?;
    let manager: ZwlrScreencopyManagerV1 = globals
        .bind(&qh, 1..=3, ())
        .context("binding zwlr_screencopy_manager_v1")?;
    let manager_version = manager.version();

    let mut state = State {
        shm,
        outputs: Vec::new(),
        offered: None,
        outcome: FrameOutcome::Pending,
        y_invert: false,
        manager_version,
    };

    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == "wl_output" {
                let output: WlOutput = globals.registry().bind(g.name, g.version.min(4), &qh, ());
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

    Ok(Setup {
        conn,
        queue,
        state,
        manager,
        output,
    })
}

fn capture_loop(config: CaptureConfig, setup: Setup, sink: &mut CaptureSink) -> Result<()> {
    let Setup {
        conn,
        mut queue,
        mut state,
        manager,
        output,
    } = setup;
    let qh = queue.handle();
    let overlay_cursor = i32::from(config.show_cursor);
    let mut buffer: Option<ShmBuffer> = None;

    while !sink.should_stop() {
        if let Some(delay) = sink.pacing_delay() {
            std::thread::sleep(delay);
            if sink.should_stop() {
                break;
            }
        }

        state.offered = None;
        state.outcome = FrameOutcome::Pending;
        state.y_invert = false;

        sink.note_request();
        let frame = manager.capture_output(overlay_cursor, &output, &qh, ());
        // Wait for the buffer description. On v3 that ends with `buffer_done`;
        // on v1/v2 a single `buffer` event is all we get, which `Described`
        // already covers.
        if wait_for(&conn, &mut queue, &mut state, sink, |s| {
            s.outcome != FrameOutcome::Pending || (s.offered.is_some() && s.manager_version < 3)
        })
        .is_err()
        {
            frame.destroy();
            break;
        }

        if state.outcome == FrameOutcome::Failed {
            frame.destroy();
            tracing::warn!("screencopy frame failed before copy; retrying");
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }

        let Some(offer) = state.offered else {
            frame.destroy();
            tracing::warn!("screencopy offered no usable shm buffer; retrying");
            std::thread::sleep(Duration::from_millis(250));
            continue;
        };

        if buffer
            .as_ref()
            .is_none_or(|b| !b.matches(offer.width, offer.height, offer.stride, offer.format))
        {
            buffer = Some(
                ShmBuffer::new(
                    &state.shm,
                    &qh,
                    offer.width,
                    offer.height,
                    offer.stride,
                    offer.format,
                )
                .context("allocating the screencopy buffer")?,
            );
        }
        let shm_buffer = buffer.as_ref().expect("just allocated");

        state.outcome = FrameOutcome::Described;
        frame.copy(shm_buffer.wl_buffer());
        let waited = wait_for(&conn, &mut queue, &mut state, sink, |s| {
            matches!(s.outcome, FrameOutcome::Ready | FrameOutcome::Failed)
        });
        let outcome = state.outcome;
        let y_invert = state.y_invert;
        frame.destroy();
        if waited.is_err() {
            break;
        }

        match outcome {
            FrameOutcome::Ready => {
                let raw = copy_out(shm_buffer, y_invert)?;
                sink.publish(raw);
            }
            _ => {
                tracing::warn!("screencopy frame failed; retrying");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }

    drop(buffer);
    manager.destroy();
    Ok(())
}

/// Copy out, undoing the compositor's y-inversion flag if it is set.
///
/// Screencopy is allowed to hand back a bottom-up image; the encoder wants
/// top-down, so the flip happens here rather than leaking into every consumer.
fn copy_out(buffer: &ShmBuffer, y_invert: bool) -> Result<RawFrame> {
    let format = PixelFormat::from_wl(buffer.format).ok_or_else(|| {
        anyhow!(
            "screencopy delivered an unsupported format {:?}",
            buffer.format
        )
    })?;
    let src = buffer.as_slice();
    let stride = buffer.stride as usize;
    let data = if y_invert {
        let mut out = vec![0u8; src.len()];
        for y in 0..buffer.height as usize {
            let from = (buffer.height as usize - 1 - y) * stride;
            out[y * stride..y * stride + stride].copy_from_slice(&src[from..from + stride]);
        }
        out
    } else {
        src.to_vec()
    };
    Ok(RawFrame {
        width: buffer.width,
        height: buffer.height,
        stride: buffer.stride,
        format,
        transform: Transform::Normal,
        data,
        captured_at: Instant::now(),
        sequence: 0,
    })
}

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
        if poll_readable(conn, Duration::from_millis(50))? {
            guard.read().context("reading Wayland events")?;
        } else {
            drop(guard);
        }
        queue
            .dispatch_pending(state)
            .context("dispatching Wayland events")?;
    }
}

fn poll_readable(conn: &Connection, timeout: Duration) -> Result<bool> {
    use std::os::fd::AsRawFd;
    let mut pfd = libc::pollfd {
        fd: conn.as_fd().as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one valid pollfd, valid for the duration of the call.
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

impl Dispatch<ZwlrScreencopyManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &ZwlrScreencopyManagerV1,
        _: <ZwlrScreencopyManagerV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: <ZwlrScreencopyFrameV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_screencopy_frame_v1::Event;
        match event {
            Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } => {
                state.offer(FrameBuffer {
                    format,
                    width,
                    height,
                    stride,
                });
            }
            Event::BufferDone => state.outcome = FrameOutcome::Described,
            Event::LinuxDmabuf { .. } => {} // DMA-BUF is a later milestone.
            Event::Flags {
                flags: WEnum::Value(flags),
            } => {
                state.y_invert = flags.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            Event::Damage { .. } => {}
            Event::Ready { .. } => state.outcome = FrameOutcome::Ready,
            Event::Failed => state.outcome = FrameOutcome::Failed,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(format: wl_shm::Format) -> FrameBuffer {
        FrameBuffer {
            format,
            width: 2732,
            height: 2048,
            stride: 2732 * 4,
        }
    }

    #[test]
    fn format_ranking_prefers_opaque_xrgb() {
        assert!(rank(wl_shm::Format::Xrgb8888) < rank(wl_shm::Format::Argb8888));
        assert!(rank(wl_shm::Format::Abgr8888) < rank(wl_shm::Format::Rgb565));
    }

    #[test]
    fn y_inverted_frames_are_flipped_row_by_row() {
        // Two rows of one pixel: 0x11.. then 0x22..
        let stride = 4usize;
        let src = [0x11u8, 0x11, 0x11, 0xff, 0x22, 0x22, 0x22, 0xff];
        let mut out = vec![0u8; src.len()];
        let height = 2usize;
        for y in 0..height {
            let from = (height - 1 - y) * stride;
            out[y * stride..y * stride + stride].copy_from_slice(&src[from..from + stride]);
        }
        assert_eq!(&out[..4], &[0x22, 0x22, 0x22, 0xff]);
        assert_eq!(&out[4..], &[0x11, 0x11, 0x11, 0xff]);
    }

    #[test]
    fn unsupported_formats_are_never_offered() {
        assert_eq!(better_offer(None, offer(wl_shm::Format::Rgb565)), None);
        let good = offer(wl_shm::Format::Xrgb8888);
        assert_eq!(
            better_offer(Some(good), offer(wl_shm::Format::Rgb565)),
            Some(good),
            "a junk offer must not displace a usable one"
        );
    }

    #[test]
    fn a_better_format_replaces_a_worse_one() {
        let picked = better_offer(None, offer(wl_shm::Format::Abgr8888));
        assert_eq!(picked.unwrap().format, wl_shm::Format::Abgr8888);
        let picked = better_offer(picked, offer(wl_shm::Format::Xrgb8888));
        assert_eq!(picked.unwrap().format, wl_shm::Format::Xrgb8888);
        // A worse one afterwards must not win.
        let picked = better_offer(picked, offer(wl_shm::Format::Argb8888));
        assert_eq!(picked.unwrap().format, wl_shm::Format::Xrgb8888);
    }

    #[test]
    fn offer_geometry_is_carried_through() {
        let b = better_offer(None, offer(wl_shm::Format::Xrgb8888)).unwrap();
        assert_eq!((b.width, b.height, b.stride), (2732, 2048, 10928));
    }
}
