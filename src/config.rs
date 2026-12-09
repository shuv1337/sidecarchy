use std::{collections::BTreeMap, fs, path::PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum TransportKind {
    #[value(alias = "auto")]
    #[default]
    Usb,
    Wifi,
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum EncoderKind {
    #[default]
    Auto,
    Nvenc,
    Vaapi,
    X264,
}

#[derive(Debug, Clone, Parser)]
#[command(version, about)]
pub struct Config {
    #[arg(long, value_enum, default_value_t)]
    pub transport: TransportKind,

    #[arg(long, value_enum, default_value_t)]
    pub encoder: EncoderKind,

    /// Emit a synthetic moving pattern instead of capturing an output.
    #[arg(long, value_name = "testpattern")]
    pub source: Option<String>,

    /// List discoverable receivers and exit.
    #[arg(long)]
    pub list: bool,

    /// Forbid Wi-Fi discovery and streaming.
    #[arg(long, conflicts_with = "wifi_mtls")]
    pub usb_only: bool,

    /// Explicit opt-in to encrypted Wi-Fi discovery or streaming.
    #[arg(long)]
    pub wifi_mtls: bool,
    #[arg(long, requires = "wifi_mtls")]
    pub paired_id: Option<String>,
    #[arg(long, requires = "wifi_mtls")]
    pub host: Option<String>,
    #[arg(long, requires = "wifi_mtls", value_parser = clap::value_parser!(u16).range(1..))]
    pub port: Option<u16>,
    #[arg(long, global = true, env = "OPENDISPLAY_DATA_DIR")]
    pub data_dir: Option<PathBuf>,

    /// Create an output without starting a receiver session, for example 2732x2048@2.
    #[arg(long)]
    pub dry_output: Option<String>,

    /// Capture one frame as PNG and exit.
    #[arg(long)]
    pub capture_dump: Option<PathBuf>,

    /// Benchmark capture and RGB-to-YUV conversion.
    #[arg(long)]
    pub capture_bench: bool,

    #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=120))]
    pub fps: u32,

    /// Override the panel-reported display scale.
    #[arg(long)]
    pub scale: Option<f64>,

    /// Placement: right, left, above, below (Hyprland auto-* keywords), or explicit logical X,Y coordinates.
    #[arg(long)]
    pub position: Option<String>,

    /// Alignment on the free axis: start, center, or end (end sends fixed X,Y coordinates).
    #[arg(long, default_value = "start")]
    pub align: String,

    /// H.264 bitrate in bits/s. Defaults to a resolution-based ladder.
    #[arg(long)]
    pub bitrate: Option<usize>,

    #[arg(long, default_value_t = 2_000_000)]
    pub max_pending_bytes: usize,

    /// Hide the compositor cursor from captured video.
    #[arg(long)]
    pub hidden_cursor: bool,

    /// Select a specific attached iOS device by usbmuxd UDID.
    #[arg(long)]
    pub usb_udid: Option<String>,

    /// Machine-readable output for --list, --capabilities and --recover.
    #[arg(long, global = true)]
    pub json: bool,

    /// Print the control-protocol hello object and exit.
    #[arg(long)]
    pub capabilities: bool,

    /// Remove stale managed outputs left by a crashed session and exit.
    #[arg(long)]
    pub recover: bool,

    /// Controlled mode: serve the control socket and honour the lease.
    /// Defaults to $XDG_RUNTIME_DIR/sidecarchy/control.sock.
    #[arg(long, value_name = "PATH")]
    pub control_socket: Option<Option<PathBuf>>,

    /// Seconds without a control connection before a clean stop; 0 disables.
    #[arg(long, value_name = "SECONDS", default_value_t = crate::control::DEFAULT_LEASE_GRACE_S)]
    pub lease_grace: u64,

    /// End the session if the receiver's install ID differs.
    #[arg(long, value_name = "INSTALL_ID")]
    pub expect_id: Option<String>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Manage encrypted Wi-Fi receiver trust.
    Pair(PairOptions),
    /// Talk to a running session over its control socket.
    Ctl {
        #[arg(value_enum)]
        action: CtlVerb,
        /// Control socket path.
        #[arg(long, value_name = "PATH")]
        socket: Option<PathBuf>,
    },
    /// Read, write, or clear the Quickshell controller marker safely.
    Marker {
        #[arg(value_enum)]
        action: MarkerVerb,
        /// Base runtime directory (defaults to XDG_RUNTIME_DIR); marker lives at <DIR>/sidecarchy/controller.json.
        #[arg(long, value_name = "DIR")]
        runtime_dir: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, clap::Args)]
#[group(required = true, multiple = false)]
pub struct PairOptions {
    #[arg(long)]
    pub qr: bool,
    #[arg(long)]
    pub list: bool,
    #[arg(long)]
    pub revoke: Option<String>,
    #[arg(long, num_args = 2, value_names = ["ID", "HOST_OR_CLEAR"])]
    pub set_host: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum CtlVerb {
    Status,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MarkerVerb {
    /// Print the stored marker JSON line if present, or nothing when absent.
    Read,
    /// Validate a single-line JSON object from stdin and write it atomically.
    Write,
    /// Remove the stored marker file if present.
    Clear,
}

impl Config {
    /// The control socket path when Controlled mode is requested.
    pub fn control_socket_path(&self) -> anyhow::Result<Option<PathBuf>> {
        match &self.control_socket {
            None => Ok(None),
            Some(None) => Ok(Some(crate::control::default_socket_path()?)),
            Some(Some(path)) => Ok(Some(path.clone())),
        }
    }

    pub fn parse_output(value: &str) -> anyhow::Result<(u32, u32, f64)> {
        let (size, scale) = value
            .split_once('@')
            .ok_or_else(|| anyhow::anyhow!("output must have WIDTHxHEIGHT@SCALE form"))?;
        let (width, height) = size
            .split_once('x')
            .ok_or_else(|| anyhow::anyhow!("output must have WIDTHxHEIGHT@SCALE form"))?;
        let parsed = (width.parse()?, height.parse()?, scale.parse()?);
        anyhow::ensure!(
            parsed.0 > 0 && parsed.1 > 0 && parsed.2 > 0.0,
            "output dimensions and scale must be positive"
        );
        Ok(parsed)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DevicePreferences {
    #[serde(default)]
    pub devices: BTreeMap<String, DevicePreference>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DevicePreference {
    pub position: Option<String>,
    pub scale: Option<f64>,
}

impl DevicePreferences {
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("opendisplay-hypr/devices.toml")
    }

    pub fn load() -> anyhow::Result<Self> {
        let path = Self::path();
        match fs::read_to_string(&path) {
            Ok(contents) => Ok(toml::from_str(&contents)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, toml::to_string_pretty(self)?)?;
        fs::rename(temporary, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn parses_dry_output() {
        assert_eq!(
            Config::parse_output("2732x2048@2").unwrap(),
            (2732, 2048, 2.0)
        );
        assert!(Config::parse_output("2732x2048").is_err());
    }
}
