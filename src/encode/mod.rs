mod ffmpeg;
mod select;

pub use ffmpeg::FfmpegEncoder;
pub use ffmpeg::SwscaleFrameConverter;
pub use select::{EncoderBackend, select_backend};

use anyhow::Result;

#[derive(Debug, Clone)]
pub struct RawFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bgra: Vec<u8>,
    pub captured_ms: u64,
}

pub fn capture_to_bgra(frame: &crate::capture::RawFrame, mut bgra: Vec<u8>) -> RawFrame {
    let stride = frame.width as usize * 4;
    let frame_bytes = stride * frame.height as usize;
    // Leave 64 initialized trailing bytes (AV_INPUT_BUFFER_PADDING_SIZE) so
    // libswscale's SIMD loaders never read past the end of the final band.
    bgra.resize(frame_bytes + 64, 0);
    bgra[frame_bytes..].fill(0);
    for y in 0..frame.height as usize {
        let source = frame.row(y as u32);
        let target = &mut bgra[y * stride..(y + 1) * stride];
        match frame.format {
            crate::capture::PixelFormat::Xrgb8888 | crate::capture::PixelFormat::Argb8888 => {
                target.copy_from_slice(source);
            }
            crate::capture::PixelFormat::Xbgr8888 | crate::capture::PixelFormat::Abgr8888 => {
                let (src, _) = source.as_chunks::<4>();
                let (dst, _) = target.as_chunks_mut::<4>();
                for (src, dst) in src.iter().zip(dst) {
                    *dst = [src[2], src[1], src[0], src[3]];
                }
            }
        }
    }
    RawFrame {
        width: frame.width,
        height: frame.height,
        stride,
        bgra,
        captured_ms: crate::telemetry::unix_millis(),
    }
}

#[derive(Debug, Clone)]
pub struct AccessUnit {
    pub bytes: Vec<u8>,
    pub keyframe: bool,
    pub captured_ms: u64,
}

pub trait Encoder {
    fn encode(&mut self, frame: &RawFrame, force_idr: bool) -> Result<Vec<AccessUnit>>;
}
