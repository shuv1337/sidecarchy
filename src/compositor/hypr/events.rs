//! Hyprland event socket (`.socket2.sock`).
//!
//! Lines are `name>>payload`, newline separated, with no framing beyond that.
//! The reader owns a background task, reconnects with backoff when Hyprland
//! restarts, and forwards only the events the daemon acts on; everything else
//! becomes [`CompositorEvent::Other`] so the caller can log it without this
//! module needing to track Hyprland's whole event vocabulary.
//!
//! Verified live on 0.56.2 — the exact sequence around a headless output is:
//!
//! ```text
//! monitoradded>>OD-test2
//! monitoraddedv2>>2,OD-test2,
//! ...
//! moveworkspace>>7,HDMI-A-1        <- the compositor migrates workspaces
//! monitorremoved>>OD-test2
//! monitorremovedv2>>2,OD-test2,
//! ```
//!
//! Only the non-`v2` forms are translated, so a single compositor action never
//! produces two identical events.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::compositor::CompositorEvent;

/// Channel depth. Hyprland can burst a few dozen lines when a monitor appears
/// (workspace create/move/focus); this absorbs that without blocking the
/// socket reader.
const CHANNEL_CAPACITY: usize = 256;

const RECONNECT_MIN: Duration = Duration::from_millis(200);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Parse one raw event line into a [`CompositorEvent`].
///
/// Pure, so the whole translation table is unit-testable without a compositor.
/// Returns `None` for blank lines and for the `v2` duplicates.
pub fn parse_event_line(line: &str) -> Option<CompositorEvent> {
    let line = line.trim_matches(|c: char| c == '\r' || c == '\n' || c == ' ' || c == '\t');
    if line.is_empty() {
        return None;
    }
    let (name, payload) = line.split_once(">>").unwrap_or((line, ""));
    match name {
        // `v2` variants carry the same information with an id prefix; ignoring
        // them keeps one compositor action equal to one event.
        n if n.ends_with("v2") => None,
        "monitoradded" => Some(CompositorEvent::MonitorAdded(payload.to_string())),
        "monitorremoved" => Some(CompositorEvent::MonitorRemoved(payload.to_string())),
        "configreloaded" => Some(CompositorEvent::ConfigReloaded),
        "moveworkspace" => {
            let (workspace, monitor) = payload.split_once(',')?;
            Some(CompositorEvent::WorkspaceMoved {
                workspace: workspace.to_string(),
                monitor: monitor.to_string(),
            })
        }
        other => Some(CompositorEvent::Other(
            other.to_string(),
            payload.to_string(),
        )),
    }
}

/// A running subscription to the event socket.
///
/// Dropping the receiver ends the background task at its next send.
pub struct EventStream {
    task: tokio::task::JoinHandle<()>,
}

impl EventStream {
    /// Start reading `socket` and forwarding translated events.
    pub fn spawn(socket: PathBuf) -> (Self, mpsc::Receiver<CompositorEvent>) {
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        let task = tokio::spawn(async move { run(socket, tx).await });
        (Self { task }, rx)
    }

    /// Stop the reader.
    pub fn abort(&self) {
        self.task.abort();
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Start a reader whose lifetime is tied to the returned receiver rather than
/// to an [`EventStream`] handle. The task ends on its own once the receiver is
/// dropped, which is what [`crate::compositor::Compositor::events`] wants.
pub fn spawn_detached(socket: PathBuf) -> mpsc::Receiver<CompositorEvent> {
    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    tokio::spawn(async move { run(socket, tx).await });
    rx
}

async fn run(socket: PathBuf, tx: mpsc::Sender<CompositorEvent>) {
    let mut backoff = RECONNECT_MIN;
    loop {
        match read_until_eof(&socket, &tx).await {
            Ok(()) => {
                // Clean EOF: Hyprland closed the socket, usually because it is
                // exiting or restarting. Retry from the shortest backoff.
                tracing::debug!("Hyprland event socket closed; reconnecting");
                backoff = RECONNECT_MIN;
            }
            Err(err) if tx.is_closed() => {
                tracing::trace!(error = %err, "event consumer gone; stopping reader");
                return;
            }
            Err(err) => {
                tracing::warn!(error = %err, backoff_ms = backoff.as_millis(), "Hyprland event socket error");
            }
        }
        if tx.is_closed() {
            return;
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(RECONNECT_MAX);
    }
}

async fn read_until_eof(socket: &Path, tx: &mpsc::Sender<CompositorEvent>) -> Result<()> {
    let stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("connecting to {}", socket.display()))?;
    let mut lines = BufReader::new(stream).lines();
    while let Some(line) = lines.next_line().await.context("reading event socket")? {
        let Some(event) = parse_event_line(&line) else {
            continue;
        };
        if tx.send(event).await.is_err() {
            // Consumer dropped: this is a normal shutdown, not an error.
            return Ok(());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_the_events_we_act_on() {
        assert_eq!(
            parse_event_line("monitoradded>>OD-test2"),
            Some(CompositorEvent::MonitorAdded("OD-test2".into()))
        );
        assert_eq!(
            parse_event_line("monitorremoved>>OD-test2"),
            Some(CompositorEvent::MonitorRemoved("OD-test2".into()))
        );
        assert_eq!(
            parse_event_line("configreloaded>>"),
            Some(CompositorEvent::ConfigReloaded)
        );
        assert_eq!(
            parse_event_line("moveworkspace>>7,HDMI-A-1"),
            Some(CompositorEvent::WorkspaceMoved {
                workspace: "7".into(),
                monitor: "HDMI-A-1".into()
            })
        );
    }

    #[test]
    fn v2_duplicates_are_dropped() {
        assert_eq!(parse_event_line("monitoraddedv2>>2,OD-test2,"), None);
        assert_eq!(parse_event_line("monitorremovedv2>>2,OD-test2,"), None);
        assert_eq!(parse_event_line("moveworkspacev2>>7,7,HDMI-A-1"), None);
    }

    #[test]
    fn unknown_events_survive_as_other() {
        assert_eq!(
            parse_event_line("openlayer>>omarchy-bar"),
            Some(CompositorEvent::Other(
                "openlayer".into(),
                "omarchy-bar".into()
            ))
        );
        assert_eq!(
            parse_event_line("activewindow>>com.mitchellh.ghostty,Terminal"),
            Some(CompositorEvent::Other(
                "activewindow".into(),
                "com.mitchellh.ghostty,Terminal".into()
            ))
        );
    }

    #[test]
    fn blank_and_malformed_lines_do_not_panic() {
        assert_eq!(parse_event_line(""), None);
        assert_eq!(parse_event_line("   \n"), None);
        // moveworkspace without a comma is malformed and must be dropped.
        assert_eq!(parse_event_line("moveworkspace>>7"), None);
    }

    #[test]
    fn a_monitor_name_containing_a_comma_is_kept_whole() {
        assert_eq!(
            parse_event_line("monitoradded>>weird,name"),
            Some(CompositorEvent::MonitorAdded("weird,name".into()))
        );
    }

    /// The exact burst captured live around create+remove of a headless output.
    #[test]
    fn live_capture_replay_yields_the_expected_actions() {
        let capture = "\
createworkspace>>7
createworkspacev2>>7,7
monitoradded>>OD-test2
monitoraddedv2>>2,OD-test2,
focusedmon>>OD-test2,7
moveworkspace>>7,HDMI-A-1
moveworkspacev2>>7,7,HDMI-A-1
monitorremoved>>OD-test2
monitorremovedv2>>2,OD-test2,
destroyworkspace>>7
";
        let events: Vec<_> = capture
            .lines()
            .filter_map(parse_event_line)
            .filter(|e| !matches!(e, CompositorEvent::Other(..)))
            .collect();
        assert_eq!(
            events,
            vec![
                CompositorEvent::MonitorAdded("OD-test2".into()),
                CompositorEvent::WorkspaceMoved {
                    workspace: "7".into(),
                    monitor: "HDMI-A-1".into()
                },
                CompositorEvent::MonitorRemoved("OD-test2".into()),
            ]
        );
    }
}
