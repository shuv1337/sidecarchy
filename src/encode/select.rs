use anyhow::{Result, bail};

use super::FfmpegEncoder;
use crate::config::EncoderKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderBackend {
    Nvenc,
    Vaapi,
    X264,
}

impl EncoderBackend {
    pub fn codec_name(self) -> &'static str {
        match self {
            Self::Nvenc => "h264_nvenc",
            Self::Vaapi => "h264_vaapi",
            Self::X264 => "libx264",
        }
    }
}

pub fn select_backend(requested: EncoderKind) -> Result<EncoderBackend> {
    let choices: &[EncoderBackend] = match requested {
        // The current CPU-frame pipeline has no VAAPI hwupload/hw-frames
        // context. Keep explicit VAAPI fail-closed until that path exists.
        EncoderKind::Auto => &[EncoderBackend::Nvenc, EncoderBackend::X264],
        EncoderKind::Nvenc => &[EncoderBackend::Nvenc],
        EncoderKind::Vaapi => &[EncoderBackend::Vaapi],
        EncoderKind::X264 => &[EncoderBackend::X264],
    };
    for backend in choices {
        if FfmpegEncoder::probe(*backend).is_ok() {
            return Ok(*backend);
        }
    }
    bail!("none of the requested H.264 encoders could be opened")
}
