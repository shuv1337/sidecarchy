//! Input injection back into the compositor (PLAN D6/M6).
//!
//! The iOS receiver sends `touch`, `scroll` and (at pv 3) `pencil` messages;
//! this module turns them into `zwlr_virtual_pointer_v1` requests. A pv-3
//! sender **must** consume `pencil`, because the receiver stops degrading the
//! stylus to `touch` as soon as the sender advertises pv 3 — so Pencil follows
//! the same pointer path as a finger, and only pressure/tilt are deferred.
//!
//! [`mod@pointer`] holds the protocol side; the semantics that matter (coordinate
//! mapping, scroll conversion, the button state machine, and the synthetic
//! `axis_stop` after 100 ms of silence) live in pure types there so they can be
//! tested without a compositor.

pub mod pointer;

use serde::Deserialize;

/// Touch phase from the wire (`PROTOCOL.md` §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TouchPhase {
    Began,
    Moved,
    Ended,
    Cancelled,
}

/// Pencil phase from the wire (pv 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PencilPhase {
    Down,
    Move,
    Up,
    Hover,
}

/// A receiver→sender input event, already parsed off the wire.
///
/// Coordinates are normalised 0..1 against the **video** image, with the origin
/// at the top left; scroll deltas are in video pixels with natural-scrolling
/// sign. Both are converted here, never by the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InputEvent {
    Touch {
        phase: TouchPhase,
        x: f64,
        y: f64,
    },
    Pencil {
        phase: PencilPhase,
        x: f64,
        y: f64,
        pressure: f64,
    },
    Scroll {
        dx: f64,
        dy: f64,
    },
    /// `proximity` (pv 3). Recorded for logging; hover already moves the
    /// pointer, and leaving proximity must not press or release anything.
    Proximity {
        entering: bool,
        x: f64,
        y: f64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phases_deserialize_from_the_wire_spelling() {
        assert_eq!(
            serde_json::from_str::<TouchPhase>("\"began\"").unwrap(),
            TouchPhase::Began
        );
        assert_eq!(
            serde_json::from_str::<TouchPhase>("\"cancelled\"").unwrap(),
            TouchPhase::Cancelled
        );
        assert_eq!(
            serde_json::from_str::<PencilPhase>("\"hover\"").unwrap(),
            PencilPhase::Hover
        );
        assert!(serde_json::from_str::<TouchPhase>("\"canceled\"").is_err());
    }
}
