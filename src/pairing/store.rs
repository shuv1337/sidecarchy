use std::fs::File;
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use nix::errno::Errno;
use nix::fcntl::{OFlag, openat};
use nix::sys::stat::{Mode, fstat};
use serde::{Deserialize, Serialize};

use crate::transport::mtls::{
    DeviceIdentity, ensure_owner_dir_nofollow, write_file_atomic_nofollow,
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Receiver {
    pub id: String,
    pub name: String,
    pub spki_sha256: String,
    pub port: u16,
    pub last_addresses: Vec<IpAddr>,
    pub manual_host: Option<String>,
    pub paired_at: u64,
}

#[derive(Serialize, Deserialize)]
pub struct Records {
    pub schema: u32,
    pub sender_id: String,
    pub receivers: Vec<Receiver>,
}

impl Records {
    pub fn find(&self, id: &str) -> Option<&Receiver> {
        self.receivers.iter().find(|r| r.id == id)
    }
    pub fn check_pin(&self, receiver: &Receiver) -> Result<()> {
        ensure!(
            self.find(&receiver.id)
                .is_none_or(|old| old.spki_sha256 == receiver.spki_sha256),
            "id_pin_conflict"
        );
        Ok(())
    }
}

pub struct Store {
    dir: OwnedFd,
    pub identity: DeviceIdentity,
}

fn private_file(dir: &OwnedFd, name: &str, flags: OFlag) -> Result<File> {
    let fd = openat(
        dir,
        name,
        flags | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
        Mode::from_bits_truncate(0o600),
    )?;
    let st = fstat(&fd)?;
    // SAFETY: getuid has no preconditions.
    ensure!(
        st.st_mode & libc::S_IFMT == libc::S_IFREG
            && st.st_mode & 0o077 == 0
            && st.st_uid == unsafe { libc::getuid() },
        "insecure {name}"
    );
    Ok(File::from(fd))
}

async fn lock_dir(dir: &OwnedFd) -> Result<File> {
    let file = private_file(dir, "paired.lock", OFlag::O_RDWR | OFlag::O_CREAT)?;
    loop {
        // Nonblocking acquisition keeps expiry, disconnect and cancellation live.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::WouldBlock {
            return Err(error.into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

impl Store {
    pub async fn open(path: Option<&Path>) -> Result<Self> {
        let path = match path {
            Some(path) => path.to_owned(),
            None => dirs::data_dir()
                .context("no XDG data directory")?
                .join("opendisplay-hypr"),
        };
        let path = std::path::absolute(path)?;
        let dir = ensure_owner_dir_nofollow(
            path.parent().context("missing parent")?,
            path.file_name()
                .and_then(|n| n.to_str())
                .context("invalid data directory")?,
        )?;
        let _lock = lock_dir(&dir).await?;
        let identity = DeviceIdentity::load_or_create_secure(&path, "identity", "key.pkcs8")?;
        Ok(Self { dir, identity })
    }

    pub fn read(&self) -> Result<Records> {
        let file = match private_file(&self.dir, "paired.json", OFlag::O_RDONLY) {
            Ok(file) => file,
            Err(e) if e.downcast_ref::<Errno>() == Some(&Errno::ENOENT) => {
                return Ok(Records {
                    schema: 1,
                    sender_id: self.identity.device_id.clone(),
                    receivers: vec![],
                });
            }
            Err(e) => return Err(e),
        };
        ensure!(
            file.metadata()?.len() <= 4 * 1024 * 1024,
            "oversized paired.json"
        );
        let records: Records = serde_json::from_reader(file.take(4 * 1024 * 1024))?;
        ensure!(
            records.schema == 1 && records.sender_id == self.identity.device_id,
            "invalid paired store identity/schema"
        );
        Ok(records)
    }

    pub async fn update(&self, change: impl FnOnce(&mut Records) -> Result<()>) -> Result<()> {
        let _lock = lock_dir(&self.dir).await?;
        let mut records = self.read()?;
        change(&mut records)?;
        let bytes = serde_json::to_vec(&records)?;
        ensure!(bytes.len() <= 4 * 1024 * 1024, "paired store full");
        write_file_atomic_nofollow(&self.dir, "paired.json", &bytes)
    }
}

/// Split a literal IP, socket address or DNS hostname. Never interpret a URI
/// or hand an unvalidated string to a shell.
pub fn host_port(value: &str, default: u16) -> Result<(String, u16)> {
    if let Ok(addr) = value.parse::<SocketAddr>() {
        ensure!(addr.port() > 0, "invalid port");
        return Ok((addr.ip().to_string(), addr.port()));
    }
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Ok((ip.to_string(), default));
    }
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => (host, port.parse::<u16>()?),
        None => (value, default),
    };
    ensure!(
        port > 0
            && host.len() <= 253
            && host.trim_end_matches('.').split('.').all(|s| !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')),
        "invalid host"
    );
    Ok((host.to_owned(), port))
}
