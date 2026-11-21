//! A single-buffer `wl_shm` pool backed by an anonymous memfd.
//!
//! Both capture backends need the same thing: an mmapped chunk of memory the
//! compositor can blit into, wrapped in a `wl_buffer`. Keeping it here means
//! the protocol-specific files only deal with protocol.
//!
//! One buffer is deliberate. Both backends request the next frame only after
//! the current one has been copied out into a [`crate::capture::RawFrame`], so
//! there is never a second capture in flight to race with, and a second 22 MB
//! mapping at 2732x2048 would buy nothing. If a future DMA-BUF path overlaps
//! captures, that is the point to add a ring.

use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;

use anyhow::{Context, Result, bail};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_shm::WlShm, wl_shm_pool::WlShmPool};
use wayland_client::{Dispatch, QueueHandle, protocol::wl_shm};

/// An mmapped memfd exposed to the compositor as one `wl_buffer`.
pub struct ShmBuffer {
    /// Kept alive for the lifetime of the pool; the compositor holds its own dup.
    _fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
    pool: WlShmPool,
    buffer: WlBuffer,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: wl_shm::Format,
}

// The mapping is owned exclusively by this struct and only read/written through
// `&self`/`&mut self`, so it is safe to move between threads.
unsafe impl Send for ShmBuffer {}

impl ShmBuffer {
    /// Allocate a buffer of `width x height` in `format` and register it.
    pub fn new<D>(
        shm: &WlShm,
        qh: &QueueHandle<D>,
        width: u32,
        height: u32,
        stride: u32,
        format: wl_shm::Format,
    ) -> Result<Self>
    where
        D: Dispatch<WlShmPool, ()> + Dispatch<WlBuffer, ()> + 'static,
    {
        if width == 0 || height == 0 {
            bail!("refusing to allocate a {width}x{height} capture buffer");
        }
        let len = (stride as usize)
            .checked_mul(height as usize)
            .context("capture buffer size overflow")?;

        let fd = memfd(len)?;
        // SAFETY: `fd` is a fresh memfd sized to exactly `len` bytes.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_fd().as_raw_fd_compat(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            bail!(
                "mmap of a {len}-byte capture buffer failed: {}",
                std::io::Error::last_os_error()
            );
        }
        let ptr = NonNull::new(ptr.cast::<u8>()).expect("mmap returned null without MAP_FAILED");

        let pool = shm.create_pool(fd.as_fd(), len as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format,
            qh,
            (),
        );

        Ok(Self {
            _fd: fd,
            ptr,
            len,
            pool,
            buffer,
            width,
            height,
            stride,
            format,
        })
    }

    /// The protocol object to attach.
    pub fn wl_buffer(&self) -> &WlBuffer {
        &self.buffer
    }

    /// Read-only view of the mapped pixels.
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: the mapping is `len` bytes and lives as long as `self`.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    /// Size in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// True when this buffer already matches the requested geometry, so it can
    /// be reused across frames instead of reallocated.
    pub fn matches(&self, width: u32, height: u32, stride: u32, format: wl_shm::Format) -> bool {
        self.width == width
            && self.height == height
            && self.stride == stride
            && self.format == format
    }
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
        // SAFETY: `ptr`/`len` came from a successful `mmap` and are unmapped once.
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// Small shim so the `AsFd`-to-raw conversion reads the same everywhere.
trait AsRawFdCompat {
    fn as_raw_fd_compat(&self) -> libc::c_int;
}

impl AsRawFdCompat for BorrowedFd<'_> {
    fn as_raw_fd_compat(&self) -> libc::c_int {
        use std::os::fd::AsRawFd;
        self.as_raw_fd()
    }
}

/// Create a sealed-size anonymous file for the pool.
fn memfd(len: usize) -> Result<OwnedFd> {
    use std::os::fd::FromRawFd;

    let name = c"opendisplay-hypr-capture";
    // SAFETY: `name` is a valid NUL-terminated C string.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        bail!("memfd_create failed: {}", std::io::Error::last_os_error());
    }
    // SAFETY: `fd` is a fresh owned descriptor.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };

    // SAFETY: `fd` is a valid memfd and `len` fits in off_t on every target we
    // build for.
    let rc = unsafe {
        use std::os::fd::AsRawFd;
        libc::ftruncate(fd.as_raw_fd(), len as libc::off_t)
    };
    if rc != 0 {
        bail!(
            "ftruncate({len}) on the capture memfd failed: {}",
            std::io::Error::last_os_error()
        );
    }
    Ok(fd)
}

/// Bytes per pixel for the shm formats we accept.
pub fn bytes_per_pixel(format: wl_shm::Format) -> Option<u32> {
    match format {
        wl_shm::Format::Xrgb8888
        | wl_shm::Format::Argb8888
        | wl_shm::Format::Xbgr8888
        | wl_shm::Format::Abgr8888
        | wl_shm::Format::Rgbx8888
        | wl_shm::Format::Rgba8888
        | wl_shm::Format::Bgrx8888
        | wl_shm::Format::Bgra8888 => Some(4),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memfd_is_sized_exactly() {
        use std::os::fd::AsRawFd;
        let fd = memfd(4096).unwrap();
        // SAFETY: zeroed stat is a valid initial value for fstat.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::fstat(fd.as_raw_fd(), &mut st) };
        assert_eq!(rc, 0);
        assert_eq!(st.st_size, 4096);
    }

    #[test]
    fn known_formats_are_four_bytes() {
        assert_eq!(bytes_per_pixel(wl_shm::Format::Xrgb8888), Some(4));
        assert_eq!(bytes_per_pixel(wl_shm::Format::Argb8888), Some(4));
        assert_eq!(bytes_per_pixel(wl_shm::Format::Rgb565), None);
    }
}
