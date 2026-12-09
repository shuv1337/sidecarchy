//! Pure placement math (PLAN M2). No IO, no compositor, fully unit-tested.
//!
//! Given the iPad panel from `hello`, a placement preference and the monitors
//! the compositor currently reports, produce the [`MonitorSpec`] to realise.
//! Everything here works in *logical* layout coordinates, because that is what
//! Hyprland's `position` field means; physical mode pixels only appear in the
//! mode string.

use crate::compositor::{AutoPosition, MonitorInfo, MonitorSpec, Transform, logical_size};

/// The iPad panel as described by `hello`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelSize {
    /// `hello.pixelsWide`, in the panel's current orientation.
    pub width: u32,
    /// `hello.pixelsHigh`.
    pub height: u32,
    /// `hello.scale`, normally 2 on an iPad (PLAN D10).
    pub scale: f64,
}

impl PanelSize {
    pub fn new(width: u32, height: u32, scale: f64) -> Self {
        Self {
            width,
            height,
            scale,
        }
    }

    /// Logical size the panel will occupy in the layout.
    pub fn logical_size(&self) -> (i32, i32) {
        logical_size(self.width, self.height, self.scale)
    }

    /// True when the panel is taller than it is wide.
    pub fn is_portrait(&self) -> bool {
        self.height > self.width
    }
}

/// Where to put the new display relative to the existing ones.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Placement {
    /// Right of the rightmost monitor (PLAN D11 default).
    #[default]
    Right,
    /// Left of the leftmost monitor.
    Left,
    /// Above the topmost monitor.
    Above,
    /// Below the bottommost monitor.
    Below,
    /// Exact logical coordinates from config or CLI.
    Manual { x: i32, y: i32 },
}

/// How to line the new display up on the axis the placement does not fix.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Align {
    /// Top for left/right, left for above/below. The D11 default.
    #[default]
    Start,
    /// Centred on the existing layout's extent.
    Center,
    /// Bottom for left/right, right for above/below.
    End,
}

/// Everything the planner needs besides the panel and the current monitors.
#[derive(Clone, Debug)]
pub struct LayoutPrefs {
    /// Requested output name, e.g. `OD-1a2b3c4d`.
    pub name: String,
    pub placement: Placement,
    pub align: Align,
    /// Overrides `PanelSize::scale` when set (`--scale`).
    pub scale_override: Option<f64>,
    /// Refresh to request, in millihertz.
    pub refresh_mhz: u32,
    pub transform: Transform,
}

impl LayoutPrefs {
    /// Defaults matching PLAN D11: to the right, top-aligned, 60 Hz.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            placement: Placement::Right,
            align: Align::Start,
            scale_override: None,
            refresh_mhz: 60_000,
            transform: Transform::Normal,
        }
    }
}

/// Sanitised output name for a device id: `OD-` plus up to eight lowercase
/// alphanumerics. Hyprland output names end up in config strings and window
/// rules, so anything exotic is stripped rather than escaped.
pub fn output_name_for_device(device_id: &str) -> String {
    let short: String = device_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .flat_map(char::to_lowercase)
        .collect();
    if short.is_empty() {
        "od-display".to_string()
    } else {
        format!("OD-{short}")
    }
}

/// The bounding box of a set of monitors in logical coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutExtent {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LayoutExtent {
    pub fn right(&self) -> i32 {
        self.x + self.width
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }
}

/// Bounding box over every enabled monitor. `None` when there are none.
pub fn extent(monitors: &[MonitorInfo]) -> Option<LayoutExtent> {
    let mut it = monitors.iter().filter(|m| !m.disabled);
    let first = it.next()?;
    let (mut x0, mut y0) = (first.x, first.y);
    let (mut x1, mut y1) = (first.right(), first.bottom());
    for m in it {
        x0 = x0.min(m.x);
        y0 = y0.min(m.y);
        x1 = x1.max(m.right());
        y1 = y1.max(m.bottom());
    }
    Some(LayoutExtent {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// Plan the output for `panel` given the current `monitors`.
///
/// Monitors named `exclude` (our own output, when replanning a rotation) are
/// ignored so the display never places itself relative to itself.
pub fn plan(
    panel: &PanelSize,
    prefs: &LayoutPrefs,
    monitors: &[MonitorInfo],
    exclude: Option<&str>,
) -> MonitorSpec {
    let scale = prefs
        .scale_override
        .filter(|s| *s > 0.0)
        .unwrap_or(if panel.scale > 0.0 { panel.scale } else { 1.0 });

    let (lw, lh) = logical_size(panel.width, panel.height, scale);
    // The layout box is the rotated one; the mode string stays in panel order.
    let (box_w, box_h) = if prefs.transform.swaps_axes() {
        (lh, lw)
    } else {
        (lw, lh)
    };

    let others: Vec<MonitorInfo> = monitors
        .iter()
        .filter(|m| exclude.is_none_or(|n| m.name != n))
        .cloned()
        .collect();

    let (x, y) = match prefs.placement {
        Placement::Manual { x, y } => (x, y),
        _ => match extent(&others) {
            None => (0, 0),
            Some(e) => match prefs.placement {
                Placement::Right => (e.right(), align_on(e.y, e.height, box_h, prefs.align)),
                Placement::Left => (e.x - box_w, align_on(e.y, e.height, box_h, prefs.align)),
                Placement::Above => (align_on(e.x, e.width, box_w, prefs.align), e.y - box_h),
                Placement::Below => (align_on(e.x, e.width, box_w, prefs.align), e.bottom()),
                Placement::Manual { .. } => unreachable!("handled above"),
            },
        },
    };

    let auto_position = match (prefs.placement, prefs.align) {
        (Placement::Right, Align::Start) => Some(AutoPosition::Right),
        (Placement::Left, Align::Start) => Some(AutoPosition::Left),
        (Placement::Above, Align::Start) => Some(AutoPosition::Up),
        (Placement::Below, Align::Start) => Some(AutoPosition::Down),
        (Placement::Right, Align::Center) => Some(AutoPosition::CenterRight),
        (Placement::Left, Align::Center) => Some(AutoPosition::CenterLeft),
        (Placement::Above, Align::Center) => Some(AutoPosition::CenterUp),
        (Placement::Below, Align::Center) => Some(AutoPosition::CenterDown),
        (Placement::Manual { .. }, _) | (_, Align::End) => None,
    };

    MonitorSpec {
        name: prefs.name.clone(),
        width: panel.width,
        height: panel.height,
        refresh_mhz: if prefs.refresh_mhz == 0 {
            60_000
        } else {
            prefs.refresh_mhz
        },
        x,
        y,
        auto_position,
        scale,
        transform: prefs.transform,
    }
}

/// Position along the free axis: `origin`/`span` describe the existing layout,
/// `size` is ours.
fn align_on(origin: i32, span: i32, size: i32, align: Align) -> i32 {
    match align {
        Align::Start => origin,
        Align::Center => origin + (span - size) / 2,
        Align::End => origin + span - size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, w: u32, h: u32, x: i32, y: i32, scale: f64) -> MonitorInfo {
        MonitorInfo {
            id: 0,
            name: name.into(),
            description: "Dell Inc. DELL S2722QC".into(),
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

    /// The exact live layout on the target machine.
    fn live() -> Vec<MonitorInfo> {
        vec![
            mon("HDMI-A-1", 3840, 2160, 0, 0, 1.5),
            mon("DP-1", 3840, 2160, 2560, 0, 1.5),
        ]
    }

    fn ipad() -> PanelSize {
        PanelSize::new(2732, 2048, 2.0)
    }

    #[test]
    fn default_right_matches_the_plan_acceptance_number() {
        // PLAN M2 done-when: x=5120, y=0, 1366x1024 logical.
        let spec = plan(&ipad(), &LayoutPrefs::new("OD-test"), &live(), None);
        assert_eq!((spec.x, spec.y), (5120, 0));
        assert_eq!(spec.logical_size(), (1366, 1024));
        assert_eq!(spec.mode_string(), "2732x2048@60");
        assert_eq!(spec.scale, 2.0);
    }

    #[test]
    fn left_places_before_the_leftmost_monitor() {
        let prefs = LayoutPrefs {
            placement: Placement::Left,
            ..LayoutPrefs::new("OD-a")
        };
        let spec = plan(&ipad(), &prefs, &live(), None);
        assert_eq!((spec.x, spec.y), (-1366, 0));
    }

    #[test]
    fn above_and_below_use_the_vertical_extent() {
        let above = plan(
            &ipad(),
            &LayoutPrefs {
                placement: Placement::Above,
                ..LayoutPrefs::new("OD-a")
            },
            &live(),
            None,
        );
        assert_eq!((above.x, above.y), (0, -1024));
        let below = plan(
            &ipad(),
            &LayoutPrefs {
                placement: Placement::Below,
                ..LayoutPrefs::new("OD-a")
            },
            &live(),
            None,
        );
        assert_eq!((below.x, below.y), (0, 1440));
    }

    #[test]
    fn center_alignment_centres_on_the_free_axis() {
        let prefs = LayoutPrefs {
            placement: Placement::Right,
            align: Align::Center,
            ..LayoutPrefs::new("OD-a")
        };
        let spec = plan(&ipad(), &prefs, &live(), None);
        // layout height 1440, ours 1024 -> (1440-1024)/2 = 208
        assert_eq!((spec.x, spec.y), (5120, 208));
    }

    #[test]
    fn end_alignment_bottom_aligns() {
        let prefs = LayoutPrefs {
            placement: Placement::Right,
            align: Align::End,
            ..LayoutPrefs::new("OD-a")
        };
        let spec = plan(&ipad(), &prefs, &live(), None);
        assert_eq!((spec.x, spec.y), (5120, 416));
    }

    #[test]
    fn manual_placement_wins_over_the_extent() {
        let prefs = LayoutPrefs {
            placement: Placement::Manual { x: -500, y: 300 },
            ..LayoutPrefs::new("OD-a")
        };
        let spec = plan(&ipad(), &prefs, &live(), None);
        assert_eq!((spec.x, spec.y), (-500, 300));
    }

    #[test]
    fn no_monitors_lands_at_the_origin() {
        let spec = plan(&ipad(), &LayoutPrefs::new("OD-a"), &[], None);
        assert_eq!((spec.x, spec.y), (0, 0));
    }

    #[test]
    fn replanning_excludes_our_own_output() {
        let mut mons = live();
        mons.push(mon("OD-a", 2732, 2048, 5120, 0, 2.0));
        // Without the exclusion this would march right to 6486 on every rehello.
        let spec = plan(&ipad(), &LayoutPrefs::new("OD-a"), &mons, Some("OD-a"));
        assert_eq!((spec.x, spec.y), (5120, 0));
        let unexcluded = plan(&ipad(), &LayoutPrefs::new("OD-a"), &mons, None);
        assert_eq!(unexcluded.x, 6486);
    }

    #[test]
    fn disabled_monitors_do_not_extend_the_layout() {
        let mut mons = live();
        mons.push(MonitorInfo {
            disabled: true,
            ..mon("DP-2", 3840, 2160, 10_000, 0, 1.0)
        });
        let spec = plan(&ipad(), &LayoutPrefs::new("OD-a"), &mons, None);
        assert_eq!(spec.x, 5120);
    }

    #[test]
    fn rotation_uses_the_rotated_box_but_keeps_the_panel_mode() {
        let prefs = LayoutPrefs {
            transform: Transform::Rotate90,
            ..LayoutPrefs::new("OD-a")
        };
        let spec = plan(&ipad(), &prefs, &live(), None);
        assert_eq!(spec.mode_string(), "2732x2048@60");
        assert_eq!(spec.transform, Transform::Rotate90);
        assert_eq!((spec.x, spec.y), (5120, 0));
        // Rotated box is 1024x1366; centring proves the rotated height is used.
        let centred = plan(
            &ipad(),
            &LayoutPrefs {
                align: Align::Center,
                ..prefs
            },
            &live(),
            None,
        );
        assert_eq!(centred.y, (1440 - 1366) / 2);
    }

    #[test]
    fn portrait_panel_from_a_rotated_ipad() {
        // The iPad rotating sends a new hello with swapped dimensions (M2).
        let portrait = PanelSize::new(2048, 2732, 2.0);
        assert!(portrait.is_portrait());
        let spec = plan(&portrait, &LayoutPrefs::new("OD-a"), &live(), None);
        assert_eq!(spec.logical_size(), (1024, 1366));
        assert_eq!(spec.mode_string(), "2048x2732@60");
        assert_eq!((spec.x, spec.y), (5120, 0));
    }

    #[test]
    fn scale_override_changes_the_logical_size_only() {
        let prefs = LayoutPrefs {
            scale_override: Some(1.0),
            ..LayoutPrefs::new("OD-a")
        };
        let spec = plan(&ipad(), &prefs, &live(), None);
        assert_eq!(spec.scale, 1.0);
        assert_eq!(spec.logical_size(), (2732, 2048));
        assert_eq!(spec.mode_string(), "2732x2048@60");
    }

    #[test]
    fn fractional_scale_neighbours_round_consistently() {
        // A 1.5-scaled 2560x1600 neighbour is 1707x1067 logical (round half up).
        let mons = vec![mon("eDP-1", 2560, 1600, 0, 0, 1.5)];
        let spec = plan(&ipad(), &LayoutPrefs::new("OD-a"), &mons, None);
        assert_eq!(mons[0].logical_size(), (1707, 1067));
        assert_eq!(spec.x, 1707);
    }

    #[test]
    fn extent_covers_negative_coordinates() {
        let mons = vec![
            mon("A", 1920, 1080, -1920, -1080, 1.0),
            mon("B", 1920, 1080, 0, 0, 1.0),
        ];
        let e = extent(&mons).unwrap();
        assert_eq!((e.x, e.y, e.width, e.height), (-1920, -1080, 3840, 2160));
    }

    #[test]
    fn zero_refresh_falls_back_to_sixty() {
        let prefs = LayoutPrefs {
            refresh_mhz: 0,
            ..LayoutPrefs::new("OD-a")
        };
        assert_eq!(plan(&ipad(), &prefs, &live(), None).refresh_mhz, 60_000);
    }

    #[test]
    fn output_names_are_sanitised() {
        assert_eq!(output_name_for_device("1A2B-3C4D-5E6F"), "OD-1a2b3c4d");
        assert_eq!(output_name_for_device("!!!"), "od-display");
        assert_eq!(output_name_for_device("ab"), "OD-ab");
    }

    #[test]
    fn auto_position_matches_every_placement_and_align_combination() {
        let cases = [
            (Placement::Right, Align::Start, Some(AutoPosition::Right)),
            (Placement::Left, Align::Start, Some(AutoPosition::Left)),
            (Placement::Above, Align::Start, Some(AutoPosition::Up)),
            (Placement::Below, Align::Start, Some(AutoPosition::Down)),
            (
                Placement::Right,
                Align::Center,
                Some(AutoPosition::CenterRight),
            ),
            (
                Placement::Left,
                Align::Center,
                Some(AutoPosition::CenterLeft),
            ),
            (
                Placement::Above,
                Align::Center,
                Some(AutoPosition::CenterUp),
            ),
            (
                Placement::Below,
                Align::Center,
                Some(AutoPosition::CenterDown),
            ),
            (Placement::Right, Align::End, None),
            (Placement::Left, Align::End, None),
            (Placement::Above, Align::End, None),
            (Placement::Below, Align::End, None),
            (Placement::Manual { x: 100, y: 200 }, Align::Start, None),
            (Placement::Manual { x: 100, y: 200 }, Align::Center, None),
            (Placement::Manual { x: 100, y: 200 }, Align::End, None),
        ];

        for (placement, align, expected) in cases {
            let prefs = LayoutPrefs {
                placement,
                align,
                ..LayoutPrefs::new("OD-a")
            };
            let spec = plan(&ipad(), &prefs, &live(), None);
            assert_eq!(
                spec.auto_position, expected,
                "mismatch for ({placement:?}, {align:?})"
            );
        }
    }
}
