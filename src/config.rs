use std::{collections::BTreeMap, fs, path::PathBuf};

use clap::{Parser, ValueEnum};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
pub enum TransportKind {
    #[default]
    Auto,
    Wifi,
    Usb,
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
    /// Receiver address, optionally with :port.
    #[arg(long)]
    pub host: Option<String>,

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

    /// Placement: right, left, above, below, or logical X,Y coordinates.
    #[arg(long)]
    pub position: Option<String>,

    /// Alignment on the free axis: start, center, or end.
    #[arg(long, default_value = "start")]
    pub align: String,

    #[arg(long, default_value_t = 9000)]
    pub port: u16,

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
}

impl Config {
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
