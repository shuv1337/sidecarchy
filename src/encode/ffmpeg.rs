use anyhow::{Context, Result, anyhow};
use ffmpeg_next as ffmpeg;

use ffmpeg::{
    codec,
    format::Pixel,
    frame,
    software::scaling::{context::Context as ScaleContext, flag::Flags},
    util::picture::Type as PictureType,
};

use super::{AccessUnit, Encoder, RawFrame};
use crate::encode::select::EncoderBackend;
use crate::wire::annexb::AnnexBNormalizer;

pub struct FfmpegEncoder {
    encoder: codec::encoder::video::Encoder,
    scaler: ScaleContext,
    source: frame::Video,
    yuv: frame::Video,
    normalizer: AnnexBNormalizer,
    next_pts: i64,
    input_width: u32,
    input_height: u32,
    force_pending: bool,
}

pub struct SwscaleFrameConverter {
    scaler: Option<ScaleContext>,
    source: Option<frame::Video>,
    output: Option<frame::Video>,
    dimensions: Option<(u32, u32, u32, u32)>,
    target: Option<(u32, u32)>,
    bgra: Vec<u8>,
}

impl SwscaleFrameConverter {
    pub fn new() -> Self {
        Self {
            scaler: None,
            source: None,
            output: None,
            dimensions: None,
            target: None,
            bgra: Vec::new(),
        }
    }

    pub fn new_scaled(width: u32, height: u32) -> Self {
        Self {
            target: Some((width, height)),
            ..Self::new()
        }
    }
}

impl Default for SwscaleFrameConverter {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::capture::FrameConverter for SwscaleFrameConverter {
    fn convert(&mut self, input: &crate::capture::RawFrame) -> Result<()> {
        ffmpeg::init().context("initialize FFmpeg")?;
        let raw = crate::encode::capture_to_bgra(input, std::mem::take(&mut self.bgra));
        let (output_width, output_height) = self.target.unwrap_or((input.width, input.height));
        let dimensions = (input.width, input.height, output_width, output_height);
        if self.dimensions != Some(dimensions) {
            self.scaler = Some(ScaleContext::get(
                Pixel::BGRA,
                input.width,
                input.height,
                Pixel::NV12,
                output_width,
                output_height,
                Flags::BILINEAR,
            )?);
            self.source = Some(frame::Video::new(Pixel::BGRA, input.width, input.height));
            self.output = Some(frame::Video::new(Pixel::NV12, output_width, output_height));
            self.dimensions = Some(dimensions);
        }
        let source = self.source.as_mut().expect("source initialized");
        for row in 0..input.height as usize {
            let src = &raw.bgra[row * raw.stride..row * raw.stride + raw.width as usize * 4];
            let stride = source.stride(0);
            source.data_mut(0)[row * stride..row * stride + src.len()].copy_from_slice(src);
        }
        self.scaler
            .as_mut()
            .expect("scaler initialized")
            .run(source, self.output.as_mut().expect("output initialized"))?;
        self.bgra = raw.bgra;
        Ok(())
    }

    fn describe(&self) -> String {
        "swscale packed-rgb->nv12".to_owned()
    }
}

impl FfmpegEncoder {
    pub fn probe(backend: EncoderBackend) -> Result<()> {
        // Current NVIDIA drivers reject 64x64 even though the encoder exists.
        let mut encoder = Self::new(backend, 256, 256, 30, 1_000_000)?;
        let mut frame = RawFrame {
            width: 256,
            height: 256,
            stride: 256 * 4,
            bgra: vec![0; 256 * 256 * 4],
            captured_ms: 0,
        };
        for captured_ms in 0..8 {
            frame.captured_ms = captured_ms;
            if encoder
                .encode(&frame, true)?
                .iter()
                .any(|unit| unit.keyframe)
            {
                return Ok(());
            }
        }
        Err(anyhow!("encoder probe produced no IDR"))
    }

    pub fn new(
        backend: EncoderBackend,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: usize,
    ) -> Result<Self> {
        Self::new_scaled(backend, width, height, width, height, fps, bitrate)
    }

    pub fn new_scaled(
        backend: EncoderBackend,
        input_width: u32,
        input_height: u32,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: usize,
    ) -> Result<Self> {
        ffmpeg::init().context("initialize FFmpeg")?;
        let codec = codec::encoder::find_by_name(backend.codec_name())
            .ok_or_else(|| anyhow!("FFmpeg encoder {} is unavailable", backend.codec_name()))?;
        let mut video = codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        video.set_width(width);
        video.set_height(height);
        video.set_format(Pixel::NV12);
        video.set_time_base((1, fps as i32));
        video.set_frame_rate(Some((fps as i32, 1)));
        video.set_bit_rate(bitrate);
        video.set_max_b_frames(0);
        video.set_gop(fps * 2);

        let mut options = ffmpeg::Dictionary::new();
        match backend {
            EncoderBackend::Nvenc => {
                options.set("preset", "p2");
                options.set("tune", "ull");
                options.set("rc", "cbr");
                options.set("zerolatency", "1");
                options.set("forced-idr", "1");
            }
            EncoderBackend::Vaapi => {
                options.set("bf", "0");
            }
            EncoderBackend::X264 => {
                options.set("preset", "veryfast");
                options.set("tune", "zerolatency");
                options.set("profile", "high");
                options.set("x264-params", "repeat-headers=1:scenecut=0");
                options.set("forced-idr", "1");
            }
        }
        let encoder = video.open_with(options)?;
        let scaler = ScaleContext::get(
            Pixel::BGRA,
            input_width,
            input_height,
            Pixel::NV12,
            width,
            height,
            Flags::BILINEAR,
        )?;
        let source = frame::Video::new(Pixel::BGRA, input_width, input_height);
        let yuv = frame::Video::new(Pixel::NV12, width, height);
        Ok(Self {
            encoder,
            scaler,
            source,
            yuv,
            normalizer: AnnexBNormalizer::default(),
            next_pts: 0,
            input_width,
            input_height,
            force_pending: false,
        })
    }
}

impl Encoder for FfmpegEncoder {
    fn encode(&mut self, input: &RawFrame, force_idr: bool) -> Result<Vec<AccessUnit>> {
        let expected = input.stride.saturating_mul(input.height as usize);
        anyhow::ensure!(input.bgra.len() >= expected, "short BGRA frame");
        anyhow::ensure!(
            input.width == self.input_width && input.height == self.input_height,
            "frame size changed; recreate encoder"
        );

        for row in 0..input.height as usize {
            let src =
                &input.bgra[row * input.stride..row * input.stride + input.width as usize * 4];
            let dst_stride = self.source.stride(0);
            self.source.data_mut(0)[row * dst_stride..row * dst_stride + src.len()]
                .copy_from_slice(src);
        }
        self.source.set_pts(Some(self.next_pts));
        self.source.set_kind(PictureType::None);
        self.force_pending |= force_idr;
        if self.force_pending {
            self.source.set_kind(PictureType::I);
        }
        self.next_pts += 1;

        self.yuv.set_pts(self.source.pts());
        self.yuv.set_kind(self.source.kind());
        self.scaler.run(&self.source, &mut self.yuv)?;
        self.encoder.send_frame(&self.yuv)?;

        let mut units = Vec::new();
        loop {
            let mut packet = ffmpeg::Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    if let Some(data) = packet.data() {
                        let bytes = self.normalizer.normalize(data)?;
                        if !crate::wire::annexb::contains_vcl(&bytes) {
                            continue;
                        }
                        let keyframe =
                            crate::wire::walk_nal_types(&bytes).contains(&crate::wire::NAL_IDR);
                        if keyframe {
                            self.force_pending = false;
                        }
                        if self.force_pending && !keyframe {
                            continue;
                        }
                        units.push(AccessUnit {
                            bytes,
                            keyframe,
                            captured_ms: input.captured_ms,
                        });
                    }
                }
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::error::EAGAIN => break,
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(units)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::test_pattern;

    #[test]
    fn x264_forced_keyframe_is_an_idr_with_parameter_sets() {
        let mut encoder = FfmpegEncoder::new(EncoderBackend::X264, 256, 256, 30, 2_000_000)
            .expect("libx264 is a runtime dependency");
        let first = encoder.encode(&test_pattern(256, 256, 0), true).unwrap();
        assert!(first.iter().any(|unit| unit.keyframe));
        let _ = encoder.encode(&test_pattern(256, 256, 1), false).unwrap();
        let forced = encoder.encode(&test_pattern(256, 256, 2), true).unwrap();
        let idr = forced
            .iter()
            .find(|unit| unit.keyframe)
            .expect("forced IDR");
        let types = crate::wire::walk_nal_types(&idr.bytes);
        assert_eq!(&types[..2], &[crate::wire::NAL_SPS, crate::wire::NAL_PPS]);
        assert!(types.contains(&crate::wire::NAL_IDR));
    }
}
