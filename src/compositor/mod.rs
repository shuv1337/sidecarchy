//! Compositor abstraction (PLAN D3).
//!
//! Everything Hyprland-specific lives under [`hypr`]. The rest of the daemon
//! only ever sees this trait and the small value types below, so a portal or
//! `wlr-output-management` backend for Sway/KDE can be dropped in later without
//! touching session, capture or input code.
//!
//! The seam is deliberately narrow: create/resize/remove a single headless
//! output, read the monitor set back, re-apply the runtime rule after a config
//! reload, and snapshot/restore the workspaces that live on the output.

pub mod hypr;

use std::fmt;

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::mpsc;

/// Output rotation, mirroring `wl_output.transform` values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Transform {
    #[default]
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Transform {
    /// The integer the compositor uses (`wl_output.transform`).
    pub fn as_u32(self) -> u32 {
        match self {
            Transform::Normal => 0,
            Transform::Rotate90 => 1,
            Transform::Rotate180 => 2,
            Transform::Rotate270 => 3,
            Transform::Flipped => 4,
            Transform::Flipped90 => 5,
            Transform::Flipped180 => 6,
            Transform::Flipped270 => 7,
        }
    }

    /// Parse the integer the compositor reports. Unknown values become
    /// `Normal`, which is always safe.
    pub fn from_u32(v: u32) -> Self {
        match v {
            1 => Transform::Rotate90,
            2 => Transform::Rotate180,
            3 => Transform::Rotate270,
            4 => Transform::Flipped,
            5 => Transform::Flipped90,
            6 => Transform::Flipped180,
            7 => Transform::Flipped270,
            _ => Transform::Normal,
        }
    }

    /// True when the transform swaps width and height.
    pub fn swaps_axes(self) -> bool {
        matches!(
            self,
            Transform::Rotate90
                | Transform::Rotate270
                | Transform::Flipped90
                | Transform::Flipped270
        )
    }
}

/// Hyprland relative auto-placement keyword (`auto-right`, `auto-center-up`, …).
///
/// When set on a [`MonitorSpec`], the compositor places the output relative to
/// existing monitors instead of pinning explicit numeric coordinates, which
/// avoids displacing `auto`-positioned physical monitors (such as laptop
/// panels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoPosition {
    Right,
    Left,
    Up,
    Down,
    CenterRight,
    CenterLeft,
    CenterUp,
    CenterDown,
}

impl AutoPosition {
    /// Exact keyword parsed by Hyprland's `CMonitorRuleParser::parsePosition`.
    pub fn as_hypr_str(self) -> &'static str {
        match self {
            AutoPosition::Right => "auto-right",
            AutoPosition::Left => "auto-left",
            AutoPosition::Up => "auto-up",
            AutoPosition::Down => "auto-down",
            AutoPosition::CenterRight => "auto-center-right",
            AutoPosition::CenterLeft => "auto-center-left",
            AutoPosition::CenterUp => "auto-center-up",
            AutoPosition::CenterDown => "auto-center-down",
        }
    }
}

/// The output configuration we want a compositor to realise.
///
/// `width`/`height` are *physical* mode pixels (the iPad panel), `x`/`y` are
/// logical layout coordinates, and `scale` converts between them (PLAN D10).
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorSpec {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Refresh in millihertz, so `60000` is 60 Hz. Avoids float formatting.
    pub refresh_mhz: u32,
    pub x: i32,
    pub y: i32,
    /// Relative auto-placement keyword, when the compositor should place this
    /// output relative to existing monitors instead of pinning `(x, y)`.
    pub auto_position: Option<AutoPosition>,
    pub scale: f64,
    pub transform: Transform,
}

impl MonitorSpec {
    /// Logical size after scaling, rounded to whole logical pixels. With the
    /// D10 integer-scale rule this division is exact for the iPad.
    pub fn logical_size(&self) -> (i32, i32) {
        logical_size(self.width, self.height, self.scale)
    }

    /// `WIDTHxHEIGHT@REFRESH` as the compositor mode string.
    pub fn mode_string(&self) -> String {
        let hz = f64::from(self.refresh_mhz) / 1000.0;
        if (hz - hz.round()).abs() < 0.001 {
            format!("{}x{}@{}", self.width, self.height, hz.round() as u32)
        } else {
            format!("{}x{}@{hz:.3}", self.width, self.height)
        }
    }

    /// True when only the position changed, meaning no capture/encoder restart
    /// is needed (PLAN M2 rotation-vs-move distinction).
    pub fn same_dimensions(&self, other: &MonitorSpec) -> bool {
        self.width == other.width
            && self.height == other.height
            && (self.scale - other.scale).abs() < f64::EPSILON
            && self.transform == other.transform
    }
}

impl fmt::Display for MonitorSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.auto_position {
            Some(auto) => write!(
                f,
                "{} {} @ {}x{} ({}) scale {} transform {}",
                self.name,
                self.mode_string(),
                self.x,
                self.y,
                auto.as_hypr_str(),
                self.scale,
                self.transform.as_u32()
            ),
            None => write!(
                f,
                "{} {} @ {}x{} scale {} transform {}",
                self.name,
                self.mode_string(),
                self.x,
                self.y,
                self.scale,
                self.transform.as_u32()
            ),
        }
    }
}

/// Logical size for a physical mode at a scale, rounded half-up.
pub fn logical_size(width: u32, height: u32, scale: f64) -> (i32, i32) {
    let scale = if scale > 0.0 { scale } else { 1.0 };
    (
        (f64::from(width) / scale).round() as i32,
        (f64::from(height) / scale).round() as i32,
    )
}

/// A monitor as the compositor currently reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInfo {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub backend: Option<String>,
    /// Physical mode pixels.
    pub width: u32,
    pub height: u32,
    pub refresh_hz: f64,
    /// Logical position.
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub transform: Transform,
    pub disabled: bool,
    pub focused: bool,
    /// `(numeric id, name)` of the workspace currently shown, when reported.
    pub active_workspace: Option<(Option<i64>, String)>,
}

impl MonitorInfo {
    /// Logical size in layout coordinates.
    pub fn logical_size(&self) -> (i32, i32) {
        let (w, h) = logical_size(self.width, self.height, self.scale);
        if self.transform.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Right edge in logical coordinates (exclusive).
    pub fn right(&self) -> i32 {
        self.x + self.logical_size().0
    }

    /// Bottom edge in logical coordinates (exclusive).
    pub fn bottom(&self) -> i32 {
        self.y + self.logical_size().1
    }

    /// Heuristic for "this is a virtual/headless output".
    ///
    /// Physical monitors always come with a make/model description from EDID;
    /// Hyprland's headless outputs have an empty description and a
    /// `HEADLESS-*` default name. This is only ever consulted *together with*
    /// membership in our own ledger, so a false positive cannot cost a real
    /// monitor (see [`crate::state::StateStore::plan_sweep`]).
    pub fn is_virtual(&self) -> bool {
        if let Some(backend) = &self.backend {
            return backend == "headless";
        }
        let d = self.description.trim().to_ascii_lowercase();
        self.name.starts_with("HEADLESS-")
            || d.is_empty()
            || d.contains("headless")
            || d.contains("virtual")
    }
}

/// A workspace as the compositor reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceInfo {
    pub id: Option<i64>,
    pub name: String,
    pub address: String,
    pub is_special: bool,
    pub monitor: String,
    pub windows: u32,
}

/// The workspaces that were on an output before it was torn down, so they can
/// be pulled back afterwards (PLAN M7 — Hyprland migrates them on removal,
/// verified live: `moveworkspace>>7,HDMI-A-1` follows `output remove`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceSnapshot {
    /// Output the workspaces were taken from.
    pub output: String,
    /// Regular workspace addresses in compositor report order.
    pub workspaces: Vec<String>,
}

impl WorkspaceSnapshot {
    pub fn is_empty(&self) -> bool {
        self.workspaces.is_empty()
    }
}

/// A live headless output owned by this process.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputHandle {
    /// The name the compositor actually uses. Capture and input key off this.
    pub name: String,
    /// The name we asked for.
    pub requested_name: String,
    /// False when the compositor assigned its own name and we adopted it.
    pub name_preserved: bool,
    /// The spec last applied.
    pub spec: MonitorSpec,
}

/// Compositor events this daemon reacts to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompositorEvent {
    /// An output appeared, by name.
    MonitorAdded(String),
    /// An output vanished, by name.
    MonitorRemoved(String),
    /// The user's config was reloaded: runtime rules are gone and must be
    /// re-applied (PLAN lifecycle step 3).
    ConfigReloaded,
    /// A workspace moved between monitors: `(workspace, monitor)`.
    WorkspaceMoved { workspace: String, monitor: String },
    /// Anything else, as `(event name, payload)`. Kept so the event loop can
    /// log without this enum needing to know every Hyprland event.
    Other(String, String),
}

/// Operations on a compositor's output layout.
///
/// Implementations must be safe to call concurrently from several tasks; the
/// Hyprland one is, because each request is an independent IPC round trip.
#[async_trait]
pub trait Compositor: Send + Sync {
    /// A short name for logs, e.g. `"hyprland 0.56.2"`.
    fn describe(&self) -> String;

    /// Current monitor set.
    async fn monitors(&self) -> Result<Vec<MonitorInfo>>;

    /// Current workspace set.
    async fn workspaces(&self) -> Result<Vec<WorkspaceInfo>>;

    /// Create a headless output matching `spec`.
    ///
    /// Implementations must apply the runtime rule *before* creating whenever
    /// the compositor honours a requested name, and otherwise identify the
    /// newly assigned output by monitor-set diff and apply the rule
    /// immediately afterwards (PLAN lifecycle step 1).
    async fn create(&self, spec: &MonitorSpec) -> Result<OutputHandle>;

    /// Change the mode/position/scale of an existing output *in place*.
    async fn resize(&self, handle: &mut OutputHandle, spec: &MonitorSpec) -> Result<()>;

    /// Re-issue the runtime rule for an output without recreating it. Called
    /// after `configreloaded`.
    async fn reapply(&self, handle: &OutputHandle) -> Result<()>;

    /// Remove an output.
    async fn remove(&self, handle: &OutputHandle) -> Result<()>;

    /// Remove an output by name, for stale-ledger sweeps where no handle
    /// exists.
    async fn remove_named(&self, name: &str) -> Result<()>;

    /// Names of the workspaces currently assigned to `output`.
    async fn snapshot_workspaces(&self, output: &str) -> Result<WorkspaceSnapshot>;

    /// Move each snapshotted workspace back onto `output`. Workspaces that no
    /// longer exist are skipped, not an error.
    async fn restore_workspaces(&self, snapshot: &WorkspaceSnapshot, output: &str) -> Result<()>;

    /// Subscribe to compositor events. Each call yields an independent stream.
    async fn events(&self) -> Result<mpsc::Receiver<CompositorEvent>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, w: u32, h: u32, x: i32, y: i32, scale: f64, desc: &str) -> MonitorInfo {
        MonitorInfo {
            id: 0,
            name: name.into(),
            description: desc.into(),
            backend: None,
            width: w,
            height: h,
            refresh_hz: 60.0,
            x,
            y,
            scale,
            transform: Transform::Normal,
            disabled: false,
            focused: false,
            active_workspace: None,
        }
    }

    #[test]
    fn logical_size_matches_the_live_layout() {
        // Verified on the target machine: 3840x2160 at 1.5 is 2560x1440 logical.
        let m = mon("DP-1", 3840, 2160, 2560, 0, 1.5, "Dell");
        assert_eq!(m.logical_size(), (2560, 1440));
        assert_eq!(m.right(), 5120);
        assert_eq!(m.bottom(), 1440);
    }

    #[test]
    fn ipad_scale_two_is_exact() {
        let (w, h) = logical_size(2732, 2048, 2.0);
        assert_eq!((w, h), (1366, 1024));
    }

    #[test]
    fn rotation_swaps_logical_axes() {
        let mut m = mon("OD-x", 2732, 2048, 0, 0, 2.0, "");
        assert_eq!(m.logical_size(), (1366, 1024));
        m.transform = Transform::Rotate90;
        assert_eq!(m.logical_size(), (1024, 1366));
    }

    #[test]
    fn mode_string_drops_trailing_zeros() {
        let spec = MonitorSpec {
            name: "OD-a".into(),
            width: 2732,
            height: 2048,
            refresh_mhz: 60_000,
            x: 0,
            y: 0,
            auto_position: None,
            scale: 2.0,
            transform: Transform::Normal,
        };
        assert_eq!(spec.mode_string(), "2732x2048@60");
        let odd = MonitorSpec {
            refresh_mhz: 59_940,
            ..spec
        };
        assert_eq!(odd.mode_string(), "2732x2048@59.940");
    }

    #[test]
    fn virtual_detection_never_fires_on_a_real_monitor() {
        assert!(
            !mon(
                "DP-1",
                3840,
                2160,
                0,
                0,
                1.5,
                "Dell Inc. DELL S2722QC BY6ZH24"
            )
            .is_virtual()
        );
        assert!(mon("OD-abc", 2732, 2048, 0, 0, 2.0, "").is_virtual());
        assert!(mon("HEADLESS-2", 1920, 1080, 0, 0, 1.0, "Some Desc").is_virtual());
    }

    #[test]
    fn same_dimensions_ignores_position() {
        let a = MonitorSpec {
            name: "OD-a".into(),
            width: 2732,
            height: 2048,
            refresh_mhz: 60_000,
            x: 0,
            y: 0,
            auto_position: None,
            scale: 2.0,
            transform: Transform::Normal,
        };
        let moved = MonitorSpec {
            x: 5120,
            auto_position: Some(AutoPosition::Right),
            ..a.clone()
        };
        let rotated = MonitorSpec {
            width: 2048,
            height: 2732,
            ..a.clone()
        };
        assert!(a.same_dimensions(&moved));
        assert!(!a.same_dimensions(&rotated));
    }

    #[test]
    fn auto_position_keywords_match_hyprland_parser() {
        assert_eq!(AutoPosition::Right.as_hypr_str(), "auto-right");
        assert_eq!(AutoPosition::Left.as_hypr_str(), "auto-left");
        assert_eq!(AutoPosition::Up.as_hypr_str(), "auto-up");
        assert_eq!(AutoPosition::Down.as_hypr_str(), "auto-down");
        assert_eq!(AutoPosition::CenterRight.as_hypr_str(), "auto-center-right");
        assert_eq!(AutoPosition::CenterLeft.as_hypr_str(), "auto-center-left");
        assert_eq!(AutoPosition::CenterUp.as_hypr_str(), "auto-center-up");
        assert_eq!(AutoPosition::CenterDown.as_hypr_str(), "auto-center-down");
    }

    #[test]
    fn transform_round_trips() {
        for v in 0..8u32 {
            assert_eq!(Transform::from_u32(v).as_u32(), v);
        }
        assert_eq!(Transform::from_u32(99), Transform::Normal);
    }
}
