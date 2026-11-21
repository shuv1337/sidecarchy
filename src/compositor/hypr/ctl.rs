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

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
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
        Ok(raw
            .into_iter()
            .map(|w| WorkspaceInfo {
                id: w.id,
                name: w.name,
                monitor: w.monitor,
                windows: w.windows,
            })
            .collect())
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

    /// Restore a literal workspace name through Hyprland 0.56's Lua dispatcher.
    /// `/dispatch` wraps its argument in `hl.dispatch(...)` on Lua-configured
    /// compositors. `name:` prevents names such as `previous` becoming selectors.
    pub async fn move_workspace_to_monitor(&self, workspace: &str, monitor: &str) -> Result<()> {
        self.request_ok(&format!(
            "/dispatch hl.dsp.workspace.move({{workspace=\"name:{}\", monitor=\"{}\"}})",
            escape_lua(workspace),
            escape_lua(monitor),
        ))
        .await
        .map(|_| ())
    }

    /// `hyprctl reload`, only used by the smoke script path.
    pub async fn reload(&self) -> Result<()> {
        self.request_ok("/reload").await.map(|_| ())
    }
}

/// A runtime monitor rule, serialised as an `hl.monitor({...})` call.
#[derive(Clone, Debug, PartialEq)]
pub struct MonitorRule {
    /// Output name, or the empty string for the catch-all form.
    pub output: String,
    /// `"2732x2048@60"`, `"preferred"`, `"disable"`, …
    pub mode: String,
    /// `"5120x0"` or `"auto"`.
    pub position: String,
    pub scale: f64,
    pub transform: Transform,
}

impl MonitorRule {
    /// Build the rule that realises a [`crate::compositor::MonitorSpec`].
    pub fn from_spec(spec: &crate::compositor::MonitorSpec) -> Self {
        Self {
            output: spec.name.clone(),
            mode: spec.mode_string(),
            position: format!("{}x{}", spec.x, spec.y),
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
            width: self.width,
            height: self.height,
            refresh_hz: self.refresh_rate,
            x: self.x,
            y: self.y,
            scale: if self.scale > 0.0 { self.scale } else { 1.0 },
            transform: Transform::from_u32(self.transform),
            disabled: self.disabled,
            focused: self.focused,
            active_workspace: self.active_workspace.map(|w| (w.id, w.name)),
        }
    }
}

#[derive(Debug, Deserialize)]
struct RawWorkspaceRef {
    id: i64,
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct RawWorkspace {
    id: i64,
    name: String,
    #[serde(default)]
    monitor: String,
    #[serde(default)]
    windows: u32,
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
    use crate::compositor::MonitorSpec;

    fn spec() -> MonitorSpec {
        MonitorSpec {
            name: "OD-1a2b3c4d".into(),
            width: 2732,
            height: 2048,
            refresh_mhz: 60_000,
            x: 5120,
            y: 0,
            scale: 2.0,
            transform: Transform::Normal,
        }
    }

    async fn workspace_request(workspace: &str, monitor: &str, reply: &str) -> (String, bool) {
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
            tokio::join!(ctl.move_workspace_to_monitor(workspace, monitor), server);
        (request, result.is_ok())
    }

    #[tokio::test]
    async fn workspace_restore_uses_lua_dispatch() {
        let (request, ok) = workspace_request("7", "OD-test", "ok").await;
        assert!(ok);
        assert_eq!(
            request,
            r#"/dispatch hl.dsp.workspace.move({workspace="name:7", monitor="OD-test"})"#
        );
    }

    #[tokio::test]
    async fn workspace_restore_quotes_literal_names_and_rejects_warnings() {
        let (request, ok) = workspace_request(
            "work \"notes\"\\draft\n\r",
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
            ctl.move_workspace_to_monitor(&workspace.name, &target)
                .await?;
            let restored = ctl.workspaces().await?;
            anyhow::ensure!(
                restored
                    .iter()
                    .any(|w| w.name == workspace.name && w.monitor == target),
                "workspace was not restored to target output: {restored:?}"
            );
            Ok::<_, anyhow::Error>(())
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
        assert_eq!(infos[1].active_workspace, Some((7, "7".to_string())));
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
}
