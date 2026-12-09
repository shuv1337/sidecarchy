//! Hyprland control IPC (`.socket.sock`), the request half of `hyprctl`.
//!
//! We speak the socket protocol directly rather than spawning `hyprctl`: one
//! fewer process per request, no `PATH` dependency, and errors come back as
//! text we can attach to an `anyhow` context. The wire format is exactly what
//! `hyprctl` sends — an optional `[flags]` prefix, then `/command args` — and
//! the reply is read until EOF.
//!
//! Tested against Hyprland 0.56.2. Two facts were verified live on that build
//! and are relied on here:
//!
//! * `output create headless <name>` **does** preserve the requested name,
//!   even though the local `--help` omits the argument. The monitor-set diff
//!   fallback in [`super::HyprCompositor`] still exists for builds that do not.
//! * `hyprctl keyword monitor` is gone; runtime monitor rules go through
//!   `eval 'hl.monitor({...})'`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use serde::de::IgnoredAny;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

use crate::compositor::{MonitorInfo, Transform, WorkspaceInfo};

/// How long a single control round trip may take. Hyprland answers in
/// microseconds; anything near this means the compositor is wedged and we would
/// rather fail the session than hang the daemon.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// A connection factory for one Hyprland instance.
#[derive(Clone, Debug)]
pub struct Hyprctl {
    socket: PathBuf,
    instance: String,
}

impl Hyprctl {
    /// Locate the running instance from `HYPRLAND_INSTANCE_SIGNATURE`.
    pub fn from_env() -> Result<Self> {
        let instance = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").map_err(|_| {
            anyhow!(
                "HYPRLAND_INSTANCE_SIGNATURE is unset — this must run inside a Hyprland session"
            )
        })?;
        Self::for_instance(&instance)
    }

    /// Locate a specific instance signature.
    pub fn for_instance(instance: &str) -> Result<Self> {
        let dir = runtime_dir()?.join("hypr").join(instance);
        let socket = dir.join(".socket.sock");
        if !socket.exists() {
            bail!(
                "Hyprland control socket {} does not exist",
                socket.display()
            );
        }
        Ok(Self {
            socket,
            instance: instance.to_string(),
        })
    }

    /// The instance signature this handle talks to.
    pub fn instance(&self) -> &str {
        &self.instance
    }

    #[cfg(test)]
    pub(super) fn for_test_socket(socket: PathBuf) -> Self {
        Self {
            socket,
            instance: "test".to_owned(),
        }
    }

    /// Path of the event socket for the same instance.
    pub fn event_socket(&self) -> PathBuf {
        self.socket.with_file_name(".socket2.sock")
    }

    /// Send a raw command and return the reply body.
    async fn request(&self, command: &str) -> Result<String> {
        let fut = async {
            let mut stream = UnixStream::connect(&self.socket)
                .await
                .with_context(|| format!("connecting to {}", self.socket.display()))?;
            stream.write_all(command.as_bytes()).await?;
            stream.shutdown().await?;
            let mut reply = String::new();
            stream.read_to_string(&mut reply).await?;
            Ok::<_, anyhow::Error>(reply)
        };
        tokio::time::timeout(REQUEST_TIMEOUT, fut)
            .await
            .map_err(|_| anyhow!("Hyprland did not answer {command:?} within {REQUEST_TIMEOUT:?}"))?
            .with_context(|| format!("Hyprland request {command:?}"))
    }

    /// Send a command whose reply is expected to be `ok`.
    ///
    /// Hyprland answers most mutating commands with the literal `ok`; anything
    /// else is an error message and is surfaced verbatim.
    async fn request_ok(&self, command: &str) -> Result<String> {
        let reply = self.request(command).await?;
        let trimmed = reply.trim();
        if trimmed.eq_ignore_ascii_case("ok") {
            Ok(trimmed.to_string())
        } else {
            bail!("Hyprland rejected {command:?}: {trimmed}")
        }
    }

    /// Send a command and parse the JSON reply.
    async fn request_json<T: serde::de::DeserializeOwned>(&self, command: &str) -> Result<T> {
        let reply = self.request(&format!("j/{command}")).await?;
        serde_json::from_str(&reply)
            .with_context(|| format!("parsing JSON reply to {command:?}: {reply:.400}"))
    }

    /// `hyprctl version`, for the log line and version pinning.
    pub async fn version(&self) -> Result<String> {
        let reply = self.request("/version").await?;
        Ok(reply.lines().next().unwrap_or("unknown").trim().to_string())
    }

    /// `hyprctl -j monitors`. Includes disabled monitors, which the caller
    /// filters as needed.
    pub async fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        let raw: Vec<RawMonitor> = self.request_json("monitors all").await?;
        Ok(raw.into_iter().map(RawMonitor::into_info).collect())
    }

    /// `hyprctl -j workspaces`.
    pub async fn workspaces(&self) -> Result<Vec<WorkspaceInfo>> {
        let raw: Vec<RawWorkspace> = self.request_json("workspaces").await?;
        Ok(raw.into_iter().map(RawWorkspace::into_info).collect())
    }

    /// `hyprctl output create headless [name]`.
    ///
    /// `name` is passed when supplied; builds that ignore the argument simply
    /// assign their own name, which the caller detects by monitor-set diff.
    pub async fn output_create_headless(&self, name: Option<&str>) -> Result<()> {
        let cmd = match name {
            Some(n) => format!("/output create headless {n}"),
            None => "/output create headless".to_string(),
        };
        self.request_ok(&cmd).await.map(|_| ())
    }

    /// `hyprctl output remove <name>`.
    pub async fn output_remove(&self, name: &str) -> Result<()> {
        self.request_ok(&format!("/output remove {name}"))
            .await
            .map(|_| ())
    }

    /// Apply a runtime monitor rule via the Lua config API.
    ///
    /// `hyprctl keyword monitor` no longer exists on 0.56; `hl.monitor` is the
    /// supported path and matches `HL.MonitorSpec` in
    /// `/usr/share/hypr/stubs/hl.meta.lua`. Runtime rules do **not** survive a
    /// config reload, hence [`crate::compositor::Compositor::reapply`].
    pub async fn apply_monitor_rule(&self, rule: &MonitorRule) -> Result<()> {
        self.eval(&rule.to_lua()).await.map(|_| ())
    }

    /// `hyprctl eval <lua>`; returns the evaluation result text.
    pub async fn eval(&self, lua: &str) -> Result<String> {
        let reply = self.request(&format!("/eval {lua}")).await?;
        let trimmed = reply.trim();
        // `eval` answers `ok` on success and an error string otherwise.
        if trimmed.eq_ignore_ascii_case("ok") || trimmed.is_empty() {
            Ok(trimmed.to_string())
        } else if trimmed.to_ascii_lowercase().contains("error")
            || trimmed.contains("invalid")
            || trimmed.contains("unknown")
        {
            bail!("Hyprland eval failed for {lua}: {trimmed}")
        } else {
            Ok(trimmed.to_string())
        }
    }

    /// Restore a workspace through Hyprland's Lua dispatcher.
    /// `/dispatch` wraps its argument in `hl.dispatch(...)` on Lua-configured
    /// compositors. Hyprland 0.57 rejects `name:` on numbered workspaces;
    /// named workspaces still need the prefix to avoid selectors like `previous`.
    pub async fn move_workspace_to_monitor(
        &self,
        workspace: &WorkspaceInfo,
        monitor: &str,
    ) -> Result<()> {
        let selector = match workspace.id.filter(|id| *id > 0) {
            Some(id) => id.to_string(),
            None => format!("name:{}", workspace.address),
        };
        self.request_ok(&format!(
            "/dispatch hl.dsp.workspace.move({{workspace=\"{}\", monitor=\"{}\"}})",
            escape_lua(&selector),
            escape_lua(monitor),
        ))
        .await
        .map(|_| ())
    }

    /// `hyprctl reload`, only used by the smoke script path.
    pub async fn reload(&self) -> Result<()> {
        self.request_ok("/reload").await.map(|_| ())
    }

    /// `hyprctl -j cursorpos` — current pointer coordinates in layout space.
    pub async fn cursor_pos(&self) -> Result<CursorPos> {
        self.request_json("cursorpos").await
    }

    /// Move the pointer back through Hyprland's Lua dispatcher (`hl.dsp.cursor.move`).
    pub async fn move_cursor(&self, pos: CursorPos) -> Result<()> {
        self.request_ok(&format!(
            "/dispatch hl.dsp.cursor.move({{x={}, y={}}})",
            pos.x, pos.y
        ))
        .await
        .map(|_| ())
    }

    /// `hyprctl -j layers` — layer-surface count per output name.
    pub async fn layer_counts(&self) -> Result<HashMap<String, usize>> {
        let raw: HashMap<String, RawLayersOutput> = self.request_json("layers").await?;
        Ok(raw
            .into_iter()
            .map(|(output, entry)| {
                let total = entry.levels.values().map(Vec::len).sum();
                (output, total)
            })
            .collect())
    }
}

/// Compositor pointer coordinates reported by `hyprctl -j cursorpos`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
pub struct CursorPos {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Deserialize)]
struct RawLayersOutput {
    #[serde(default)]
    levels: HashMap<String, Vec<IgnoredAny>>,
}

/// A runtime monitor rule, serialised as an `hl.monitor({...})` call.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorRule {
    /// Output name, or the empty string for the catch-all form.
    pub output: String,
    /// `"2732x2048@60"`, `"preferred"`, `"disable"`, …
    pub mode: String,
    /// `"5120x0"`, `"auto"`, `"auto-right"`, …
    pub position: String,
    pub scale: f64,
    pub transform: Transform,
}

impl MonitorRule {
    /// Build the rule that realises a [`crate::compositor::MonitorSpec`].
    pub fn from_spec(spec: &crate::compositor::MonitorSpec) -> Self {
        let position = match spec.auto_position {
            Some(auto) => auto.as_hypr_str().to_owned(),
            None => format!("{}x{}", spec.x, spec.y),
        };
        Self {
            output: spec.name.clone(),
            mode: spec.mode_string(),
            position,
            scale: spec.scale,
            transform: spec.transform,
        }
    }

    /// The Lua expression, ready for `eval`.
    ///
    /// `transform` is omitted when normal so the rule stays byte-identical to
    /// what the plan and the smoke script use.
    pub fn to_lua(&self) -> String {
        let scale = format_scale(self.scale);
        let mut fields = format!(
            "output=\"{}\", mode=\"{}\", position=\"{}\", scale={scale}",
            escape_lua(&self.output),
            escape_lua(&self.mode),
            escape_lua(&self.position),
        );
        if self.transform != Transform::Normal {
            fields.push_str(&format!(", transform={}", self.transform.as_u32()));
        }
        format!("hl.monitor({{{fields}}})")
    }
}

/// Lua string escaping for the few characters that can appear in an output
/// name or mode. Names are already sanitised by the layout planner; this is
/// defence in depth for config-supplied names.
fn escape_lua(s: &str) -> String {
    let mut escaped = String::new();
    for ch in s.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\0'..='\u{1f}' | '\u{7f}' => {
                // Three digits keep following numeric characters out of the escape.
                escaped.push_str(&format!("\\{:03}", ch as u32));
            }
            _ => escaped.push(ch),
        }
    }
    escaped
}

/// Render a scale the way the Hyprland config expects: no scientific notation,
/// no trailing `.0` noise beyond what is needed.
fn format_scale(scale: f64) -> String {
    if (scale - scale.round()).abs() < 1e-6 {
        format!("{}", scale.round() as i64)
    } else {
        let s = format!("{scale:.6}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

#[derive(Debug, Deserialize)]
struct RawMonitor {
    id: i64,
    name: String,
    #[serde(default)]
    description: String,
    width: u32,
    height: u32,
    #[serde(default, rename = "refreshRate")]
    refresh_rate: f64,
    x: i32,
    y: i32,
    #[serde(default = "one")]
    scale: f64,
    #[serde(default)]
    transform: u32,
    #[serde(default)]
    disabled: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default, rename = "activeWorkspace")]
    active_workspace: Option<RawWorkspaceRef>,
    #[serde(rename = "hardwareDetails")]
    hardware_details: Option<RawHardwareDetails>,
}

#[derive(Debug, Deserialize)]
struct RawHardwareDetails {
    backend: Option<String>,
}

fn one() -> f64 {
    1.0
}

impl RawMonitor {
    fn into_info(self) -> MonitorInfo {
        MonitorInfo {
            id: self.id,
            name: self.name,
            description: self.description,
            backend: self.hardware_details.and_then(|hardware| hardware.backend),
            width: self.width,
            height: self.height,
            refresh_hz: self.refresh_rate,
            x: self.x,
            y: self.y,
            scale: if self.scale > 0.0 { self.scale } else { 1.0 },
            transform: Transform::from_u32(self.transform),
            disabled: self.disabled,
            focused: self.focused,
            active_workspace: self
                .active_workspace
                .filter(|w| !w.name.is_empty())
                .map(|w| (w.id, w.name)),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawWorkspaceRef {
    id: Option<i64>,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawWorkspace {
    id: Option<i64>,
    name: String,
    address: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    monitor: String,
    #[serde(default)]
    windows: u32,
}

impl RawWorkspace {
    fn into_info(self) -> WorkspaceInfo {
        let is_special =
            self.kind.as_deref() == Some("special") || self.name.starts_with("special:");
        let address = self.address.unwrap_or_else(|| {
            self.id
                .filter(|id| *id > 0)
                .map_or_else(|| self.name.clone(), |id| id.to_string())
        });
        WorkspaceInfo {
            id: self.id,
            name: self.name,
            address,
            is_special,
            monitor: self.monitor,
            windows: self.windows,
        }
    }
}

fn runtime_dir() -> Result<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("XDG_RUNTIME_DIR is unset; cannot locate the Hyprland sockets"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compositor::{AutoPosition, MonitorSpec};
    use tokio::io::{AsyncBufReadExt, BufReader};

    fn spec() -> MonitorSpec {
        MonitorSpec {
            name: "OD-1a2b3c4d".into(),
            width: 2732,
            height: 2048,
            refresh_mhz: 60_000,
            x: 5120,
            y: 0,
            auto_position: None,
            scale: 2.0,
            transform: Transform::Normal,
        }
    }

    async fn workspace_request(workspace_json: &str, monitor: &str, reply: &str) -> (String, bool) {
        let workspace = serde_json::from_str::<RawWorkspace>(workspace_json)
            .unwrap()
            .into_info();
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("ctl.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let ctl = Hyprctl {
            socket,
            instance: "test".into(),
        };
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            stream.read_to_string(&mut request).await.unwrap();
            stream.write_all(reply.as_bytes()).await.unwrap();
            stream.shutdown().await.unwrap();
            request
        };
        let (result, request) =
            tokio::join!(ctl.move_workspace_to_monitor(&workspace, monitor), server);
        (request, result.is_ok())
    }

    #[tokio::test]
    async fn workspace_restore_uses_lua_dispatch() {
        let (request, ok) = workspace_request(
            r#"{"id":7,"address":"7","name":"Renamed"}"#,
            "OD-test",
            "ok",
        )
        .await;
        assert!(ok);
        assert_eq!(
            request,
            r#"/dispatch hl.dsp.workspace.move({workspace="7", monitor="OD-test"})"#
        );
    }

    #[tokio::test]
    async fn workspace_restore_quotes_literal_names_and_rejects_warnings() {
        let (request, ok) = workspace_request(
            r#"{"address":"work \"notes\"\\draft\n\r","name":"Label"}"#,
            "OD-\"test",
            "warning: Workspace not found",
        )
        .await;
        assert!(!ok);
        assert_eq!(
            request,
            r#"/dispatch hl.dsp.workspace.move({workspace="name:work \"notes\"\\draft\010\013", monitor="OD-\"test"})"#
        );
    }

    #[test]
    fn rule_matches_the_verified_eval_string() {
        // This exact string was executed against Hyprland 0.56.2 and accepted.
        assert_eq!(
            MonitorRule::from_spec(&spec()).to_lua(),
            r#"hl.monitor({output="OD-1a2b3c4d", mode="2732x2048@60", position="5120x0", scale=2})"#
        );
    }

    #[test]
    fn relative_auto_positions_render_exact_hypr_keywords() {
        let cases = [
            (AutoPosition::Right, "auto-right"),
            (AutoPosition::Left, "auto-left"),
            (AutoPosition::Up, "auto-up"),
            (AutoPosition::Down, "auto-down"),
            (AutoPosition::CenterRight, "auto-center-right"),
            (AutoPosition::CenterLeft, "auto-center-left"),
            (AutoPosition::CenterUp, "auto-center-up"),
            (AutoPosition::CenterDown, "auto-center-down"),
        ];

        for (auto, keyword) in cases {
            let s = MonitorSpec {
                auto_position: Some(auto),
                ..spec()
            };
            assert_eq!(
                MonitorRule::from_spec(&s).to_lua(),
                format!(
                    r#"hl.monitor({{output="OD-1a2b3c4d", mode="2732x2048@60", position="{keyword}", scale=2}})"#
                ),
            );
        }
    }

    /// Moves only the empty workspace of a newly created output; never selects
    /// or moves an existing user workspace. Run serially inside Hyprland.
    #[tokio::test]
    #[ignore = "creates two temporary headless outputs on the live compositor"]
    async fn live_workspace_restore_moves_to_target() -> Result<()> {
        let ctl = Hyprctl::from_env()?;
        let source = format!("OD-ws-src-{}", std::process::id());
        let target = format!("OD-ws-dst-{}", std::process::id());
        let before = ctl.monitors().await?;
        anyhow::ensure!(!before.iter().any(|m| m.name == source || m.name == target));
        ctl.output_create_headless(Some(&source)).await?;
        let result = async {
            ctl.output_create_headless(Some(&target)).await?;
            let workspace = ctl
                .workspaces()
                .await?
                .into_iter()
                .find(|w| w.monitor == source && w.windows == 0)
                .context("temporary source output has no empty workspace")?;
            let mut events = BufReader::new(UnixStream::connect(ctl.event_socket()).await?).lines();
            ctl.move_workspace_to_monitor(&workspace, &target).await?;
            // 0.57 destroys the empty workspace immediately after moving it
            // onto a monitor where it isn't active. The move event survives.
            let moved = format!("moveworkspace>>{},{target}", workspace.address);
            tokio::time::timeout(REQUEST_TIMEOUT, async {
                while let Some(line) = events.next_line().await? {
                    if line == moved {
                        return Ok(());
                    }
                }
                bail!("event socket closed before {moved}")
            })
            .await
            .with_context(|| format!("did not observe {moved}"))?
        }
        .await;
        // Attempt both removals even if the operation or the first cleanup fails.
        let target_cleanup = ctl.output_remove(&target).await;
        let source_cleanup = ctl.output_remove(&source).await;
        result?;
        target_cleanup?;
        source_cleanup?;
        let after = ctl.monitors().await?;
        anyhow::ensure!(!after.iter().any(|m| m.name == source || m.name == target));
        Ok(())
    }

    #[test]
    fn rotated_rule_carries_a_transform() {
        let rotated = MonitorSpec {
            transform: Transform::Rotate90,
            ..spec()
        };
        assert!(
            MonitorRule::from_spec(&rotated)
                .to_lua()
                .ends_with(", transform=1})")
        );
    }

    #[test]
    fn negative_positions_render_with_the_x_separator() {
        let left = MonitorSpec {
            x: -1366,
            y: -20,
            ..spec()
        };
        assert!(
            MonitorRule::from_spec(&left)
                .to_lua()
                .contains(r#"position="-1366x-20""#)
        );
    }

    #[test]
    fn fractional_scale_is_not_scientific() {
        let s = MonitorSpec {
            scale: 1.5,
            ..spec()
        };
        assert!(MonitorRule::from_spec(&s).to_lua().contains("scale=1.5}"));
        assert_eq!(format_scale(1.0), "1");
        assert_eq!(format_scale(1.25), "1.25");
        assert_eq!(format_scale(0.0000001), "0");
    }

    #[test]
    fn quotes_in_a_name_cannot_break_out_of_the_lua_string() {
        let evil = MonitorSpec {
            name: r#"a"}) os.exit() --"#.into(),
            ..spec()
        };
        let lua = MonitorRule::from_spec(&evil).to_lua();
        assert!(lua.contains(r#"output="a\"}) os.exit() --""#), "{lua}");
        assert_eq!(lua.matches("hl.monitor").count(), 1);
    }

    #[test]
    fn monitor_json_parses_the_live_shape() {
        // Trimmed from the real `hyprctl -j monitors` on the target machine.
        let json = r#"[{"id":0,"name":"HDMI-A-1","description":"Dell Inc. DELL S2722QC 75DVLD3",
          "width":3840,"height":2160,"refreshRate":60.0,"x":0,"y":0,
          "activeWorkspace":{"id":1,"name":"1"},"scale":1.5,"transform":0,"focused":false,
          "disabled":false},
         {"id":2,"name":"OD-test","description":"","width":2732,"height":2048,
          "refreshRate":60.0,"x":5120,"y":0,"activeWorkspace":{"id":7,"name":"7"},
          "scale":2.0,"transform":0,"focused":true,"disabled":false}]"#;
        let raw: Vec<RawMonitor> = serde_json::from_str(json).unwrap();
        let infos: Vec<MonitorInfo> = raw.into_iter().map(RawMonitor::into_info).collect();
        assert_eq!(infos.len(), 2);
        assert_eq!(infos[0].logical_size(), (2560, 1440));
        assert!(!infos[0].is_virtual());
        assert!(infos[1].is_virtual());
        assert_eq!(infos[1].active_workspace, Some((Some(7), "7".to_string())));
    }

    #[test]
    fn monitor_json_accepts_057_workspaces_without_numeric_ids() {
        let json = r#"[{"id":0,"name":"eDP-1","width":3024,"height":1964,"x":0,"y":0,
          "disabled":true,"activeWorkspace":{"address":"","type":"","name":""}},
          {"id":2,"name":"OD-test","width":2732,"height":2048,"x":1512,"y":0,
          "activeWorkspace":{"address":"notes","type":"normal","name":"notes"}}]"#;
        let raw: Vec<RawMonitor> = serde_json::from_str(json).unwrap();
        let infos: Vec<_> = raw.into_iter().map(RawMonitor::into_info).collect();
        assert_eq!(infos[0].active_workspace, None);
        assert_eq!(infos[1].active_workspace, Some((None, "notes".into())));
    }

    #[test]
    fn workspace_json_accepts_057_workspaces_without_numeric_ids() {
        let json = r#"[{"id":7,"name":"7","monitor":"OD-test","type":"normal"},
                       {"name":"notes","monitor":"OD-test","type":"normal"},
                       {"name":"special:qconsole","monitor":"eDP-1","type":"special"}]"#;
        let raw: Vec<RawWorkspace> = serde_json::from_str(json).unwrap();
        assert_eq!(raw[0].id, Some(7));
        assert_eq!(raw[1].id, None);
        assert_eq!(raw[2].id, None);
    }

    #[test]
    fn workspace_json_parses_the_live_shape() {
        let json = r#"[{"id":7,"name":"7","monitor":"OD-test","monitorID":2,"windows":0},
                       {"id":-98,"name":"special:scratchpad","monitor":"HDMI-A-1","windows":1}]"#;
        let raw: Vec<RawWorkspace> = serde_json::from_str(json).unwrap();
        assert_eq!(raw[0].monitor, "OD-test");
        assert_eq!(raw[1].name, "special:scratchpad");
    }

    #[test]
    fn monitor_json_tolerates_missing_optional_fields() {
        let json = r#"[{"id":3,"name":"X","width":800,"height":600,"x":0,"y":0}]"#;
        let raw: Vec<RawMonitor> = serde_json::from_str(json).unwrap();
        let info = raw.into_iter().next().unwrap().into_info();
        assert_eq!(info.scale, 1.0);
        assert!(info.is_virtual());
    }

    #[test]
    fn monitor_backend_disambiguates_empty_descriptions() {
        for (backend, virtual_output) in [("drm", false), ("headless", true)] {
            let json = format!(
                r#"{{"id":3,"name":"X","width":800,"height":600,"x":0,"y":0,
                "hardwareDetails":{{"backend":"{backend}"}}}}"#
            );
            let raw: RawMonitor = serde_json::from_str(&json).unwrap();
            assert_eq!(raw.into_info().is_virtual(), virtual_output);
        }
    }

    #[tokio::test]
    async fn cursor_pos_move_and_layers_match_hyprland_057_ipc() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        fn spawn_once(socket: &PathBuf, reply: &'static str) -> tokio::task::JoinHandle<String> {
            let _ = std::fs::remove_file(socket);
            let listener = UnixListener::bind(socket).unwrap();
            tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 512];
                let n = stream.read(&mut buf).await.unwrap();
                stream.write_all(reply.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
                String::from_utf8_lossy(&buf[..n]).into_owned()
            })
        }

        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join(".socket.sock");
        let ctl = Hyprctl {
            socket: sock.clone(),
            instance: "test".to_owned(),
        };

        let srv = spawn_once(&sock, r#"{"x":399,"y":183}"#);
        let pos = ctl.cursor_pos().await.unwrap();
        assert_eq!(pos, CursorPos { x: 399, y: 183 });
        assert_eq!(srv.await.unwrap(), "j/cursorpos");

        let srv = spawn_once(&sock, "ok");
        ctl.move_cursor(pos).await.unwrap();
        assert_eq!(
            srv.await.unwrap(),
            "/dispatch hl.dsp.cursor.move({x=399, y=183})"
        );

        let srv = spawn_once(
            &sock,
            r#"{"DP-1":{"levels":{"0":[{"address":"0x1"}],"2":[{"address":"0x2"},{"address":"0x3"}]}},"OD-1":{"levels":{}}}"#,
        );
        let counts = ctl.layer_counts().await.unwrap();
        assert_eq!(counts.get("DP-1"), Some(&3));
        assert_eq!(counts.get("OD-1"), Some(&0));
        assert_eq!(srv.await.unwrap(), "j/layers");
    }
}
