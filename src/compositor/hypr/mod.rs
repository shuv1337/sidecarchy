//! Hyprland backend for [`Compositor`] (PLAN M2/M7).
//!
//! Tested against **Hyprland 0.56.2**. The output lifecycle is the riskiest
//! surface in the project, so the order of operations below is deliberate and
//! matches the plan's lifecycle section step for step:
//!
//! 1. Apply the `hl.monitor` rule for the requested name **before** creating,
//!    so the user's catch-all `hl.monitor({output="", ...})` rule never claims
//!    the new output first.
//! 2. `output create headless <name>`.
//! 3. Read the monitor set back and diff it against the snapshot taken before
//!    the create. If the compositor honoured the requested name we find it
//!    directly; if it assigned its own (`HEADLESS-*`), the diff identifies it,
//!    we adopt that name, re-apply the rule against the real name and accept
//!    the one-time reflow.
//! 4. Re-apply the rule on `configreloaded`, because runtime rules do not
//!    survive a reload.
//!
//! Name preservation was verified working on 0.56.2 even though the local
//! `hyprctl output --help` does not document the argument; the fallback path
//! exists for builds where it is not.

pub mod ctl;
pub mod events;
pub mod layout;

use std::collections::HashSet;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use tokio::sync::mpsc;

use crate::compositor::{
    AutoPosition, Compositor, CompositorEvent, MonitorInfo, MonitorSpec, OutputHandle,
    WorkspaceInfo, WorkspaceSnapshot,
};
use crate::state::LiveOutput;
use ctl::{CursorPos, Hyprctl, MonitorRule};

/// How long to wait for a freshly created output to show up in `monitors`.
const CREATE_SETTLE_TIMEOUT: Duration = Duration::from_secs(3);
/// Best-effort wait for Omarchy bar/background layer surfaces on a new output
/// so the first streamed frame avoids capturing unstyled compositor empty space.
const LAYER_SETTLE_TIMEOUT: Duration = Duration::from_millis(800);
/// Poll interval while waiting. `output create` is synchronous in practice but
/// the monitor list is refreshed asynchronously.
const SETTLE_POLL: Duration = Duration::from_millis(50);

/// Hyprland implementation of [`Compositor`].
#[derive(Clone, Debug)]
pub struct HyprCompositor {
    ctl: Hyprctl,
    version: String,
}

impl HyprCompositor {
    /// Connect to the Hyprland instance named by the environment.
    pub async fn connect() -> Result<Self> {
        let ctl = Hyprctl::from_env()?;
        let version = ctl
            .version()
            .await
            .unwrap_or_else(|_| "hyprland (unknown)".into());
        Ok(Self { ctl, version })
    }

    /// Wrap an existing control handle, for tests and the smoke script.
    pub async fn with_ctl(ctl: Hyprctl) -> Result<Self> {
        let version = ctl
            .version()
            .await
            .unwrap_or_else(|_| "hyprland (unknown)".into());
        Ok(Self { ctl, version })
    }

    /// The underlying control channel, for callers that need a raw dispatch.
    pub fn ctl(&self) -> &Hyprctl {
        &self.ctl
    }

    /// Monitor names as [`LiveOutput`] for [`crate::state::StateStore::plan_sweep`].
    pub async fn live_outputs(&self) -> Result<Vec<LiveOutput>> {
        Ok(self
            .monitors()
            .await?
            .into_iter()
            .map(|m| LiveOutput::new(m.name.clone(), m.is_virtual()))
            .collect())
    }

    /// Wait until a monitor satisfying `pred` appears, or time out.
    async fn wait_for_monitor<F>(&self, pred: F) -> Result<MonitorInfo>
    where
        F: Fn(&MonitorInfo) -> bool,
    {
        let deadline = tokio::time::Instant::now() + CREATE_SETTLE_TIMEOUT;
        loop {
            let monitors = self.monitors().await?;
            if let Some(m) = monitors.into_iter().find(&pred) {
                return Ok(m);
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("timed out waiting for the new headless output to appear");
            }
            tokio::time::sleep(SETTLE_POLL).await;
        }
    }

    /// Poll `hyprctl monitors` until the output matches its spec.
    ///
    /// `hl.monitor` returns `ok` as soon as the rule is queued, not once the
    /// mode is live: reading back immediately after a rotation sees the *old*
    /// mode. Verified against 0.56.2, where an unpolled readback fails with
    /// `mode 2732x2048 != 2048x2732`.
    async fn await_readback(&self, handle: &mut OutputHandle) -> Result<()> {
        let deadline = tokio::time::Instant::now() + CREATE_SETTLE_TIMEOUT;
        loop {
            match verify_readback(&self.monitors().await?, handle) {
                Ok((realized_x, realized_y)) => {
                    handle.spec.x = realized_x;
                    handle.spec.y = realized_y;
                    return Ok(());
                }
                Err(last) => {
                    if tokio::time::Instant::now() >= deadline {
                        return Err(last);
                    }
                }
            }
            tokio::time::sleep(SETTLE_POLL).await;
        }
    }

    async fn await_layers(&self, output: &str) {
        let settled = tokio::time::timeout(LAYER_SETTLE_TIMEOUT, async {
            loop {
                match self.ctl.layer_counts().await {
                    Ok(counts) if counts.get(output).copied().unwrap_or(0) > 0 => return true,
                    Ok(_) => {}
                    Err(err) => {
                        tracing::debug!(output = %output, error = %err, "stopping layer settle on error");
                        return false;
                    }
                }
                tokio::time::sleep(SETTLE_POLL).await;
            }
        })
        .await;
        if settled.is_err() {
            tracing::debug!(output = %output, "layer settle timed out; continuing");
        }
    }

    async fn restore_cursor(&self, saved: Option<CursorPos>) {
        let Some(pos) = saved else { return };
        if let Err(err) = self.ctl.move_cursor(pos).await {
            tracing::debug!(x = pos.x, y = pos.y, error = %err, "failed to restore cursor position");
        }
    }
}

#[async_trait]
impl Compositor for HyprCompositor {
    fn describe(&self) -> String {
        self.version.clone()
    }

    async fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        self.ctl.monitors().await
    }

    async fn workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        self.ctl.workspaces().await
    }

    async fn create(&self, spec: &MonitorSpec) -> Result<OutputHandle> {
        let saved_cursor = self.ctl.cursor_pos().await.ok();
        let had_layers = self
            .ctl
            .layer_counts()
            .await
            .map(|counts| counts.values().any(|&count| count > 0))
            .unwrap_or(false);
        let monitors = self.monitors().await?;
        if let Some(existing) = monitors.iter().find(|monitor| monitor.name == spec.name) {
            if !existing.is_virtual() {
                bail!(
                    "a non-virtual output named {} already exists; refusing to adopt it",
                    spec.name
                );
            }
            let mut handle = OutputHandle {
                name: spec.name.clone(),
                requested_name: spec.name.clone(),
                name_preserved: true,
                spec: spec.clone(),
            };
            self.reapply(&handle).await?;
            self.await_readback(&mut handle).await?;
            if had_layers {
                self.await_layers(&handle.name).await;
            }
            self.restore_cursor(saved_cursor).await;
            tracing::warn!(output = %spec.name, "adopted an existing virtual output after an interrupted create");
            return Ok(handle);
        }
        let before: HashSet<String> = monitors.into_iter().map(|m| m.name).collect();

        // Step 1: rule first, so the catch-all cannot claim the output.
        let rule = MonitorRule::from_spec(spec);
        if let Err(err) = self.ctl.apply_monitor_rule(&rule).await {
            // A pre-create rule for a not-yet-existing output is accepted by
            // 0.56.2, but a build that rejects it must not lose the output; we
            // fall through and fix up the rule after create instead.
            tracing::warn!(error = %err, output = %spec.name, "pre-create monitor rule rejected; will apply after create");
        }

        // Step 2: create.
        self.ctl
            .output_create_headless(Some(&spec.name))
            .await
            .with_context(|| format!("creating headless output {}", spec.name))?;

        // Step 3: identify it, by name if preserved, otherwise by diff.
        let info = match self.wait_for_monitor(|m| m.name == spec.name).await {
            Ok(info) => info,
            Err(_) => {
                let assigned = self
                    .wait_for_monitor(|m| !before.contains(&m.name) && m.is_virtual())
                    .await
                    .map_err(|_| {
                        anyhow!(
                            "created a headless output but neither the requested name {} nor any \
                             new virtual output appeared in hyprctl monitors",
                            spec.name
                        )
                    })?;
                tracing::warn!(
                    requested = %spec.name,
                    assigned = %assigned.name,
                    "this Hyprland build does not preserve the requested output name; \
                     adopting the assigned one (expect a one-time reflow)"
                );
                assigned
            }
        };

        let name_preserved = info.name == spec.name;
        let applied = MonitorSpec {
            name: info.name.clone(),
            ..spec.clone()
        };
        let mut handle = OutputHandle {
            name: info.name.clone(),
            requested_name: spec.name.clone(),
            name_preserved,
            spec: applied,
        };

        // Always (re-)apply against the real name: cheap when the name was
        // preserved, load-bearing when it was not.
        self.reapply(&handle).await?;
        self.await_readback(&mut handle).await?;
        if had_layers {
            self.await_layers(&handle.name).await;
        }
        self.restore_cursor(saved_cursor).await;
        tracing::info!(
            output = %handle.name,
            requested = %handle.requested_name,
            name_preserved,
            spec = %handle.spec,
            "headless output ready"
        );
        Ok(handle)
    }

    async fn resize(&self, handle: &mut OutputHandle, spec: &MonitorSpec) -> Result<()> {
        // In-place: mode/position/scale change only, the output is never
        // removed, so windows on it stay put (PLAN M2 rotation acceptance).
        let applied = MonitorSpec {
            name: handle.name.clone(),
            ..spec.clone()
        };
        self.ctl
            .apply_monitor_rule(&MonitorRule::from_spec(&applied))
            .await
            .with_context(|| format!("resizing output {}", handle.name))?;
        handle.spec = applied;
        self.await_readback(handle).await?;
        tracing::info!(output = %handle.name, spec = %handle.spec, "headless output reconfigured");
        Ok(())
    }

    async fn reapply(&self, handle: &OutputHandle) -> Result<()> {
        self.ctl
            .apply_monitor_rule(&MonitorRule::from_spec(&handle.spec))
            .await
            .with_context(|| format!("re-applying the monitor rule for {}", handle.name))
    }

    async fn remove(&self, handle: &OutputHandle) -> Result<()> {
        self.remove_named(&handle.name).await
    }

    async fn remove_named(&self, name: &str) -> Result<()> {
        self.ctl
            .output_remove(name)
            .await
            .with_context(|| format!("removing output {name}"))?;
        tracing::info!(output = %name, "headless output removed");
        Ok(())
    }

    async fn snapshot_workspaces(&self, output: &str) -> Result<WorkspaceSnapshot> {
        let workspaces = self.workspaces().await?;
        Ok(snapshot_from(output, &workspaces))
    }

    async fn restore_workspaces(&self, snapshot: &WorkspaceSnapshot, output: &str) -> Result<()> {
        let existing = self.workspaces().await?;
        for ws in &snapshot.workspaces {
            let Some(workspace) = workspace_for_restore(ws, &existing) else {
                // Empty workspaces are destroyed when the output goes away;
                // there is nothing to restore and that is not an error.
                tracing::debug!(workspace = %ws, "workspace no longer exists; skipping restore");
                continue;
            };
            if let Err(err) = self.ctl.move_workspace_to_monitor(workspace, output).await {
                tracing::warn!(workspace = %ws, output = %output, error = %err, "failed to restore workspace");
            }
        }
        Ok(())
    }

    async fn events(&self) -> Result<mpsc::Receiver<CompositorEvent>> {
        // The reader's lifetime is tied to the receiver: it stops on its own
        // once the caller drops the returned channel.
        Ok(events::spawn_detached(self.ctl.event_socket()))
    }
}

fn workspace_for_restore<'a>(
    address: &str,
    workspaces: &'a [WorkspaceInfo],
) -> Option<&'a WorkspaceInfo> {
    let regular = || workspaces.iter().filter(|w| !w.is_special);
    // Older parked records contain the display name rather than the address.
    regular()
        .find(|w| w.address == address)
        .or_else(|| regular().find(|w| w.name == address))
}

/// Workspaces currently assigned to `output`, in report order.
///
/// Hyprland 0.57 omits IDs for named workspaces, including `special:*`
/// workspaces. Keep regular named workspaces, but never park special ones.
fn snapshot_from(output: &str, workspaces: &[WorkspaceInfo]) -> WorkspaceSnapshot {
    WorkspaceSnapshot {
        output: output.to_string(),
        workspaces: workspaces
            .iter()
            .filter(|w| w.monitor == output && !w.is_special)
            .map(|w| w.address.clone())
            .collect(),
    }
}

/// Confirm the compositor actually realised what we asked for (lifecycle step
/// 2: readback of name, size, scale, position), returning the realised `(x, y)`
/// coordinates so callers can keep [`OutputHandle::spec`] in sync.
fn verify_readback(monitors: &[MonitorInfo], handle: &OutputHandle) -> Result<(i32, i32)> {
    let Some(m) = monitors.iter().find(|m| m.name == handle.name) else {
        bail!("output {} vanished before readback", handle.name);
    };
    let want = &handle.spec;
    let mut problems = Vec::new();
    if m.width != want.width || m.height != want.height {
        problems.push(format!(
            "mode {}x{} != {}x{}",
            m.width, m.height, want.width, want.height
        ));
    }
    if (m.scale - want.scale).abs() > 0.01 {
        problems.push(format!("scale {} != {}", m.scale, want.scale));
    }
    match want.auto_position {
        None => {
            if m.x != want.x || m.y != want.y {
                problems.push(format!("position {}x{} != {}x{}", m.x, m.y, want.x, want.y));
            }
        }
        Some(dir) => {
            // Hyprland's CMonitorPositionController arranges auto-* monitors in
            // active-monitor list order, so only enabled monitors appearing
            // before ours were in the layout when ours was placed; hotplugged
            // or lid-reopened monitors appearing after ours may sit outside it.
            let preceding: Vec<MonitorInfo> = monitors
                .iter()
                .take_while(|other| other.name != handle.name)
                .filter(|other| !other.disabled)
                .cloned()
                .collect();
            if let Some(e) = layout::extent(&preceding) {
                let ok = match dir {
                    AutoPosition::Right | AutoPosition::CenterRight => m.x >= e.right(),
                    AutoPosition::Left | AutoPosition::CenterLeft => m.right() <= e.x,
                    AutoPosition::Up | AutoPosition::CenterUp => m.bottom() <= e.y,
                    AutoPosition::Down | AutoPosition::CenterDown => m.y >= e.bottom(),
                };
                if !ok {
                    let (mw, mh) = m.logical_size();
                    problems.push(format!(
                        "position {}x{} (size {}x{}) does not satisfy {} relative to preceding monitors extent {}x{}..{}x{}",
                        m.x,
                        m.y,
                        mw,
                        mh,
                        dir.as_hypr_str(),
                        e.x,
                        e.y,
                        e.right(),
                        e.bottom(),
                    ));
                }
            }
        }
    }
    if m.transform != want.transform {
        problems.push(format!(
            "transform {} != {}",
            m.transform.as_u32(),
            want.transform.as_u32()
        ));
    }
    if problems.is_empty() {
        Ok((m.x, m.y))
    } else {
        bail!(
            "output {} readback mismatch: {}",
            handle.name,
            problems.join("; ")
        )
    }
}

/// Best-effort teardown guard.
///
/// `Drop` cannot await, so this only queues a synchronous, blocking removal on
/// a detached thread. It is explicitly *not* the primary cleanup path — the
/// session removes the output and clears the ledger entry on the normal path,
/// and the startup sweep covers `kill -9`. This exists so an ordinary panic or
/// `?` unwind does not strand a display for the rest of the login session.
pub struct OutputGuard {
    ctl: Hyprctl,
    name: Option<String>,
}

impl OutputGuard {
    pub fn new(ctl: Hyprctl, name: impl Into<String>) -> Self {
        Self {
            ctl,
            name: Some(name.into()),
        }
    }

    /// Give up ownership after a successful explicit removal.
    pub fn disarm(&mut self) {
        self.name = None;
    }
}

impl Drop for OutputGuard {
    fn drop(&mut self) {
        let Some(name) = self.name.take() else { return };
        let ctl = self.ctl.clone();
        // A detached thread with its own tiny runtime: `Drop` may run on a
        // runtime thread, where block_on would panic.
        std::thread::spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            if let Err(err) = rt.block_on(ctl.output_remove(&name)) {
                tracing::warn!(output = %name, error = %err, "best-effort output cleanup failed");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::Transform;

    fn ws(id: impl Into<Option<i64>>, name: &str, monitor: &str) -> WorkspaceInfo {
        WorkspaceInfo {
            id: id.into(),
            name: name.into(),
            address: name.into(),
            is_special: name.starts_with("special:"),
            monitor: monitor.into(),
            windows: 0,
        }
    }

    fn mon(name: &str, w: u32, h: u32, x: i32, y: i32, scale: f64) -> MonitorInfo {
        MonitorInfo {
            id: 2,
            name: name.into(),
            description: String::new(),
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

    fn handle() -> OutputHandle {
        let spec = MonitorSpec {
            name: "OD-a".into(),
            width: 2732,
            height: 2048,
            refresh_mhz: 60_000,
            x: 5120,
            y: 0,
            auto_position: None,
            scale: 2.0,
            transform: Transform::Normal,
        };
        OutputHandle {
            name: "OD-a".into(),
            requested_name: "OD-a".into(),
            name_preserved: true,
            spec,
        }
    }

    fn auto_handle(dir: AutoPosition) -> OutputHandle {
        let mut h = handle();
        h.spec.auto_position = Some(dir);
        h
    }

    #[test]
    fn snapshot_takes_only_this_outputs_normal_workspaces() {
        // Shape taken from the live `hyprctl -j workspaces` during the smoke.
        let all = vec![
            ws(1, "1", "HDMI-A-1"),
            ws(-98, "special:scratchpad", "OD-a"),
            ws(None, "special:qconsole", "OD-a"),
            ws(7, "7", "OD-a"),
            ws(None, "notes", "OD-a"),
            WorkspaceInfo {
                address: "8".into(),
                ..ws(8, "Renamed", "OD-a")
            },
            ws(5, "5", "DP-1"),
        ];
        let snap = snapshot_from("OD-a", &all);
        assert_eq!(snap.output, "OD-a");
        assert_eq!(snap.workspaces, vec!["7", "notes", "8"]);
        assert_eq!(workspace_for_restore("8", &all).unwrap().name, "Renamed");
        assert_eq!(workspace_for_restore("Renamed", &all).unwrap().address, "8");
        assert!(workspace_for_restore("special:qconsole", &all).is_none());
        assert!(!snap.is_empty());
    }

    #[test]
    fn snapshot_of_an_unknown_output_is_empty() {
        assert!(snapshot_from("OD-z", &[ws(1, "1", "HDMI-A-1")]).is_empty());
    }

    #[test]
    fn readback_accepts_an_exact_match() {
        let mons = vec![mon("OD-a", 2732, 2048, 5120, 0, 2.0)];
        assert_eq!(verify_readback(&mons, &handle()).unwrap(), (5120, 0));
    }

    #[test]
    fn readback_rejects_a_catch_all_reflow() {
        // The failure mode we are defending against: the user's catch-all rule
        // claims the output at the wrong size and position.
        let mons = vec![mon("OD-a", 1920, 1080, 5120, 0, 2.0)];
        let err = verify_readback(&mons, &handle()).unwrap_err().to_string();
        assert!(err.contains("mode 1920x1080 != 2732x2048"), "{err}");
    }

    #[test]
    fn readback_reports_every_mismatched_field() {
        let mons = vec![mon("OD-a", 1920, 1080, 0, 0, 1.0)];
        let err = verify_readback(&mons, &handle()).unwrap_err().to_string();
        assert!(err.contains("mode"), "{err}");
        assert!(err.contains("scale"), "{err}");
        assert!(err.contains("position"), "{err}");
    }

    #[test]
    fn readback_fails_when_the_output_is_gone() {
        let err = verify_readback(&[], &handle()).unwrap_err().to_string();
        assert!(err.contains("vanished"), "{err}");
    }

    #[test]
    fn readback_tolerates_float_scale_noise() {
        let mons = vec![mon("OD-a", 2732, 2048, 5120, 0, 2.000001)];
        assert_eq!(verify_readback(&mons, &handle()).unwrap(), (5120, 0));
    }

    #[test]
    fn readback_auto_right_passes_right_of_edp1_and_catches_shoved_edp1() {
        // Primary laptop panel eDP-1: 3024x1964 @ 2.0 -> 1512x982 logical.
        // iPad OD-a: 2732x2048 @ 2.0 -> 1366x1024 logical.
        let good = vec![
            mon("eDP-1", 3024, 1964, 0, 0, 2.0),
            mon("OD-a", 2732, 2048, 1512, 0, 2.0),
        ];
        assert_eq!(
            verify_readback(&good, &auto_handle(AutoPosition::Right)).unwrap(),
            (1512, 0)
        );
        assert_eq!(
            verify_readback(&good, &auto_handle(AutoPosition::CenterRight)).unwrap(),
            (1512, 0)
        );

        // Regression case: Hyprland shoved auto-positioned eDP-1 right of OD-a
        // to (2878, 0), leaving OD-a on the LEFT of eDP-1.
        let shoved = vec![
            mon("eDP-1", 3024, 1964, 2878, 0, 2.0),
            mon("OD-a", 2732, 2048, 1512, 0, 2.0),
        ];
        for dir in [AutoPosition::Right, AutoPosition::CenterRight] {
            let err = verify_readback(&shoved, &auto_handle(dir))
                .unwrap_err()
                .to_string();
            assert!(err.contains("1512x0"), "{err}");
            assert!(err.contains("2878x0..4390x982"), "{err}");
            assert!(err.contains(dir.as_hypr_str()), "{err}");
        }
    }

    #[test]
    fn readback_auto_left_up_down_and_centered_variants() {
        // eDP-1 is 1512x982 logical at (0, 0); OD-a is 1366x1024 logical.
        let edp = mon("eDP-1", 3024, 1964, 0, 0, 2.0);

        for dir in [AutoPosition::Left, AutoPosition::CenterLeft] {
            let good = vec![edp.clone(), mon("OD-a", 2732, 2048, -1366, 0, 2.0)];
            assert_eq!(
                verify_readback(&good, &auto_handle(dir)).unwrap(),
                (-1366, 0)
            );

            let bad = vec![edp.clone(), mon("OD-a", 2732, 2048, 1512, 0, 2.0)];
            assert!(verify_readback(&bad, &auto_handle(dir)).is_err());
        }

        for dir in [AutoPosition::Up, AutoPosition::CenterUp] {
            let good = vec![edp.clone(), mon("OD-a", 2732, 2048, 0, -1024, 2.0)];
            assert_eq!(
                verify_readback(&good, &auto_handle(dir)).unwrap(),
                (0, -1024)
            );

            let bad = vec![edp.clone(), mon("OD-a", 2732, 2048, 0, 982, 2.0)];
            assert!(verify_readback(&bad, &auto_handle(dir)).is_err());
        }

        for dir in [AutoPosition::Down, AutoPosition::CenterDown] {
            let good = vec![edp.clone(), mon("OD-a", 2732, 2048, 0, 982, 2.0)];
            assert_eq!(verify_readback(&good, &auto_handle(dir)).unwrap(), (0, 982));

            let bad = vec![edp.clone(), mon("OD-a", 2732, 2048, 0, -1024, 2.0)];
            assert!(verify_readback(&bad, &auto_handle(dir)).is_err());
        }
    }

    #[test]
    fn readback_auto_ignores_disabled_others_and_accepts_solo_output() {
        let disabled_edp = MonitorInfo {
            disabled: true,
            ..mon("eDP-1", 3024, 1964, 5000, 0, 2.0)
        };
        let solo_with_disabled = vec![disabled_edp, mon("OD-a", 2732, 2048, 0, 0, 2.0)];
        assert_eq!(
            verify_readback(&solo_with_disabled, &auto_handle(AutoPosition::Right)).unwrap(),
            (0, 0)
        );

        let solo = vec![mon("OD-a", 2732, 2048, 42, -10, 2.0)];
        assert_eq!(
            verify_readback(&solo, &auto_handle(AutoPosition::Left)).unwrap(),
            (42, -10)
        );
    }

    #[test]
    fn readback_auto_allows_monitors_hotplugged_or_reopened_after_output() {
        // Hotplugged DP-1 (1920x1080 @ 1.0 -> 2878..4798) appears after OD-a
        // in Hyprland's active-monitor list; resize/adopt must still pass.
        let hotplugged = vec![
            mon("eDP-1", 3024, 1964, 0, 0, 2.0),
            mon("OD-a", 2732, 2048, 1512, 0, 2.0),
            mon("DP-1", 1920, 1080, 2878, 0, 1.0),
        ];
        assert_eq!(
            verify_readback(&hotplugged, &auto_handle(AutoPosition::Right)).unwrap(),
            (1512, 0)
        );

        // Lid reopened after OD-a was already active: OD-a sits at 0..1366 and
        // eDP-1 re-appears after it at 1366..2878.
        let lid_reopened = vec![
            mon("OD-a", 2732, 2048, 0, 0, 2.0),
            mon("eDP-1", 3024, 1964, 1366, 0, 2.0),
        ];
        assert_eq!(
            verify_readback(&lid_reopened, &auto_handle(AutoPosition::Right)).unwrap(),
            (0, 0)
        );
    }

    #[tokio::test]
    async fn await_readback_syncs_realized_coordinates_onto_handle() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join(".socket.sock");
        let listener = UnixListener::bind(&socket).unwrap();

        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = String::new();
            stream.read_to_string(&mut req).await.unwrap();
            assert_eq!(req, "j/monitors all");
            let reply = r#"[
                {"id":0,"name":"eDP-1","width":3024,"height":1964,"x":0,"y":0,"scale":2.0,"transform":0,"disabled":false},
                {"id":1,"name":"OD-a","width":2732,"height":2048,"x":1512,"y":-21,"scale":2.0,"transform":0,"disabled":false}
            ]"#;
            stream.write_all(reply.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
        });

        let hypr = HyprCompositor {
            ctl: Hyprctl::for_test_socket(socket),
            version: "test".into(),
        };
        let mut h = auto_handle(AutoPosition::CenterRight);
        h.spec.x = 5120;
        h.spec.y = 208;

        hypr.await_readback(&mut h).await.unwrap();
        server.await.unwrap();

        assert_eq!((h.spec.x, h.spec.y), (1512, -21));
        assert_eq!(h.spec.auto_position, Some(AutoPosition::CenterRight));
    }

    /// End-to-end against the running compositor: create, rotate in place,
    /// re-apply, snapshot and remove. Ignored by default because it briefly
    /// adds a display to the user's desktop.
    ///
    /// `cargo test -- --ignored live_output_lifecycle --nocapture`
    #[tokio::test]
    #[ignore = "requires a live Hyprland session; creates a real headless output"]
    async fn live_output_lifecycle() {
        use crate::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};

        let hypr = HyprCompositor::connect()
            .await
            .expect("connect to Hyprland");
        eprintln!("compositor: {}", hypr.describe());

        let monitors = hypr.monitors().await.expect("read monitors");
        assert!(!monitors.is_empty(), "a real session always has a monitor");

        let panel = PanelSize::new(2732, 2048, 2.0);
        let spec = plan(&panel, &LayoutPrefs::new("OD-livetest"), &monitors, None);
        eprintln!("planned: {spec}");

        let mut handle = hypr
            .create(&spec)
            .await
            .expect("create the headless output");
        assert_eq!(
            handle.name, "OD-livetest",
            "0.56.2 preserves the requested name"
        );
        assert!(handle.name_preserved);

        // Rotation is an in-place resize: the monitor id must not change.
        let id_before = hypr
            .monitors()
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.name == handle.name)
            .unwrap()
            .id;
        let portrait = plan(
            &PanelSize::new(2048, 2732, 2.0),
            &LayoutPrefs::new(&handle.name),
            &hypr.monitors().await.unwrap(),
            Some(&handle.name),
        );
        hypr.resize(&mut handle, &portrait)
            .await
            .expect("rotate in place");
        let after = hypr
            .monitors()
            .await
            .unwrap()
            .into_iter()
            .find(|m| m.name == handle.name)
            .expect("output survives the rotation");
        assert_eq!(after.id, id_before, "rotation must not recreate the output");
        assert_eq!((after.width, after.height), (2048, 2732));

        hypr.reapply(&handle).await.expect("re-apply the rule");

        let snap = hypr
            .snapshot_workspaces(&handle.name)
            .await
            .expect("snapshot");
        eprintln!("workspaces on {}: {:?}", handle.name, snap.workspaces);

        hypr.remove(&handle).await.expect("remove");
        let gone = hypr.monitors().await.unwrap();
        assert!(
            !gone.iter().any(|m| m.name == handle.name),
            "output is gone"
        );
    }

    /// The event socket really does deliver `monitoradded`/`monitorremoved`.
    #[tokio::test]
    #[ignore = "requires a live Hyprland session; creates a real headless output"]
    async fn live_event_socket_reports_the_output() {
        use crate::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};
        use std::time::Duration;

        let hypr = HyprCompositor::connect().await.expect("connect");
        let mut events = hypr.events().await.expect("subscribe");
        // Let the reader connect before we perturb anything.
        tokio::time::sleep(Duration::from_millis(300)).await;

        let spec = plan(
            &PanelSize::new(1920, 1080, 1.0),
            &LayoutPrefs::new("OD-eventtest"),
            &hypr.monitors().await.unwrap(),
            None,
        );
        let handle = hypr.create(&spec).await.expect("create");
        hypr.remove(&handle).await.expect("remove");

        let mut added = false;
        let mut removed = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !(added && removed) {
            let Ok(Some(event)) = tokio::time::timeout_at(deadline, events.recv()).await else {
                break;
            };
            match event {
                CompositorEvent::MonitorAdded(n) if n == "OD-eventtest" => added = true,
                CompositorEvent::MonitorRemoved(n) if n == "OD-eventtest" => removed = true,
                _ => {}
            }
        }
        assert!(added, "monitoradded was never delivered");
        assert!(removed, "monitorremoved was never delivered");
    }

    /// The `kill -9` recovery path end to end: record an output in the ledger,
    /// never remove it, then let a fresh sweep find and clean it up — while
    /// leaving the real monitors and any unrelated output untouched.
    #[tokio::test]
    #[ignore = "requires a live Hyprland session; creates a real headless output"]
    async fn live_stale_sweep_removes_only_our_output() {
        use crate::compositor::hypr::layout::{LayoutPrefs, PanelSize, plan};
        use crate::state::{ManagedOutput, StateStore};

        let hypr = HyprCompositor::connect().await.expect("connect");
        let dir = tempfile::tempdir().unwrap();
        let mut store = StateStore::open_at(dir.path()).unwrap();

        let spec = plan(
            &PanelSize::new(1920, 1080, 1.0),
            &LayoutPrefs::new("OD-sweeptest"),
            &hypr.monitors().await.unwrap(),
            None,
        );
        let handle = hypr.create(&spec).await.expect("create");
        store
            .record_output(ManagedOutput::new(&handle.requested_name, &handle.name))
            .unwrap();
        // Also record something that no longer exists, and something real.
        store
            .record_output(ManagedOutput::new("OD-ghost", "OD-ghost"))
            .unwrap();
        let real = hypr
            .monitors()
            .await
            .unwrap()
            .into_iter()
            .find(|m| !m.is_virtual())
            .expect("at least one real monitor");
        store
            .record_output(ManagedOutput::new(&real.name, &real.name))
            .unwrap();

        // -- simulate a restart --
        let store = StateStore::open_at(dir.path()).unwrap();
        let live = hypr.live_outputs().await.unwrap();
        let plan_result = store.plan_sweep(&live);

        assert_eq!(
            plan_result
                .remove
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["OD-sweeptest"]
        );
        assert_eq!(
            plan_result
                .forget
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["OD-ghost"]
        );
        assert_eq!(
            plan_result
                .skipped
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec![real.name.as_str()],
            "a real monitor in the ledger must be skipped, never removed"
        );

        for entry in &plan_result.remove {
            hypr.remove_named(&entry.name).await.expect("sweep removal");
        }
        let mut store = store;
        store.commit_sweep(&plan_result).unwrap();

        let after = hypr.monitors().await.unwrap();
        assert!(!after.iter().any(|m| m.name == "OD-sweeptest"));
        assert!(
            after.iter().any(|m| m.name == real.name),
            "real monitor untouched"
        );
        assert!(
            store.output(&real.name).is_some(),
            "skipped entry is kept for a human"
        );
    }
}
