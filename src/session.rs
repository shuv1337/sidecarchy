//! Sender session state machine (PROTOCOL.md §8–9, plan M1/M7).
//!
//! Pure [`Machine`] is driven with injected time so tests cover hello/welcome,
//! rotation debounce, capability-only re-hello, ping/watchdog, kf/static
//! replay, and sleeping/closing precedence without a compositor. [`Session`]
//! runs that machine over a live byte stream with the sole [`WriterHandle`].

use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use thiserror::Error;
use tokio::io::AsyncRead;

use crate::transport::{SubmitError, WriterHandle, spawn_writer};
use crate::wire::{
    FrameError, FrameReader, Hello, Inbound, InputEvent, LengthLimits, MIN_SUPPORTED_PEER,
    Outbound, PROTOCOL_VERSION, PingHealth, encode_control, parse_inbound,
};

pub const MAX_UNKNOWN_TYPES: usize = 64;
const MAX_UNKNOWN_TYPE_LEN: usize = 128;

pub(crate) fn bounded_unknown_key(type_name: &str) -> String {
    if type_name.len() <= MAX_UNKNOWN_TYPE_LEN {
        return type_name.to_owned();
    }
    let mut end = MAX_UNKNOWN_TYPE_LEN;
    while !type_name.is_char_boundary(end) {
        end -= 1;
    }
    type_name[..end].to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Dialing,
    AwaitHello,
    Streaming,
    AwaitingWake,
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Closing,
    GraceExpired,
    DialRefused,
    MdnsWithdrawn,
    Cancelled,
    /// `hello.id` differed from the expected install ID.
    IdentityMismatch,
    ReceiverBusy,
    TlsAuthFailed,
    AlpnMismatch,
    PeerNotPaired,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Send(Outbound),
    /// Every hello, after its welcome has been queued. Enables video only once
    /// the protocol handshake for this connection has happened.
    PeerHello {
        hello: Hello,
        settled: bool,
    },
    NeedKeyframe,
    /// First hello: create the display.
    ApplyDisplay(Hello),
    /// Debounced dimension change: resize in place.
    RebuildDisplay(Hello),
    /// Device locked: snapshot workspaces, tear the output down, keep redialing.
    Sleeping,
    /// Wake after sleep: recreate the output and restore workspaces.
    Waking(Hello),
    Input(InputEvent),
    LogStats(serde_json::Value),
    LogUnknownType(String),
    Redial {
        delay: Duration,
    },
    End(EndReason),
}

#[derive(Debug, Clone)]
pub enum Event {
    Connected,
    /// The live connection dropped, or a dial failed before connect.
    Disconnected {
        refused: bool,
    },
    Inbound(Inbound),
    Tick,
    MdnsWithdrawn,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct SessionConfig {
    pub sender_pv: u32,
    pub min_supported_peer: u32,
    pub ping_interval: Duration,
    pub watchdog_silence: Duration,
    pub redial_delay: Duration,
    pub dial_timeout: Duration,
    pub disconnect_grace: Duration,
    pub rotation_debounce: Duration,
    pub refusals_before_give_up: u32,
    pub max_pending_bytes: usize,
    /// End the session when `hello.id` is present and differs.
    pub expect_id: Option<String>,
    pub wifi_strict_hello: bool,
    /// Apply the refusal and grace limits before the first connection too.
    /// Off for the plain CLI, which waits for a receiver indefinitely.
    pub give_up_before_first_connect: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            sender_pv: PROTOCOL_VERSION,
            min_supported_peer: MIN_SUPPORTED_PEER,
            ping_interval: Duration::from_secs(2),
            watchdog_silence: Duration::from_secs(5),
            redial_delay: Duration::from_secs(1),
            dial_timeout: Duration::from_secs(5),
            disconnect_grace: Duration::from_secs(10),
            rotation_debounce: Duration::from_millis(300),
            refusals_before_give_up: 3,
            max_pending_bytes: 2_000_000,
            expect_id: None,
            wifi_strict_hello: false,
            give_up_before_first_connect: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct SenderHealth {
    pub enc_drops: u64,
    pub net_drops: u64,
    pub pending: u64,
    pub inp50: f64,
    pub inp95: f64,
    pub cap_fps: u32,
}

impl SenderHealth {
    pub fn to_ping(&self) -> PingHealth {
        PingHealth {
            drops: Some(self.enc_drops.saturating_add(self.net_drops)),
            enc_drops: Some(self.enc_drops),
            net_drops: Some(self.net_drops),
            pending: Some(self.pending),
            inp50: Some(self.inp50),
            inp95: Some(self.inp95),
            cap_fps: Some(self.cap_fps),
        }
    }
}

/// Compositor / encode / input integration points. Keep this free of Wayland.
pub trait SessionHandler {
    fn on_usb_transport(&mut self, _udid: Option<&str>, _name: Option<&str>) {}
    /// The sole outbound writer for the current connection. Video producers
    /// must use this handle and must never write to the stream directly.
    ///
    /// `Some` opens a connection and `None` ends it, so this is also where a
    /// handler resets state that belongs to one connection, such as queued
    /// or held input.
    fn on_writer(&mut self, _writer: Option<WriterHandle>) {}
    /// Request that the next encoded frame is an IDR.
    fn on_need_keyframe(&mut self) {}
    fn on_peer_hello(&mut self, _hello: &Hello, _settled: bool) {}
    /// Returns true once when the encoder has transmitted a fresh IDR.
    fn take_keyframe_sent(&self) -> bool {
        false
    }
    fn on_hello(&mut self, hello: &Hello);
    fn on_rebuild(&mut self, hello: &Hello);
    fn on_sleeping(&mut self);
    fn on_waking(&mut self, hello: &Hello);
    fn on_input(&mut self, event: InputEvent);
    fn on_stats(&mut self, value: &serde_json::Value);
    fn on_unknown(&mut self, type_name: &str);
    fn sender_health(&self) -> SenderHealth;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionEnd {
    /// Dropped; caller should redial after `redial_after` unless the phase is Ended.
    Disconnected {
        redial_after: Duration,
    },
    Finished(EndReason),
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Control(#[from] crate::wire::msg::MsgError),
    #[error(transparent)]
    Writer(#[from] crate::transport::SubmitError),
}

/// Pure session state. Time is injected so debounce and grace are testable.
#[derive(Debug, Clone)]
pub struct Machine {
    pub config: SessionConfig,
    phase: Phase,
    last_hello: Option<Hello>,
    applied: Option<(u32, u32, u64)>,
    display_live: bool,
    pending_rebuild: Option<(Hello, Instant)>,
    last_rx: Option<Instant>,
    last_ping: Option<Instant>,
    connected: bool,
    ever_connected: bool,
    needs_keyframe: bool,
    consecutive_refusals: u32,
    disconnected_since: Option<Instant>,
    unknown_types: HashSet<String>,
}

impl Machine {
    pub fn new(config: SessionConfig) -> Self {
        Self {
            config,
            phase: Phase::Dialing,
            last_hello: None,
            applied: None,
            display_live: false,
            pending_rebuild: None,
            last_rx: None,
            last_ping: None,
            connected: false,
            ever_connected: false,
            needs_keyframe: true,
            consecutive_refusals: 0,
            disconnected_since: None,
            unknown_types: HashSet::new(),
        }
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    pub fn last_hello(&self) -> Option<&Hello> {
        self.last_hello.as_ref()
    }

    pub fn needs_keyframe(&self) -> bool {
        self.needs_keyframe
    }

    pub fn note_keyframe_sent(&mut self) {
        self.needs_keyframe = false;
    }

    pub fn ever_connected(&self) -> bool {
        self.ever_connected
    }

    pub fn connected(&self) -> bool {
        self.connected
    }

    pub fn handle(&mut self, event: Event, now: Instant) -> Vec<Action> {
        if self.phase == Phase::Ended {
            return Vec::new();
        }
        match event {
            Event::Connected => self.on_connected(now),
            Event::Disconnected { refused } => self.on_disconnected(refused, now),
            Event::Inbound(msg) => self.on_inbound(msg, now),
            Event::Tick => self.on_tick(now),
            Event::MdnsWithdrawn => self.on_mdns_withdrawn(now),
            Event::Cancel => self.end(EndReason::Cancelled),
        }
    }

    fn on_connected(&mut self, now: Instant) -> Vec<Action> {
        if self.config.wifi_strict_hello {
            self.last_hello = None;
            self.pending_rebuild = None;
        }
        self.connected = true;
        self.ever_connected = true;
        self.consecutive_refusals = 0;
        self.disconnected_since = None;
        self.last_rx = Some(now);
        self.last_ping = None;
        self.needs_keyframe = true;
        self.phase = if self.phase == Phase::AwaitingWake {
            Phase::AwaitingWake
        } else {
            Phase::AwaitHello
        };
        vec![Action::NeedKeyframe]
    }

    fn on_disconnected(&mut self, refused: bool, now: Instant) -> Vec<Action> {
        self.connected = false;
        if self.phase == Phase::Ended {
            return Vec::new();
        }
        if self.phase == Phase::AwaitingWake {
            return vec![Action::Redial {
                delay: self.config.redial_delay,
            }];
        }
        let bounded = self.ever_connected || self.config.give_up_before_first_connect;
        if refused && bounded {
            self.consecutive_refusals = self.consecutive_refusals.saturating_add(1);
            if self.consecutive_refusals >= self.config.refusals_before_give_up {
                return self.end(EndReason::DialRefused);
            }
        }
        if bounded && self.disconnected_since.is_none() {
            self.disconnected_since = Some(now);
        }
        if let Some(since) = self.disconnected_since
            && now.saturating_duration_since(since) >= self.config.disconnect_grace
        {
            return self.end(EndReason::GraceExpired);
        }
        self.phase = Phase::Dialing;
        vec![Action::Redial {
            delay: self.config.redial_delay,
        }]
    }

    fn on_mdns_withdrawn(&mut self, now: Instant) -> Vec<Action> {
        let _ = now;
        if self.phase == Phase::AwaitingWake || self.connected {
            return Vec::new();
        }
        if self.ever_connected {
            return self.end(EndReason::MdnsWithdrawn);
        }
        Vec::new()
    }

    fn on_inbound(&mut self, msg: Inbound, now: Instant) -> Vec<Action> {
        if self.waiting_for_wifi_hello()
            && (self.hello_expired(now) || !matches!(msg, Inbound::Hello(_) | Inbound::Busy { .. }))
        {
            return self.end(EndReason::IdentityMismatch);
        }
        self.last_rx = Some(now);
        match msg {
            Inbound::Hello(hello) => self.on_hello(hello, now),
            Inbound::Ping { t } => {
                let mt = unix_millis();
                vec![Action::Send(Outbound::pong(t, mt))]
            }
            Inbound::Touch(t) => vec![Action::Input(InputEvent::Touch(t))],
            Inbound::Scroll(s) => vec![Action::Input(InputEvent::Scroll(s))],
            Inbound::Pencil(p) => vec![Action::Input(InputEvent::Pencil(p))],
            Inbound::Proximity(p) => vec![Action::Input(InputEvent::Proximity(p))],
            Inbound::Kf => {
                self.needs_keyframe = true;
                vec![Action::NeedKeyframe]
            }
            Inbound::Stats(v) => vec![Action::LogStats(v)],
            Inbound::Sleeping => self.on_sleeping(),
            Inbound::Busy { .. } if self.config.wifi_strict_hello => {
                self.end(EndReason::ReceiverBusy)
            }
            Inbound::Busy { .. } => Vec::new(),
            Inbound::Closing => self.end(EndReason::Closing),
            Inbound::CursorAck => Vec::new(),
            Inbound::Unknown { type_name, .. } => {
                let key = bounded_unknown_key(&type_name);
                if self.unknown_types.contains(&key)
                    || self.unknown_types.len() >= MAX_UNKNOWN_TYPES
                {
                    Vec::new()
                } else {
                    self.unknown_types.insert(key.clone());
                    vec![Action::LogUnknownType(key)]
                }
            }
        }
    }

    fn waiting_for_wifi_hello(&self) -> bool {
        self.config.wifi_strict_hello && self.connected && self.last_hello.is_none()
    }
    fn hello_expired(&self, now: Instant) -> bool {
        self.last_rx
            .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_secs(5))
    }
    fn on_hello(&mut self, mut hello: Hello, now: Instant) -> Vec<Action> {
        if self.config.wifi_strict_hello {
            if hello.id.is_none()
                || hello.id != self.config.expect_id
                || hello.pv != Some(3)
                || !(1..=16384).contains(&hello.pixels_wide)
                || !(1..=16384).contains(&hello.pixels_high)
                || !(0.25..=16.0).contains(&hello.scale)
            {
                return self.end(EndReason::IdentityMismatch);
            }
            hello.cursor_port = None;
        }
        if let (Some(expected), Some(actual)) = (&self.config.expect_id, &hello.id)
            && expected != actual
        {
            return self.end(EndReason::IdentityMismatch);
        }
        let geometry = display_geometry(&hello);
        let mut actions = vec![
            Action::Send(Outbound::welcome()),
            Action::PeerHello {
                hello: hello.clone(),
                settled: self.applied == Some(geometry),
            },
        ];
        if hello.protocol_version() < self.config.min_supported_peer {
            actions.push(Action::Send(Outbound::update_required(hello.kind())));
        }

        let waking = self.phase == Phase::AwaitingWake || !self.display_live;
        if self.config.wifi_strict_hello {
            self.phase = Phase::Streaming;
        }
        self.last_hello = Some(hello.clone());

        if waking && self.applied.is_none() {
            self.applied = Some(geometry);
            self.display_live = true;
            self.pending_rebuild = None;
            self.phase = Phase::Streaming;
            self.needs_keyframe = true;
            actions.push(Action::ApplyDisplay(hello));
            actions.push(Action::NeedKeyframe);
            return actions;
        }

        if waking && self.applied.is_some() {
            self.applied = Some(geometry);
            self.display_live = true;
            self.pending_rebuild = None;
            self.phase = Phase::Streaming;
            self.needs_keyframe = true;
            actions.push(Action::Waking(hello));
            actions.push(Action::NeedKeyframe);
            return actions;
        }

        if self.applied == Some(geometry) {
            // Capability-only re-hello, or a rotation flurry that returned to
            // the currently applied size: do not rebuild.
            self.pending_rebuild = None;
            return actions;
        }

        self.pending_rebuild = Some((hello, now + self.config.rotation_debounce));
        actions
    }

    fn on_sleeping(&mut self) -> Vec<Action> {
        self.phase = Phase::AwaitingWake;
        self.connected = false;
        self.display_live = false;
        self.disconnected_since = None;
        self.consecutive_refusals = 0;
        vec![
            Action::Sleeping,
            Action::Redial {
                delay: self.config.redial_delay,
            },
        ]
    }

    fn on_tick(&mut self, now: Instant) -> Vec<Action> {
        if self.waiting_for_wifi_hello() {
            return if self.hello_expired(now) {
                self.end(EndReason::IdentityMismatch)
            } else {
                vec![]
            };
        }
        let mut actions = Vec::new();

        if let Some((hello, due)) = self.pending_rebuild.clone()
            && now >= due
        {
            if self.last_hello.as_ref().map(display_geometry) == Some(display_geometry(&hello)) {
                self.applied = Some(display_geometry(&hello));
                self.display_live = true;
                self.pending_rebuild = None;
                self.needs_keyframe = true;
                actions.push(Action::RebuildDisplay(hello));
                actions.push(Action::NeedKeyframe);
            } else {
                self.pending_rebuild = None;
            }
        }

        if self.connected {
            let due_ping = self
                .last_ping
                .map(|t| now.saturating_duration_since(t) >= self.config.ping_interval)
                .unwrap_or(true);
            if due_ping {
                self.last_ping = Some(now);
                // Health is filled by Session from the handler at send time.
                actions.push(Action::Send(Outbound::ping(&PingHealth::default())));
            }
            if let Some(last) = self.last_rx
                && now.saturating_duration_since(last) > self.config.watchdog_silence
            {
                actions.extend(self.on_disconnected(false, now));
            }
        } else if self.phase != Phase::AwaitingWake
            && let Some(since) = self.disconnected_since
            && (self.ever_connected || self.config.give_up_before_first_connect)
            && now.saturating_duration_since(since) >= self.config.disconnect_grace
        {
            return self.end(EndReason::GraceExpired);
        }

        actions
    }

    fn end(&mut self, reason: EndReason) -> Vec<Action> {
        self.phase = Phase::Ended;
        self.connected = false;
        vec![Action::End(reason)]
    }
}

fn unix_millis() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn display_geometry(hello: &Hello) -> (u32, u32, u64) {
    (hello.pixels_wide, hello.pixels_high, hello.scale.to_bits())
}

/// Live driver: one TCP/usbmux stream, one writer, one machine.
pub struct Session {
    pub machine: Machine,
    writer: Option<WriterHandle>,
}

/// Dropping `Session::run` (for example, on revoke) must also drop the
/// transport's write half, even if the receiver has stopped reading video.
struct AbortWriter(tokio::task::AbortHandle);
impl Drop for AbortWriter {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl Session {
    pub fn new(config: SessionConfig) -> Self {
        Self {
            machine: Machine::new(config),
            writer: None,
        }
    }

    pub fn writer(&self) -> Option<&WriterHandle> {
        self.writer.as_ref()
    }

    pub fn phase(&self) -> Phase {
        self.machine.phase()
    }

    pub fn needs_keyframe(&self) -> bool {
        self.machine.needs_keyframe()
    }

    pub fn note_keyframe_sent(&mut self) {
        self.machine.note_keyframe_sent();
    }

    pub fn last_hello(&self) -> Option<&Hello> {
        self.machine.last_hello()
    }

    /// Feed a failed dial back through the same tested lifecycle policy used
    /// for an established connection dropping.
    pub fn note_dial_failure(&mut self, refused: bool, now: Instant) -> Option<EndReason> {
        let mut actions = self.machine.handle(Event::Disconnected { refused }, now);
        actions.extend(self.machine.handle(Event::Tick, now));
        actions.into_iter().find_map(|action| match action {
            Action::End(reason) => Some(reason),
            _ => None,
        })
    }

    pub fn note_mdns_withdrawn(&mut self, now: Instant) -> Option<EndReason> {
        self.machine
            .handle(Event::MdnsWithdrawn, now)
            .into_iter()
            .find_map(|action| match action {
                Action::End(reason) => Some(reason),
                _ => None,
            })
    }

    pub fn cancel(&mut self, now: Instant) {
        self.machine.handle(Event::Cancel, now);
    }

    /// Drive `stream` until it ends. The caller owns redial / wake policy
    /// using [`ConnectionEnd`] and [`Machine::phase`].
    pub async fn run<S, H>(
        &mut self,
        stream: S,
        handler: &mut H,
    ) -> Result<ConnectionEnd, SessionError>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
        H: SessionHandler,
    {
        let max_pending = self.machine.config.max_pending_bytes;
        let (read, write) = tokio::io::split(stream);
        let (handle, writer_task) = spawn_writer(write, max_pending);
        let _abort_on_cancel = AbortWriter(writer_task.abort_handle());
        self.writer = Some(handle.clone());
        handler.on_writer(Some(handle.clone()));
        let result = self.read_loop(read, handle.clone(), handler).await;
        // Tell the handler the connection is over before flushing: the flush
        // can stall on a peer that stopped reading, and per-connection state
        // such as held input must not outlive the connection meanwhile.
        handler.on_writer(None);
        handle.close();
        if self.machine.config.wifi_strict_hello {
            writer_task.abort();
        }
        let _ = writer_task.await;
        self.writer = None;
        result
    }

    async fn read_loop<R, H>(
        &mut self,
        mut read: R,
        writer: WriterHandle,
        handler: &mut H,
    ) -> Result<ConnectionEnd, SessionError>
    where
        R: AsyncRead + Unpin,
        H: SessionHandler,
    {
        // Cancel-safe: the ticker branch routinely wins mid-frame.
        let mut frames = FrameReader::new(&mut read, LengthLimits::receiver_to_sender());
        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let actions = self.machine.handle(Event::Connected, Instant::now());
        if let Some(end) = self.apply_actions(actions, &writer, handler).await? {
            return Ok(end);
        }

        loop {
            tokio::select! {
                frame = frames.next() => {
                    match frame {
                        Ok(payload) => {
                            let now = Instant::now();
                            if let Some(msg) = parse_inbound(&payload) {
                                let actions = self.machine.handle(Event::Inbound(msg), now);
                                if let Some(end) = self.apply_actions(actions, &writer, handler).await? {
                                    return Ok(end);
                                }
                            } else if self.machine.config.wifi_strict_hello {
                                return Ok(ConnectionEnd::Finished(EndReason::IdentityMismatch));
                            }
                        }
                        Err(e) if e.is_closed() => {
                            let actions = self.machine.handle(
                                Event::Disconnected { refused: false },
                                Instant::now(),
                            );
                            return self.actions_to_end(actions, &writer, handler).await;
                        }
                        Err(FrameError::Io(e))
                            if self.machine.config.wifi_strict_hello
                                && e.get_ref()
                                    .is_some_and(|inner| inner.is::<rustls::Error>()) =>
                        {
                            return Ok(ConnectionEnd::Finished(EndReason::TlsAuthFailed));
                        }
                        Err(FrameError::Io(_)) => {
                            let actions = self.machine.handle(
                                Event::Disconnected { refused: false },
                                Instant::now(),
                            );
                            return self.actions_to_end(actions, &writer, handler).await;
                        }
                        Err(e) => return Err(e.into()),
                    }
                }
                _ = ticker.tick() => {
                    let now = Instant::now();
                    if handler.take_keyframe_sent() {
                        self.machine.note_keyframe_sent();
                    }
                    let mut actions = self.machine.handle(Event::Tick, now);
                    // Fill ping health from the handler.
                    for action in &mut actions {
                        if let Action::Send(Outbound::Ping { .. }) = action {
                            *action = Action::Send(Outbound::ping(&handler.sender_health().to_ping()));
                        }
                    }
                    if let Some(end) = self.apply_actions(actions, &writer, handler).await? {
                        return Ok(end);
                    }
                }
            }
        }
    }

    async fn apply_actions<H: SessionHandler>(
        &mut self,
        actions: Vec<Action>,
        writer: &WriterHandle,
        handler: &mut H,
    ) -> Result<Option<ConnectionEnd>, SessionError> {
        for action in actions {
            match action {
                Action::Send(msg) => {
                    let bytes = encode_control(&msg)?;
                    match writer.submit_control(bytes) {
                        Ok(()) => {}
                        Err(SubmitError::Closed | SubmitError::Full) => {
                            writer.close();
                            let disconnect_actions = self
                                .machine
                                .handle(Event::Disconnected { refused: false }, Instant::now());
                            for act in disconnect_actions {
                                match act {
                                    Action::Redial { delay } => {
                                        return Ok(Some(ConnectionEnd::Disconnected {
                                            redial_after: delay,
                                        }));
                                    }
                                    Action::End(reason) => {
                                        return Ok(Some(ConnectionEnd::Finished(reason)));
                                    }
                                    _ => {}
                                }
                            }
                            return Ok(Some(ConnectionEnd::Disconnected {
                                redial_after: self.machine.config.redial_delay,
                            }));
                        }
                        Err(other) => return Err(other.into()),
                    }
                }
                Action::PeerHello { hello, settled } => {
                    handler.on_peer_hello(&hello, settled);
                }
                Action::NeedKeyframe => handler.on_need_keyframe(),
                Action::ApplyDisplay(hello) => handler.on_hello(&hello),
                Action::RebuildDisplay(hello) => handler.on_rebuild(&hello),
                Action::Sleeping => handler.on_sleeping(),
                Action::Waking(hello) => handler.on_waking(&hello),
                Action::Input(ev) => handler.on_input(ev),
                Action::LogStats(v) => handler.on_stats(&v),
                Action::LogUnknownType(t) => handler.on_unknown(&t),
                Action::Redial { delay } => {
                    return Ok(Some(ConnectionEnd::Disconnected {
                        redial_after: delay,
                    }));
                }
                Action::End(reason) => {
                    return Ok(Some(ConnectionEnd::Finished(reason)));
                }
            }
        }
        Ok(None)
    }

    async fn actions_to_end<H: SessionHandler>(
        &mut self,
        actions: Vec<Action>,
        writer: &WriterHandle,
        handler: &mut H,
    ) -> Result<ConnectionEnd, SessionError> {
        if let Some(end) = self.apply_actions(actions, writer, handler).await? {
            return Ok(end);
        }
        Ok(ConnectionEnd::Disconnected {
            redial_after: self.machine.config.redial_delay,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{Hello, Touch, TouchPhase, encode_frame, read_frame};

    fn hello(w: u32, h: u32) -> Hello {
        Hello {
            pixels_wide: w,
            pixels_high: h,
            scale: 2.0,
            device: Some("iPad".into()),
            id: Some("FAKE-3".into()),
            pv: Some(3),
            cursor_port: None,
            addrs: None,
            max_encode_wide: None,
            max_encode_high: None,
        }
    }

    fn hello_cursor(w: u32, h: u32, port: u16) -> Hello {
        let mut hlo = hello(w, h);
        hlo.cursor_port = Some(port);
        hlo
    }

    fn machine() -> (Machine, Instant) {
        let t0 = Instant::now();
        (Machine::new(SessionConfig::default()), t0)
    }

    fn sends_welcome(actions: &[Action]) -> bool {
        actions.iter().any(|a| {
            matches!(
                a,
                Action::Send(Outbound::Welcome {
                    pv: PROTOCOL_VERSION,
                    min: MIN_SUPPORTED_PEER
                })
            )
        })
    }

    fn peer_settled(actions: &[Action]) -> Option<bool> {
        actions.iter().find_map(|action| match action {
            Action::PeerHello { settled, .. } => Some(*settled),
            _ => None,
        })
    }

    #[test]
    fn first_hello_welcomes_and_applies_immediately() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        let actions = m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        assert!(sends_welcome(&actions));
        assert_eq!(peer_settled(&actions), Some(false));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::ApplyDisplay(h) if h.pixels_wide == 2732))
        );
        assert_eq!(m.phase(), Phase::Streaming);
    }

    #[test]
    fn capability_only_rehello_does_not_rebuild() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        let actions = m.handle(
            Event::Inbound(Inbound::Hello(hello_cursor(2732, 2048, 9001))),
            t0,
        );
        assert!(sends_welcome(&actions));
        assert_eq!(peer_settled(&actions), Some(true));
        assert!(!actions.iter().any(|a| matches!(
            a,
            Action::RebuildDisplay(_) | Action::ApplyDisplay(_) | Action::Waking(_)
        )));
    }

    #[test]
    fn scale_change_rebuilds_display_after_debounce() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        let mut scaled = hello(2732, 2048);
        scaled.scale = 1.5;
        m.handle(Event::Inbound(Inbound::Hello(scaled)), t0);
        let actions = m.handle(Event::Tick, t0 + Duration::from_millis(300));
        assert!(
            actions.iter().any(
                |action| matches!(action, Action::RebuildDisplay(value) if value.scale == 1.5)
            )
        );
    }

    #[test]
    fn wake_hello_recreates_display() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        m.handle(Event::Inbound(Inbound::Sleeping), t0);
        assert_eq!(m.phase(), Phase::AwaitingWake);
        m.handle(Event::Connected, t0 + Duration::from_millis(5));
        let actions = m.handle(
            Event::Inbound(Inbound::Hello(hello(2732, 2048))),
            t0 + Duration::from_millis(10),
        );
        assert!(sends_welcome(&actions));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Waking(h) if h.pixels_wide == 2732))
        );
        assert_eq!(m.phase(), Phase::Streaming);
    }

    #[test]
    fn rotation_flurry_debounces_to_latest_size() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);

        let portrait = hello(2048, 2732);
        let first_rotation = m.handle(Event::Inbound(Inbound::Hello(portrait.clone())), t0);
        assert_eq!(peer_settled(&first_rotation), Some(false));
        let mid = t0 + Duration::from_millis(100);
        // Same new size again resets the 300 ms window.
        m.handle(Event::Inbound(Inbound::Hello(portrait.clone())), mid);

        let too_soon = m.handle(Event::Tick, t0 + Duration::from_millis(300));
        assert!(
            !too_soon
                .iter()
                .any(|a| matches!(a, Action::RebuildDisplay(_)))
        );

        let due = m.handle(Event::Tick, mid + Duration::from_millis(300));
        let rebuilds: Vec<_> = due
            .iter()
            .filter_map(|a| match a {
                Action::RebuildDisplay(h) => Some(h.dimensions()),
                _ => None,
            })
            .collect();
        assert_eq!(rebuilds, vec![(2048, 2732)]);

        let retry = m.handle(
            Event::Inbound(Inbound::Hello(portrait)),
            mid + Duration::from_millis(301),
        );
        assert_eq!(peer_settled(&retry), Some(true));
    }

    #[test]
    fn rotation_flurry_back_to_applied_size_cancels_rebuild() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2048, 2732))), t0);
        m.handle(
            Event::Inbound(Inbound::Hello(hello(2732, 2048))),
            t0 + Duration::from_millis(50),
        );
        let actions = m.handle(Event::Tick, t0 + Duration::from_millis(400));
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::RebuildDisplay(_)))
        );
    }

    #[test]
    fn ping_gets_pong() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        let actions = m.handle(Event::Inbound(Inbound::Ping { t: 42.0 }), t0);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Send(Outbound::Pong { t, .. }) if *t == 42.0))
        );
    }

    #[test]
    fn kf_requests_a_fresh_idr() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        let actions = m.handle(Event::Inbound(Inbound::Kf), t0);
        assert!(m.needs_keyframe());
        assert!(actions.iter().any(|a| matches!(a, Action::NeedKeyframe)));
    }

    #[test]
    fn reconnect_requests_a_fresh_keyframe() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        m.note_keyframe_sent();
        m.handle(Event::Disconnected { refused: false }, t0);
        let actions = m.handle(Event::Connected, t0 + Duration::from_millis(10));
        assert!(m.needs_keyframe());
        assert!(actions.iter().any(|a| matches!(a, Action::NeedKeyframe)));
    }

    #[test]
    fn reconnect_waits_for_a_fresh_hello_before_streaming() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        m.handle(Event::Disconnected { refused: false }, t0);
        m.handle(Event::Connected, t0 + Duration::from_millis(10));
        assert_eq!(m.phase(), Phase::AwaitHello);
    }

    #[test]
    fn sleeping_then_refusal_and_mdns_do_not_end() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        let sleep = m.handle(Event::Inbound(Inbound::Sleeping), t0);
        assert!(sleep.iter().any(|a| matches!(a, Action::Sleeping)));
        assert_eq!(m.phase(), Phase::AwaitingWake);

        let refused = m.handle(Event::Disconnected { refused: true }, t0);
        assert!(!refused.iter().any(|a| matches!(a, Action::End(_))));
        assert!(refused.iter().any(|a| matches!(a, Action::Redial { .. })));

        let withdrawn = m.handle(Event::MdnsWithdrawn, t0);
        assert!(withdrawn.is_empty());
        assert_eq!(m.phase(), Phase::AwaitingWake);

        // Closing still wins.
        let close = m.handle(Event::Inbound(Inbound::Closing), t0);
        assert!(
            close
                .iter()
                .any(|a| matches!(a, Action::End(EndReason::Closing)))
        );
        assert_eq!(m.phase(), Phase::Ended);
    }

    #[test]
    fn closing_ends_immediately() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        let actions = m.handle(Event::Inbound(Inbound::Closing), t0);
        assert_eq!(actions, vec![Action::End(EndReason::Closing)]);
    }

    #[test]
    fn refusals_end_outside_awaiting_wake() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        m.handle(Event::Disconnected { refused: false }, t0);
        for _ in 0..2 {
            let a = m.handle(Event::Disconnected { refused: true }, t0);
            assert!(!a.iter().any(|a| matches!(a, Action::End(_))));
        }
        let third = m.handle(Event::Disconnected { refused: true }, t0);
        assert!(
            third
                .iter()
                .any(|a| matches!(a, Action::End(EndReason::DialRefused)))
        );
    }

    #[test]
    fn mismatched_install_id_ends_before_any_display() {
        let mut m = Machine::new(SessionConfig {
            expect_id: Some("MINE".into()),
            ..SessionConfig::default()
        });
        let t0 = Instant::now();
        m.handle(Event::Connected, t0);
        let actions = m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        assert_eq!(actions, vec![Action::End(EndReason::IdentityMismatch)]);
        assert_eq!(m.phase(), Phase::Ended);
    }

    #[test]
    fn matching_or_absent_install_id_proceeds() {
        for id in [Some("FAKE-3".to_owned()), None] {
            let mut m = Machine::new(SessionConfig {
                expect_id: Some("FAKE-3".into()),
                ..SessionConfig::default()
            });
            let t0 = Instant::now();
            m.handle(Event::Connected, t0);
            let mut hlo = hello(2732, 2048);
            hlo.id = id;
            let actions = m.handle(Event::Inbound(Inbound::Hello(hlo)), t0);
            assert!(actions.iter().any(|a| matches!(a, Action::ApplyDisplay(_))));
        }
    }

    #[test]
    fn first_connect_is_unbounded_unless_asked() {
        let (mut m, t0) = machine();
        for _ in 0..10 {
            let a = m.handle(Event::Disconnected { refused: true }, t0);
            assert!(!a.iter().any(|a| matches!(a, Action::End(_))));
        }
        let late = t0 + Duration::from_secs(3600);
        assert!(m.handle(Event::Tick, late).is_empty());

        let bounded = || {
            Machine::new(SessionConfig {
                give_up_before_first_connect: true,
                ..SessionConfig::default()
            })
        };
        let mut m = bounded();
        m.handle(Event::Disconnected { refused: true }, t0);
        m.handle(Event::Disconnected { refused: true }, t0);
        assert_eq!(
            m.handle(Event::Disconnected { refused: true }, t0),
            vec![Action::End(EndReason::DialRefused)]
        );

        let mut m = bounded();
        m.handle(Event::Disconnected { refused: false }, t0);
        assert_eq!(
            m.handle(
                Event::Disconnected { refused: false },
                t0 + Duration::from_secs(10)
            ),
            vec![Action::End(EndReason::GraceExpired)]
        );
    }

    #[test]
    fn mdns_withdrawn_while_down_ends() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Disconnected { refused: false }, t0);
        let actions = m.handle(Event::MdnsWithdrawn, t0);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::End(EndReason::MdnsWithdrawn)))
        );
    }

    #[test]
    fn grace_expires_while_disconnected() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Disconnected { refused: false }, t0);
        let actions = m.handle(Event::Tick, t0 + Duration::from_secs(10));
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::End(EndReason::GraceExpired)))
        );
    }

    #[test]
    fn watchdog_silence_redials() {
        let (mut m, t0) = machine();
        m.handle(Event::Connected, t0);
        m.handle(Event::Inbound(Inbound::Hello(hello(2732, 2048))), t0);
        let actions = m.handle(Event::Tick, t0 + Duration::from_millis(5001));
        assert!(actions.iter().any(|a| matches!(a, Action::Redial { .. })));
        assert_eq!(m.phase(), Phase::Dialing);
    }

    #[test]
    fn touch_is_forwarded() {
        let (mut m, t0) = machine();
        let actions = m.handle(
            Event::Inbound(Inbound::Touch(Touch {
                phase: TouchPhase::Began,
                x: 0.5,
                y: 0.5,
                t: None,
            })),
            t0,
        );
        assert!(matches!(actions[0], Action::Input(InputEvent::Touch(_))));
    }

    struct TestHandler {
        hellos: Vec<(u32, u32)>,
        rebuilds: Vec<(u32, u32)>,
        sleeping: u32,
    }

    impl SessionHandler for TestHandler {
        fn on_hello(&mut self, hello: &Hello) {
            self.hellos.push(hello.dimensions());
        }
        fn on_rebuild(&mut self, hello: &Hello) {
            self.rebuilds.push(hello.dimensions());
        }
        fn on_sleeping(&mut self) {
            self.sleeping += 1;
        }
        fn on_waking(&mut self, _hello: &Hello) {}
        fn on_input(&mut self, _event: InputEvent) {}
        fn on_stats(&mut self, _value: &serde_json::Value) {}
        fn on_unknown(&mut self, _type_name: &str) {}
        fn sender_health(&self) -> SenderHealth {
            SenderHealth::default()
        }
    }

    fn strict_machine() -> (Machine, Instant) {
        let now = Instant::now();
        let mut machine = Machine::new(SessionConfig {
            wifi_strict_hello: true,
            expect_id: Some("FAKE-3".into()),
            ..Default::default()
        });
        machine.handle(Event::Connected, now);
        (machine, now)
    }

    #[test]
    fn wifi_first_frame_gate_is_rearmed_on_reconnect() {
        for raw in [
            r#"{"type":"touch","phase":"began","x":0.5,"y":0.5}"#,
            r#"{"type":"pencil","phase":"down","x":0.5,"y":0.5}"#,
            r#"{"type":"kf"}"#,
            r#"{"type":"stats"}"#,
        ] {
            for reconnect in [false, true] {
                let (mut m, now) = strict_machine();
                if reconnect {
                    m.handle(Event::Inbound(Inbound::Hello(hello(800, 600))), now);
                    m.handle(Event::Disconnected { refused: false }, now);
                    m.handle(Event::Connected, now);
                }
                let msg = parse_inbound(raw.as_bytes()).unwrap();
                assert_eq!(
                    m.handle(Event::Inbound(msg), now),
                    vec![Action::End(EndReason::IdentityMismatch)]
                );
            }
        }
        let (mut m, now) = strict_machine();
        assert_eq!(
            m.handle(Event::Tick, now + Duration::from_secs(5)),
            vec![Action::End(EndReason::IdentityMismatch)]
        );
    }
    #[test]
    fn wifi_validates_all_hellos_before_dispatch_and_strips_cursor_port() {
        for (id, pv, w, scale) in [
            (None, Some(3), 800, 1.),
            (Some("other"), Some(3), 800, 1.),
            (Some("FAKE-3"), None, 800, 1.),
            (Some("FAKE-3"), Some(2), 800, 1.),
            (Some("FAKE-3"), Some(3), 0, 1.),
            (Some("FAKE-3"), Some(3), 800, 0.),
        ] {
            for repeat in [false, true] {
                let (mut m, now) = strict_machine();
                if repeat {
                    let actions = m.handle(
                        Event::Inbound(Inbound::Hello(hello_cursor(800, 600, 9001))),
                        now,
                    );
                    assert!(
                        actions.iter().any(
                            |a| matches!(a,Action::ApplyDisplay(h) if h.cursor_port.is_none())
                        )
                    );
                    assert!(m.last_hello().unwrap().cursor_port.is_none());
                }
                let mut h = hello(w, 900);
                h.id = id.map(str::to_owned);
                h.pv = pv;
                h.scale = scale;
                assert_eq!(
                    m.handle(Event::Inbound(Inbound::Hello(h)), now),
                    vec![Action::End(EndReason::IdentityMismatch)]
                );
            }
        }
    }

    #[tokio::test]
    async fn loopback_hello_welcome_and_kf_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let hello = br#"{"type":"hello","pixelsWide":2732,"pixelsHigh":2048,"scale":2,"id":"FAKE-3","pv":3}"#;
            tokio::io::AsyncWriteExt::write_all(&mut sock, &encode_frame(hello))
                .await
                .unwrap();
            // Read welcome.
            let welcome = read_frame(&mut sock, LengthLimits::sender_to_receiver())
                .await
                .unwrap();
            assert!(crate::wire::classify(&welcome) == crate::wire::Channel::Control);
            let v: serde_json::Value = serde_json::from_slice(&welcome).unwrap();
            assert_eq!(v["type"], "welcome");
            // Request a keyframe. The encoder handler owns production of the
            // fresh IDR; the session must not replay stale encoded bytes.
            tokio::io::AsyncWriteExt::write_all(&mut sock, &encode_frame(br#"{"type":"kf"}"#))
                .await
                .unwrap();
            sock
        });

        let stream = crate::transport::dial_timeout(addr, Duration::from_secs(1))
            .await
            .unwrap();
        let mut session = Session::new(SessionConfig::default());
        let mut handler = TestHandler {
            hellos: Vec::new(),
            rebuilds: Vec::new(),
            sleeping: 0,
        };
        let run = session.run(stream, &mut handler);
        tokio::select! {
            _ = run => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        let _ = server.await;
        assert_eq!(handler.hellos, vec![(2732, 2048)]);
    }
    #[tokio::test]
    async fn loopback_split_hello_survives_session_ticker() {
        // Regression: the 50 ms session ticker used to cancel a half-read
        // frame, so the JSON body was then parsed as a length header.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let hello = br#"{"type":"hello","pixelsWide":2732,"pixelsHigh":2048,"scale":2,"id":"FAKE-3","pv":3}"#;
            let wire = encode_frame(hello);
            tokio::io::AsyncWriteExt::write_all(&mut sock, &wire[..4])
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
            tokio::io::AsyncWriteExt::write_all(&mut sock, &wire[4..])
                .await
                .unwrap();
            // Pings may precede the welcome while the hello is in flight.
            loop {
                let frame = read_frame(&mut sock, LengthLimits::sender_to_receiver())
                    .await
                    .unwrap();
                let v: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                if v["type"] == "welcome" {
                    break;
                }
                assert_eq!(v["type"], "ping");
            }
            sock
        });

        let stream = crate::transport::dial_timeout(addr, Duration::from_secs(1))
            .await
            .unwrap();
        let mut session = Session::new(SessionConfig::default());
        let mut handler = TestHandler {
            hellos: Vec::new(),
            rebuilds: Vec::new(),
            sleeping: 0,
        };
        let run = session.run(stream, &mut handler);
        tokio::select! {
            _ = run => {}
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
        server.await.unwrap();
        assert_eq!(handler.hellos, vec![(2732, 2048)]);
    }

    #[test]
    fn unknown_message_types_are_bounded() {
        let mut machine = Machine::new(SessionConfig::default());
        let now = Instant::now();
        machine.handle(Event::Connected, now);
        let mut logged = 0usize;
        for i in 0..(MAX_UNKNOWN_TYPES + 200) {
            let type_name = format!("custom_unknown_{i}_{}", "x".repeat(200));
            let actions = machine.handle(
                Event::Inbound(Inbound::Unknown {
                    type_name,
                    raw: serde_json::json!({}),
                }),
                now,
            );
            for action in actions {
                if let Action::LogUnknownType(key) = action {
                    assert!(key.len() <= MAX_UNKNOWN_TYPE_LEN);
                    logged += 1;
                }
            }
        }
        assert_eq!(logged, MAX_UNKNOWN_TYPES);
        assert_eq!(machine.unknown_types.len(), MAX_UNKNOWN_TYPES);
    }
}
