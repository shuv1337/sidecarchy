use std::ffi::c_int;
use std::ptr::{self, NonNull};

use anyhow::{Context, Result, anyhow};
use ffmpeg_next as ffmpeg;

use ffmpeg::{
    codec, format::Pixel, frame, software::scaling::flag::Flags, util::picture::Type as PictureType,
};

use super::{AccessUnit, Encoder, RawFrame};
use crate::capture::PixelFormat;
use crate::encode::select::EncoderBackend;
use crate::wire::annexb::AnnexBNormalizer;

const MIN_BANDED_HEIGHT: u32 = 256;
const MIN_ROWS_PER_BAND: usize = 128;
const MAX_SCALER_BANDS: usize = 8;
const INPUT_PADDING_BYTES: usize = 64;

struct ScalerBand {
    ctx: NonNull<ffmpeg::ffi::SwsContext>,
    y_start: usize,
    src_height: usize,
    dst_height: usize,
}

// SAFETY: Each ScalerBand owns an independent `SwsContext` and writes only to its
// disjoint row slice inside a `BandedScaler::convert` call.
unsafe impl Send for ScalerBand {}

impl Drop for ScalerBand {
    fn drop(&mut self) {
        unsafe {
            ffmpeg::ffi::sws_freeContext(self.ctx.as_ptr());
        }
    }
}

#[derive(Clone, Copy)]
struct SendConstPtr(*const u8);
// SAFETY: Used inside `std::thread::scope` to read disjoint non-mutated source rows.
unsafe impl Send for SendConstPtr {}

#[derive(Clone, Copy)]
struct SendMutPtr(*mut u8);
// SAFETY: Used inside `std::thread::scope` to write disjoint non-overlapping NV12 output rows.
unsafe impl Send for SendMutPtr {}

struct BandedScaler {
    bands: Vec<ScalerBand>,
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    padded_bgra: Vec<u8>,
}

impl BandedScaler {
    fn new(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Result<Self> {
        let workers = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1);
        Self::with_bands(src_w, src_h, dst_w, dst_h, workers)
    }

    fn with_bands(
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        requested_bands: usize,
    ) -> Result<Self> {
        anyhow::ensure!(
            src_w > 0 && src_h > 0 && dst_w > 0 && dst_h > 0,
            "empty scaler size"
        );
        let band_count = if src_w == dst_w
            && src_h == dst_h
            && src_h >= MIN_BANDED_HEIGHT
            && src_h.is_multiple_of(2)
            && src_w.is_multiple_of(2)
        {
            requested_bands
                .clamp(1, MAX_SCALER_BANDS)
                .min((src_h as usize / MIN_ROWS_PER_BAND).max(1))
        } else {
            1
        };

        let src_fmt: ffmpeg::ffi::AVPixelFormat = Pixel::BGRA.into();
        let dst_fmt: ffmpeg::ffi::AVPixelFormat = Pixel::NV12.into();
        // Use box-averaged AREA chroma subsampling when unscaled (1:1 luma) so every
        // 2-row chroma pair stays independent of neighboring bands across seams.
        let flags = if src_w == dst_w && src_h == dst_h {
            Flags::AREA.bits()
        } else {
            Flags::BILINEAR.bits()
        };

        if band_count <= 1 {
            let ptr = unsafe {
                ffmpeg::ffi::sws_getContext(
                    src_w as c_int,
                    src_h as c_int,
                    src_fmt,
                    dst_w as c_int,
                    dst_h as c_int,
                    dst_fmt,
                    flags,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            let ctx = NonNull::new(ptr).ok_or_else(|| anyhow!("sws_getContext returned null"))?;
            return Ok(Self {
                bands: vec![ScalerBand {
                    ctx,
                    y_start: 0,
                    src_height: src_h as usize,
                    dst_height: dst_h as usize,
                }],
                src_width: src_w,
                src_height: src_h,
                dst_width: dst_w,
                dst_height: dst_h,
                padded_bgra: Vec::new(),
            });
        }

        let nominal = ((src_h as usize / band_count) & !15).max(16);
        let mut bands = Vec::with_capacity(band_count);
        for index in 0..band_count {
            let y_start = index * nominal;
            let height = if index + 1 == band_count {
                src_h as usize - y_start
            } else {
                nominal
            };
            let ptr = unsafe {
                ffmpeg::ffi::sws_getContext(
                    src_w as c_int,
                    height as c_int,
                    src_fmt,
                    dst_w as c_int,
                    height as c_int,
                    dst_fmt,
                    flags,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            let ctx = NonNull::new(ptr).ok_or_else(|| anyhow!("sws_getContext returned null"))?;
            bands.push(ScalerBand {
                ctx,
                y_start,
                src_height: height,
                dst_height: height,
            });
        }

        Ok(Self {
            bands,
            src_width: src_w,
            src_height: src_h,
            dst_width: dst_w,
            dst_height: dst_h,
            padded_bgra: Vec::new(),
        })
    }

    fn convert_direct_nv12(
        &self,
        src: &[u8],
        src_stride: usize,
        format: PixelFormat,
        dst: &mut frame::Video,
    ) -> Result<()> {
        let width = self.src_width as usize;
        let height = self.src_height as usize;
        let min_src_stride = width * 4;
        anyhow::ensure!(src_stride >= min_src_stride, "short capture stride");
        let required = src_stride.saturating_mul(height);
        anyhow::ensure!(src.len() >= required, "short capture frame");
        anyhow::ensure!(
            dst.format() == Pixel::NV12
                && dst.width() == self.dst_width
                && dst.height() == self.dst_height,
            "destination NV12 frame mismatch"
        );
        let writable = unsafe { ffmpeg::ffi::av_frame_make_writable(dst.as_mut_ptr()) };
        anyhow::ensure!(writable >= 0, "av_frame_make_writable failed: {writable}");

        let dst_y_stride = dst.stride(0);
        let dst_uv_stride = dst.stride(1);
        anyhow::ensure!(
            dst_y_stride >= width && dst_uv_stride >= width,
            "short NV12 stride"
        );
        let y_base = unsafe { (*dst.as_mut_ptr()).data[0] };
        let uv_base = unsafe { (*dst.as_mut_ptr()).data[1] };
        anyhow::ensure!(!y_base.is_null() && !uv_base.is_null(), "null NV12 plane");

        let (ro, go, bo) = format.rgb_offsets();
        let threads = if height >= MIN_BANDED_HEIGHT as usize {
            self.bands.len().max(1)
        } else {
            1
        };

        // SAFETY: Both planes are non-overlapping slices within the writable
        // FFmpeg AVFrame buffer with at least `dst_y_stride * height` and
        // `dst_uv_stride * (height / 2)` bytes.
        let (luma, chroma) = unsafe {
            (
                std::slice::from_raw_parts_mut(y_base, dst_y_stride * height),
                std::slice::from_raw_parts_mut(uv_base, dst_uv_stride * (height / 2)),
            )
        };
        let src_valid = &src[..required];
        if threads <= 1 {
            convert_bt601_band(
                src_valid,
                src_stride,
                width,
                luma,
                dst_y_stride,
                chroma,
                dst_uv_stride,
                ro,
                go,
                bo,
            );
            return Ok(());
        }

        let band_rows = (height / 2).div_ceil(threads) * 2;
        std::thread::scope(|scope| {
            for ((src_band, y_band), uv_band) in src_valid
                .chunks(band_rows * src_stride)
                .zip(luma.chunks_mut(band_rows * dst_y_stride))
                .zip(chroma.chunks_mut((band_rows / 2) * dst_uv_stride))
            {
                scope.spawn(move || {
                    convert_bt601_band(
                        src_band,
                        src_stride,
                        width,
                        y_band,
                        dst_y_stride,
                        uv_band,
                        dst_uv_stride,
                        ro,
                        go,
                        bo,
                    );
                });
            }
        });
        Ok(())
    }

    fn can_convert_direct(&self) -> bool {
        self.src_width == self.dst_width
            && self.src_height == self.dst_height
            && self.src_width >= 2
            && self.src_height >= 2
            && self.src_width.is_multiple_of(2)
            && self.src_height.is_multiple_of(2)
    }

    fn convert_capture(
        &mut self,
        src: &[u8],
        src_stride: usize,
        format: PixelFormat,
        dst: &mut frame::Video,
        scratch_bgra: &mut Vec<u8>,
    ) -> Result<()> {
        if self.can_convert_direct() {
            return self.convert_direct_nv12(src, src_stride, format, dst);
        }
        match format {
            PixelFormat::Xrgb8888 | PixelFormat::Argb8888 => self.convert(src, src_stride, dst),
            PixelFormat::Xbgr8888 | PixelFormat::Abgr8888 => {
                let row_bytes = self.src_width as usize * 4;
                anyhow::ensure!(src_stride >= row_bytes, "short capture stride");
                let required = src_stride.saturating_mul(self.src_height as usize);
                anyhow::ensure!(src.len() >= required, "short capture frame");
                let frame_bytes = row_bytes * self.src_height as usize;
                scratch_bgra.resize(frame_bytes + INPUT_PADDING_BYTES, 0);
                scratch_bgra[frame_bytes..].fill(0);
                for y in 0..self.src_height as usize {
                    let s = &src[y * src_stride..y * src_stride + row_bytes];
                    let d = &mut scratch_bgra[y * row_bytes..(y + 1) * row_bytes];
                    let (src_px, _) = s.as_chunks::<4>();
                    let (dst_px, _) = d.as_chunks_mut::<4>();
                    for (sp, dp) in src_px.iter().zip(dst_px) {
                        *dp = [sp[2], sp[1], sp[0], sp[3]];
                    }
                }
                self.convert(scratch_bgra, row_bytes, dst)
            }
        }
    }

    fn convert(&mut self, bgra: &[u8], src_stride: usize, dst: &mut frame::Video) -> Result<()> {
        let min_src_stride = self.src_width as usize * 4;
        anyhow::ensure!(src_stride >= min_src_stride, "short BGRA stride");
        let required = src_stride.saturating_mul(self.src_height as usize);
        anyhow::ensure!(bgra.len() >= required, "short BGRA frame");
        anyhow::ensure!(
            dst.format() == Pixel::NV12
                && dst.width() == self.dst_width
                && dst.height() == self.dst_height,
            "destination NV12 frame mismatch"
        );
        let writable = unsafe { ffmpeg::ffi::av_frame_make_writable(dst.as_mut_ptr()) };
        anyhow::ensure!(writable >= 0, "av_frame_make_writable failed: {writable}");

        let dst_y_stride = dst.stride(0);
        let dst_uv_stride = dst.stride(1);
        anyhow::ensure!(
            dst_y_stride >= self.dst_width as usize && dst_uv_stride >= self.dst_width as usize,
            "short NV12 stride"
        );
        let y_base = unsafe { (*dst.as_mut_ptr()).data[0] };
        let uv_base = unsafe { (*dst.as_mut_ptr()).data[1] };
        anyhow::ensure!(!y_base.is_null() && !uv_base.is_null(), "null NV12 plane");

        let src_slice = if bgra.len() >= required + INPUT_PADDING_BYTES {
            &bgra[..required + INPUT_PADDING_BYTES]
        } else {
            self.padded_bgra.resize(required + INPUT_PADDING_BYTES, 0);
            self.padded_bgra[..required].copy_from_slice(&bgra[..required]);
            self.padded_bgra[required..].fill(0);
            &self.padded_bgra
        };

        let src_c_stride = c_int::try_from(src_stride).context("BGRA stride overflow")?;
        let y_c_stride = c_int::try_from(dst_y_stride).context("NV12 Y stride overflow")?;
        let uv_c_stride = c_int::try_from(dst_uv_stride).context("NV12 UV stride overflow")?;
        let src_ptr = SendConstPtr(src_slice.as_ptr());
        let y_ptr = SendMutPtr(y_base);
        let uv_ptr = SendMutPtr(uv_base);

        if self.bands.len() == 1 {
            return scale_band(
                &mut self.bands[0],
                src_ptr,
                src_stride,
                src_c_stride,
                y_ptr,
                dst_y_stride,
                y_c_stride,
                uv_ptr,
                dst_uv_stride,
                uv_c_stride,
            );
        }

        let results: Vec<Result<()>> = std::thread::scope(|scope| {
            let handles: Vec<_> = self
                .bands
                .iter_mut()
                .map(|band| {
                    scope.spawn(move || {
                        scale_band(
                            band,
                            src_ptr,
                            src_stride,
                            src_c_stride,
                            y_ptr,
                            dst_y_stride,
                            y_c_stride,
                            uv_ptr,
                            dst_uv_stride,
                            uv_c_stride,
                        )
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join()
                        .unwrap_or_else(|_| Err(anyhow!("swscale band worker panicked")))
                })
                .collect()
        });
        for result in results {
            result?;
        }
        Ok(())
    }
}

/// BT.601 limited-range packed 32-bit RGBX -> NV12 for one even-height band of rows.
///
/// Written without per-pixel branches so LLVM auto-vectorises the inner loops
/// on both NEON and x86_64 SIMD, avoiding libswscale overhead and extra 22 MB
/// staging copies on the common native-resolution 1:1 path.
#[allow(clippy::too_many_arguments)]
fn convert_bt601_band(
    src: &[u8],
    src_stride: usize,
    width: usize,
    luma: &mut [u8],
    y_stride: usize,
    chroma: &mut [u8],
    uv_stride: usize,
    ro: usize,
    go: usize,
    bo: usize,
) {
    let row_bytes = width * 4;
    for ((rows, y_rows), uv_row) in src
        .chunks_exact(src_stride * 2)
        .zip(luma.chunks_mut(y_stride * 2))
        .zip(chroma.chunks_mut(uv_stride))
    {
        let top = &rows[..row_bytes];
        let bottom = &rows[src_stride..src_stride + row_bytes];
        let (y_top_full, y_bot_full) = y_rows.split_at_mut(y_stride);
        for (source, target) in [
            (top, &mut y_top_full[..width]),
            (bottom, &mut y_bot_full[..width]),
        ] {
            for (pixel, y) in source.as_chunks::<4>().0.iter().zip(target.iter_mut()) {
                let (r, g, b) = (pixel[ro] as u32, pixel[go] as u32, pixel[bo] as u32);
                *y = ((66 * r + 129 * g + 25 * b + 128 + (16 << 8)) >> 8) as u8;
            }
        }
        for ((a, b2), uv) in top
            .as_chunks::<8>()
            .0
            .iter()
            .zip(bottom.as_chunks::<8>().0)
            .zip(uv_row[..width].as_chunks_mut::<2>().0)
        {
            let r = (a[ro] as i32 + a[4 + ro] as i32 + b2[ro] as i32 + b2[4 + ro] as i32 + 2) >> 2;
            let g = (a[go] as i32 + a[4 + go] as i32 + b2[go] as i32 + b2[4 + go] as i32 + 2) >> 2;
            let b = (a[bo] as i32 + a[4 + bo] as i32 + b2[bo] as i32 + b2[4 + bo] as i32 + 2) >> 2;
            uv[0] = ((-38 * r - 74 * g + 112 * b + 128 + (128 << 8)) >> 8) as u8;
            uv[1] = ((112 * r - 94 * g - 18 * b + 128 + (128 << 8)) >> 8) as u8;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn scale_band(
    band: &mut ScalerBand,
    src_ptr: SendConstPtr,
    src_stride: usize,
    src_c_stride: c_int,
    y_ptr: SendMutPtr,
    dst_y_stride: usize,
    y_c_stride: c_int,
    uv_ptr: SendMutPtr,
    dst_uv_stride: usize,
    uv_c_stride: c_int,
) -> Result<()> {
    let y0 = band.y_start;
    let src_band = unsafe { src_ptr.0.add(y0 * src_stride) };
    let y_band = unsafe { y_ptr.0.add(y0 * dst_y_stride) };
    let uv_band = unsafe { uv_ptr.0.add((y0 / 2) * dst_uv_stride) };
    let src_slices = [src_band, ptr::null(), ptr::null(), ptr::null()];
    let src_strides = [src_c_stride, 0, 0, 0];
    let dst_slices = [y_band, uv_band, ptr::null_mut(), ptr::null_mut()];
    let mut dst_strides = [y_c_stride, uv_c_stride, 0, 0];
    let scaled_rows = unsafe {
        ffmpeg::ffi::sws_scale(
            band.ctx.as_ptr(),
            src_slices.as_ptr() as _,
            src_strides.as_ptr(),
            0,
            band.src_height as c_int,
            dst_slices.as_ptr(),
            dst_strides.as_mut_ptr() as _,
        )
    };
    anyhow::ensure!(
        scaled_rows == band.dst_height as c_int,
        "sws_scale converted {scaled_rows} rows, expected {}",
        band.dst_height
    );
    Ok(())
}

pub struct FfmpegEncoder {
    encoder: codec::encoder::video::Encoder,
    scaler: BandedScaler,
    yuv: frame::Video,
    scratch_bgra: Vec<u8>,
    normalizer: AnnexBNormalizer,
    next_pts: i64,
    input_width: u32,
    input_height: u32,
    force_pending: bool,
}

pub struct SwscaleFrameConverter {
    scaler: Option<BandedScaler>,
    output: Option<frame::Video>,
    dimensions: Option<(u32, u32, u32, u32)>,
    target: Option<(u32, u32)>,
    bgra: Vec<u8>,
}

impl SwscaleFrameConverter {
    pub fn new() -> Self {
        Self {
            scaler: None,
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
        let (output_width, output_height) = self.target.unwrap_or((input.width, input.height));
        let dimensions = (input.width, input.height, output_width, output_height);
        if self.dimensions != Some(dimensions) {
            self.scaler = Some(BandedScaler::new(
                input.width,
                input.height,
                output_width,
                output_height,
            )?);
            self.output = Some(frame::Video::new(Pixel::NV12, output_width, output_height));
            self.dimensions = Some(dimensions);
        }
        let scaler = self.scaler.as_mut().expect("scaler initialized");
        let output = self.output.as_mut().expect("output initialized");
        scaler.convert_capture(
            &input.data,
            input.stride as usize,
            input.format,
            output,
            &mut self.bgra,
        )?;
        Ok(())
    }

    fn describe(&self) -> String {
        "threaded bt601/swscale rgbx->nv12".to_owned()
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
        // Keyframes are requested explicitly via `kf` / `force_idr` (and on
        // writer drops); a 30 s safety ceiling avoids periodic multi-megabyte
        // IDR spikes over Wi-Fi every 2 s.
        video.set_gop(fps.saturating_mul(30).max(1));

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
                options.set("preset", "superfast");
                options.set("tune", "zerolatency");
                options.set("profile", "high");
                options.set(
                    "x264-params",
                    "repeat-headers=1:scenecut=0:me=umh:merange=64",
                );
                options.set("forced-idr", "1");
            }
        }
        let encoder = video.open_with(options)?;
        let scaler = BandedScaler::new(input_width, input_height, width, height)?;
        let yuv = frame::Video::new(Pixel::NV12, width, height);
        Ok(Self {
            encoder,
            scaler,
            yuv,
            scratch_bgra: Vec::new(),
            normalizer: AnnexBNormalizer::default(),
            next_pts: 0,
            input_width,
            input_height,
            force_pending: false,
        })
    }

    /// Convert and encode a captured Wayland frame directly without an
    /// intermediate BGRA repack allocation on the hot path.
    pub fn encode_capture(
        &mut self,
        frame: &crate::capture::RawFrame,
        force_idr: bool,
    ) -> Result<Vec<AccessUnit>> {
        let stride = frame.stride as usize;
        let expected = stride.saturating_mul(frame.height as usize);
        anyhow::ensure!(frame.data.len() >= expected, "short capture frame");
        anyhow::ensure!(
            frame.width == self.input_width && frame.height == self.input_height,
            "frame size changed; recreate encoder"
        );

        self.scaler.convert_capture(
            &frame.data,
            stride,
            frame.format,
            &mut self.yuv,
            &mut self.scratch_bgra,
        )?;
        let captured_ms = crate::telemetry::unix_millis()
            .saturating_sub(frame.captured_at.elapsed().as_millis() as u64);
        self.encode_current_yuv(captured_ms, force_idr)
    }

    fn encode_current_yuv(&mut self, captured_ms: u64, force_idr: bool) -> Result<Vec<AccessUnit>> {
        self.yuv.set_pts(Some(self.next_pts));
        self.force_pending |= force_idr;
        self.yuv.set_kind(if self.force_pending {
            PictureType::I
        } else {
            PictureType::None
        });
        self.next_pts += 1;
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
                            captured_ms,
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

impl Encoder for FfmpegEncoder {
    fn encode(&mut self, input: &RawFrame, force_idr: bool) -> Result<Vec<AccessUnit>> {
        let expected = input.stride.saturating_mul(input.height as usize);
        anyhow::ensure!(input.bgra.len() >= expected, "short BGRA frame");
        anyhow::ensure!(
            input.width == self.input_width && input.height == self.input_height,
            "frame size changed; recreate encoder"
        );

        if self.scaler.can_convert_direct() {
            self.scaler.convert_direct_nv12(
                &input.bgra,
                input.stride,
                PixelFormat::Xrgb8888,
                &mut self.yuv,
            )?;
        } else {
            self.scaler
                .convert(&input.bgra, input.stride, &mut self.yuv)?;
        }
        self.encode_current_yuv(input.captured_ms, force_idr)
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

    #[test]
    fn banded_scaler_matches_single_band_nv12_output() {
        ffmpeg::init().unwrap();
        let (w, h) = (640u32, 512u32);
        let stride = w as usize * 4 + 64;
        let mut bgra = vec![0u8; stride * h as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = y * stride + x * 4;
                bgra[off] = ((x * 3 + y * 5) & 0xff) as u8;
                bgra[off + 1] = (((x * 7) ^ (y * 11)) & 0xff) as u8;
                bgra[off + 2] = ((y * 13 + x) & 0xff) as u8;
                bgra[off + 3] = 0xff;
            }
        }

        let mut single = BandedScaler::with_bands(w, h, w, h, 1).unwrap();
        let mut banded = BandedScaler::with_bands(w, h, w, h, 4).unwrap();
        assert_eq!(single.bands.len(), 1);
        assert_eq!(banded.bands.len(), 4);

        let mut yuv_single = frame::Video::new(Pixel::NV12, w, h);
        let mut yuv_banded = frame::Video::new(Pixel::NV12, w, h);
        single.convert(&bgra, stride, &mut yuv_single).unwrap();
        banded.convert(&bgra, stride, &mut yuv_banded).unwrap();

        let mut padded_bgra = bgra.clone();
        padded_bgra.resize(bgra.len() + INPUT_PADDING_BYTES, 0);
        let mut yuv_padded = frame::Video::new(Pixel::NV12, w, h);
        banded
            .convert(&padded_bgra, stride, &mut yuv_padded)
            .unwrap();
        assert_eq!(yuv_banded.data(0), yuv_padded.data(0));
        assert_eq!(yuv_banded.data(1), yuv_padded.data(1));

        let y_s0 = yuv_single.stride(0);
        let y_s1 = yuv_banded.stride(0);
        for row in 0..h as usize {
            assert_eq!(
                &yuv_single.data(0)[row * y_s0..row * y_s0 + w as usize],
                &yuv_banded.data(0)[row * y_s1..row * y_s1 + w as usize],
                "Y mismatch at row {row}"
            );
        }
        let uv_s0 = yuv_single.stride(1);
        let uv_s1 = yuv_banded.stride(1);
        for row in 0..(h as usize / 2) {
            assert_eq!(
                &yuv_single.data(1)[row * uv_s0..row * uv_s0 + w as usize],
                &yuv_banded.data(1)[row * uv_s1..row * uv_s1 + w as usize],
                "UV mismatch at chroma row {row}"
            );
        }
    }

    #[test]
    fn direct_bt601_converter_matches_xrgb_and_xbgr_with_padded_stride() {
        ffmpeg::init().unwrap();
        let (w, h) = (320u32, 320u32);
        let stride = w as usize * 4 + 32;
        let mut xrgb = vec![0xeeu8; stride * h as usize];
        let mut xbgr = vec![0xeeu8; stride * h as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let r = ((x * 5 + y * 3) & 0xff) as u8;
                let g = (((x * 7) ^ (y * 11)) & 0xff) as u8;
                let b = ((y * 13 + x) & 0xff) as u8;
                let off = y * stride + x * 4;
                xrgb[off..off + 4].copy_from_slice(&[b, g, r, 0xff]);
                xbgr[off..off + 4].copy_from_slice(&[r, g, b, 0xff]);
            }
        }

        let mut scaler = BandedScaler::with_bands(w, h, w, h, 4).unwrap();
        let mut yuv_xrgb = frame::Video::new(Pixel::NV12, w, h);
        let mut yuv_xbgr = frame::Video::new(Pixel::NV12, w, h);
        let mut scratch = Vec::new();
        scaler
            .convert_capture(
                &xrgb,
                stride,
                PixelFormat::Xrgb8888,
                &mut yuv_xrgb,
                &mut scratch,
            )
            .unwrap();
        scaler
            .convert_capture(
                &xbgr,
                stride,
                PixelFormat::Xbgr8888,
                &mut yuv_xbgr,
                &mut scratch,
            )
            .unwrap();
        assert!(
            scratch.is_empty(),
            "1:1 direct path must not allocate BGRA scratch"
        );

        let y_s = yuv_xrgb.stride(0);
        for row in 0..h as usize {
            assert_eq!(
                &yuv_xrgb.data(0)[row * y_s..row * y_s + w as usize],
                &yuv_xbgr.data(0)[row * y_s..row * y_s + w as usize],
                "Y mismatch at row {row}"
            );
        }
        let uv_s = yuv_xrgb.stride(1);
        for row in 0..(h as usize / 2) {
            assert_eq!(
                &yuv_xrgb.data(1)[row * uv_s..row * uv_s + w as usize],
                &yuv_xbgr.data(1)[row * uv_s..row * uv_s + w as usize],
                "UV mismatch at chroma row {row}"
            );
        }

        // Verify exact BT.601 studio-swing bounds on pure black/white.
        let mut solid = BandedScaler::with_bands(4, 4, 4, 4, 1).unwrap();
        let mut yuv = frame::Video::new(Pixel::NV12, 4, 4);
        let black = vec![0u8; 4 * 4 * 4];
        solid
            .convert_capture(&black, 16, PixelFormat::Xrgb8888, &mut yuv, &mut scratch)
            .unwrap();
        assert_eq!(yuv.data(0)[0], 16);
        assert_eq!(yuv.data(1)[0], 128);
        assert_eq!(yuv.data(1)[1], 128);

        let white = vec![255u8; 4 * 4 * 4];
        solid
            .convert_capture(&white, 16, PixelFormat::Xrgb8888, &mut yuv, &mut scratch)
            .unwrap();
        assert_eq!(yuv.data(0)[0], 235);
        assert_eq!(yuv.data(1)[0], 128);
        assert_eq!(yuv.data(1)[1], 128);
    }

    #[test]
    fn encode_capture_handles_xrgb_and_xbgr_frames_directly() {
        let mut encoder = FfmpegEncoder::new(EncoderBackend::X264, 256, 256, 60, 2_000_000)
            .expect("libx264 is a runtime dependency");
        for (seq, format) in [PixelFormat::Xrgb8888, PixelFormat::Xbgr8888]
            .into_iter()
            .enumerate()
        {
            let stride = 256 * 4 + 32;
            let frame = crate::capture::RawFrame {
                width: 256,
                height: 256,
                stride: stride as u32,
                format,
                transform: crate::compositor::Transform::Normal,
                data: vec![0x40; stride * 256],
                captured_at: std::time::Instant::now(),
                sequence: seq as u64 + 1,
            };
            let units = encoder.encode_capture(&frame, seq == 0).unwrap();
            assert!(!units.is_empty());
            if seq == 0 {
                assert!(units.iter().any(|u| u.keyframe));
            }
        }
    }

    #[test]
    fn banded_scaler_handles_vertical_rescaling() {
        ffmpeg::init().unwrap();
        for (src_w, src_h, dst_w, dst_h) in [(640u32, 480u32, 320u32, 240u32), (320, 240, 640, 480)]
        {
            let stride = src_w as usize * 4;
            let unpadded = vec![0x7f; stride * src_h as usize];
            let mut padded = unpadded.clone();
            padded.resize(unpadded.len() + INPUT_PADDING_BYTES, 0);

            let mut scaler = BandedScaler::new(src_w, src_h, dst_w, dst_h).unwrap();
            assert_eq!(scaler.bands.len(), 1);
            let mut yuv = frame::Video::new(Pixel::NV12, dst_w, dst_h);
            scaler.convert(&unpadded, stride, &mut yuv).unwrap();
            scaler.convert(&padded, stride, &mut yuv).unwrap();
        }
    }
}
