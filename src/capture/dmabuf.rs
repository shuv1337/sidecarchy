//! Linear DMA-BUF capture buffers backed by `/dev/udmabuf`.
//!
//! With `wl_shm`, the compositor must read the rendered output back from the
//! GPU on its main thread (`glReadPixels`), which stalls Hyprland for ~48 ms
//! per 2732×2048 frame on Apple Silicon. Handing the compositor a linear
//! DMA-BUF lets it render straight into cached pages owned by a sealed memfd
//! via `/dev/udmabuf`, avoiding the compositor readback stall and needing no
//! `libgbm` link dependency.
//!
//! Callers fall back to [`super::shm::ShmBuffer`] whenever `/dev/udmabuf` is
//! unavailable or the compositor rejects the buffer.

use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::ptr::NonNull;

use anyhow::{Context, Result, bail, ensure};
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::{Dispatch, QueueHandle};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
};

use super::PixelFormat;

pub const DRM_FORMAT_XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
pub const DRM_FORMAT_ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
pub const DRM_FORMAT_XBGR8888: u32 = u32::from_le_bytes(*b"XB24");
pub const DRM_FORMAT_ABGR8888: u32 = u32::from_le_bytes(*b"AB24");
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;

// Linux `<linux/dma-buf.h>` `_IOW('b', 0, struct dma_buf_sync)`
const DMA_BUF_IOCTL_SYNC: u64 = 0x4008_6200;
const DMA_BUF_SYNC_READ: u64 = 1 << 0;
const DMA_BUF_SYNC_END: u64 = 1 << 2;

// Linux `<linux/udmabuf.h>` `_IOW('u', 0x42, struct udmabuf_create)`
const UDMABUF_CREATE: u64 = 0x4018_7542;

/// Minimum buffer size before fanning the memcpy out across worker threads.
const PARALLEL_COPY_THRESHOLD: usize = 1024 * 1024;
const MAX_COPY_THREADS: usize = 4;

#[repr(C)]
struct UdmabufCreate {
    memfd: u32,
    flags: u32,
    offset: u64,
    size: u64,
}

/// Map a DRM fourcc format code to our [`PixelFormat`].
pub fn pixel_format_from_drm(fourcc: u32) -> Option<PixelFormat> {
    match fourcc {
        DRM_FORMAT_XRGB8888 => Some(PixelFormat::Xrgb8888),
        DRM_FORMAT_ARGB8888 => Some(PixelFormat::Argb8888),
        DRM_FORMAT_XBGR8888 => Some(PixelFormat::Xbgr8888),
        DRM_FORMAT_ABGR8888 => Some(PixelFormat::Abgr8888),
        _ => None,
    }
}

/// Map our [`PixelFormat`] to its DRM fourcc format code.
pub fn drm_format_from_pixel(format: PixelFormat) -> u32 {
    match format {
        PixelFormat::Xrgb8888 => DRM_FORMAT_XRGB8888,
        PixelFormat::Argb8888 => DRM_FORMAT_ARGB8888,
        PixelFormat::Xbgr8888 => DRM_FORMAT_XBGR8888,
        PixelFormat::Abgr8888 => DRM_FORMAT_ABGR8888,
    }
}

/// Decode the packed little-endian `u64` modifier array carried by
/// `ext_image_copy_capture_session_v1::dmabuf_format`.
pub fn parse_modifiers(raw: &[u8]) -> Vec<u64> {
    raw.as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| u64::from_le_bytes(*chunk))
        .collect()
}

/// Round `len` up to a multiple of `page_size`.
fn page_align(len: usize, page_size: usize) -> Result<usize> {
    ensure!(page_size > 0, "invalid system page size");
    let rem = len % page_size;
    if rem == 0 {
        Ok(len)
    } else {
        len.checked_add(page_size - rem)
            .context("DMA-BUF page-aligned size overflow")
    }
}

/// Create a DMA-BUF backed by normal pages via `/dev/udmabuf`.
fn create_udmabuf(len: usize) -> Result<(OwnedFd, OwnedFd)> {
    // SAFETY: `sysconf(_SC_PAGESIZE)` has no preconditions.
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    ensure!(page > 0, "sysconf(_SC_PAGESIZE) returned {page}");
    let size = page_align(len, page as usize)?;

    // SAFETY: valid NUL-terminated C string and flags.
    let memfd_raw = unsafe {
        libc::memfd_create(
            c"opendisplay-hypr-dmabuf".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if memfd_raw < 0 {
        bail!(
            "memfd_create for udmabuf failed: {}",
            std::io::Error::last_os_error()
        );
    }
    // SAFETY: `memfd_raw` is a fresh owned descriptor.
    let memfd = unsafe { OwnedFd::from_raw_fd(memfd_raw) };

    let off = libc::off_t::try_from(size).context("udmabuf size exceeds off_t")?;
    // SAFETY: `memfd` is a valid owned memfd.
    if unsafe { libc::ftruncate(memfd.as_raw_fd(), off) } != 0 {
        bail!(
            "ftruncate({size}) for udmabuf failed: {}",
            std::io::Error::last_os_error()
        );
    }
    // `/dev/udmabuf` requires `F_SEAL_SHRINK` on the backing memfd.
    // SAFETY: `memfd` was created with `MFD_ALLOW_SEALING`.
    if unsafe { libc::fcntl(memfd.as_raw_fd(), libc::F_ADD_SEALS, libc::F_SEAL_SHRINK) } != 0 {
        bail!(
            "fcntl(F_SEAL_SHRINK) for udmabuf failed: {}",
            std::io::Error::last_os_error()
        );
    }

    let device = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/udmabuf")
        .context("opening /dev/udmabuf")?;
    let request = UdmabufCreate {
        memfd: u32::try_from(memfd.as_raw_fd()).context("memfd descriptor out of u32 range")?,
        flags: 0,
        offset: 0,
        size: size as u64,
    };
    // SAFETY: `device` is an open `/dev/udmabuf` fd and `request` matches `struct udmabuf_create`.
    let dmabuf_raw = unsafe {
        libc::ioctl(
            device.as_raw_fd(),
            UDMABUF_CREATE as libc::Ioctl,
            &request as *const UdmabufCreate,
        )
    };
    if dmabuf_raw < 0 {
        bail!("UDMABUF_CREATE failed: {}", std::io::Error::last_os_error());
    }
    // SAFETY: `dmabuf_raw` is a fresh owned DMA-BUF descriptor returned by the ioctl.
    let dmabuf = unsafe { OwnedFd::from_raw_fd(dmabuf_raw) };
    // Best-effort FD_CLOEXEC so the DMA-BUF fd is never inherited across child execs.
    // SAFETY: `dmabuf` is a valid open descriptor.
    let _ = unsafe { libc::fcntl(dmabuf.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    Ok((dmabuf, memfd))
}

fn dma_buf_sync(fd: &OwnedFd, flags: u64) -> Result<()> {
    // Per Linux `dma-buf.h`, `DMA_BUF_IOCTL_SYNC` may be interrupted by a signal
    // or ask the caller to retry (`EINTR` / `EAGAIN`).
    for _ in 0..16 {
        // SAFETY: `fd` is a valid DMA-BUF descriptor and `flags` matches `struct dma_buf_sync`.
        let rc = unsafe {
            libc::ioctl(
                fd.as_raw_fd(),
                DMA_BUF_IOCTL_SYNC as libc::Ioctl,
                &flags as *const u64,
            )
        };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::EINTR) | Some(libc::EAGAIN)) {
            continue;
        }
        return Err(err).context("DMA_BUF_IOCTL_SYNC failed");
    }
    bail!("DMA_BUF_IOCTL_SYNC repeatedly interrupted")
}

struct ReadSyncGuard<'a> {
    fd: &'a OwnedFd,
}

impl<'a> ReadSyncGuard<'a> {
    fn begin(fd: &'a OwnedFd) -> Result<Self> {
        dma_buf_sync(fd, DMA_BUF_SYNC_READ)?;
        Ok(Self { fd })
    }
}

impl Drop for ReadSyncGuard<'_> {
    fn drop(&mut self) {
        let _ = dma_buf_sync(self.fd, DMA_BUF_SYNC_READ | DMA_BUF_SYNC_END);
    }
}

/// One linear `/dev/udmabuf` capture buffer registered with `zwp_linux_dmabuf_v1`.
pub struct DmabufBuffer {
    dmabuf_fd: OwnedFd,
    /// Keeps the backing memfd pages alive for the lifetime of the mapping.
    _memfd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
    buffer: WlBuffer,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: PixelFormat,
}

// SAFETY: The read-only mapping and descriptors are owned exclusively by this
// struct and only accessed through `&self`/`&mut self`.
unsafe impl Send for DmabufBuffer {}

impl DmabufBuffer {
    /// Allocate a linear `width x height` `/dev/udmabuf` buffer and wrap it as a `wl_buffer`.
    pub fn new<D>(
        dmabuf: &ZwpLinuxDmabufV1,
        qh: &QueueHandle<D>,
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<Self>
    where
        D: Dispatch<ZwpLinuxBufferParamsV1, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
        ensure!(
            width > 0 && height > 0,
            "refusing to allocate a {width}x{height} DMA-BUF capture buffer"
        );
        let stride = width
            .checked_mul(format.bytes_per_pixel())
            .context("DMA-BUF stride overflow")?;
        let len = (stride as usize)
            .checked_mul(height as usize)
            .context("DMA-BUF size overflow")?;
        let wl_w = i32::try_from(width).context("DMA-BUF width exceeds i32")?;
        let wl_h = i32::try_from(height).context("DMA-BUF height exceeds i32")?;
        let drm_format = drm_format_from_pixel(format);

        let (dmabuf_fd, memfd) = create_udmabuf(len)?;

        // SAFETY: mapping `len` bytes from `memfd`, which is at least `len` bytes long.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                memfd.as_raw_fd(),
                0,
            )
        };
        if map == libc::MAP_FAILED {
            bail!(
                "mmap of {len}-byte udmabuf memfd failed: {}",
                std::io::Error::last_os_error()
            );
        }
        let ptr = NonNull::new(map.cast::<u8>()).expect("mmap returned null without MAP_FAILED");

        let params = dmabuf.create_params(qh, ());
        params.add(
            dmabuf_fd.as_fd(),
            0,
            0,
            stride,
            (DRM_FORMAT_MOD_LINEAR >> 32) as u32,
            DRM_FORMAT_MOD_LINEAR as u32,
        );
        let buffer = params.create_immed(
            wl_w,
            wl_h,
            drm_format,
            zwp_linux_buffer_params_v1::Flags::empty(),
            qh,
            (),
        );
        params.destroy();

        Ok(Self {
            dmabuf_fd,
            _memfd: memfd,
            ptr,
            len,
            buffer,
            width,
            height,
            stride,
            format,
        })
    }

    pub fn wl_buffer(&self) -> &WlBuffer {
        &self.buffer
    }

    pub fn matches(&self, width: u32, height: u32, format: PixelFormat) -> bool {
        self.width == width && self.height == height && self.format == format
    }

    /// Synchronise for CPU read and copy the frame into an owned `Vec<u8>`.
    pub fn copy_to_vec(&self) -> Result<Vec<u8>> {
        let _guard = ReadSyncGuard::begin(&self.dmabuf_fd)?;
        // SAFETY: `self.ptr` points to a valid read-only mapping of `self.len` bytes
        // for the lifetime of `&self`, synchronised by `_guard`.
        let src = unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) };

        let mut dst = vec![0u8; self.len];
        if self.len < PARALLEL_COPY_THRESHOLD {
            dst.copy_from_slice(src);
            return Ok(dst);
        }

        let threads = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .unwrap_or(1)
            .clamp(1, MAX_COPY_THREADS);
        if threads <= 1 {
            dst.copy_from_slice(src);
            return Ok(dst);
        }

        let chunk = self.len.div_ceil(threads);
        std::thread::scope(|scope| {
            for (from, to) in src.chunks(chunk).zip(dst.chunks_mut(chunk)) {
                scope.spawn(move || to.copy_from_slice(from));
            }
        });
        Ok(dst)
    }
}

impl Drop for DmabufBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        // SAFETY: `ptr`/`len` came from a successful `mmap` and are unmapped once.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drm_fourcc_round_trips_supported_formats() {
        for fmt in [
            PixelFormat::Xrgb8888,
            PixelFormat::Argb8888,
            PixelFormat::Xbgr8888,
            PixelFormat::Abgr8888,
        ] {
            let fourcc = drm_format_from_pixel(fmt);
            assert_eq!(pixel_format_from_drm(fourcc), Some(fmt));
        }
        assert_eq!(pixel_format_from_drm(u32::from_le_bytes(*b"RG16")), None);
    }

    #[test]
    fn parses_little_endian_modifier_arrays() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&DRM_FORMAT_MOD_LINEAR.to_le_bytes());
        raw.extend_from_slice(&0x0100_0000_0000_0001u64.to_le_bytes());
        raw.extend_from_slice(&[0xaa, 0xbb]); // truncated tail ignored
        assert_eq!(
            parse_modifiers(&raw),
            vec![DRM_FORMAT_MOD_LINEAR, 0x0100_0000_0000_0001]
        );
    }

    #[test]
    fn page_alignment_rounds_up_without_overshooting_exact_multiples() {
        assert_eq!(page_align(4096, 4096).unwrap(), 4096);
        assert_eq!(page_align(4097, 4096).unwrap(), 8192);
        assert_eq!(page_align(2732 * 2048 * 4, 16384).unwrap(), 22_380_544);
    }
}
