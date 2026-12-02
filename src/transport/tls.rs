//! Explicit, mutually authenticated Wi-Fi. The OpenDisplay framing starts
//! only inside a TLS 1.3 session using the protocol-specific ALPN.
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, ensure};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, pem::PemObject};
use rustls::{
    ClientConfig, RootCertStore, SignatureScheme, client::ResolvesClientCert, sign::CertifiedKey,
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsConnector, client::TlsStream};

use super::{DIAL_TIMEOUT, dial_host};

pub const ALPN: &[u8] = b"opendisplay/3";
const MAX_KEY_BYTES: u64 = 64 * 1024;

pub struct WifiTls {
    host: String,
    server_name: ServerName<'static>,
    port: u16,
    config: ClientConfig,
}

impl WifiTls {
    pub fn load(host: &str, port: u16, ca: &Path, cert: &Path, key: &Path) -> Result<Self> {
        let ca = fs::read(ca).context("read receiver CA PEM")?;
        let cert = fs::read(cert).context("read sender certificate PEM")?;
        let key = read_private_key(key)?;
        Self::from_pem(host, port, &ca, &cert, &key)
    }

    pub fn from_pem(host: &str, port: u16, ca: &[u8], cert: &[u8], key: &[u8]) -> Result<Self> {
        let mut roots = RootCertStore::empty();
        let mut anchor = CertificateDer::pem_slice_iter(ca);
        roots
            .add(
                anchor
                    .next()
                    .context("missing receiver CA certificate")?
                    .context("decode receiver CA certificate")?,
            )
            .context("parse receiver CA certificate")?;
        ensure!(
            anchor.next().is_none(),
            "use exactly one dedicated receiver CA"
        );
        let chain = CertificateDer::pem_slice_iter(cert)
            .collect::<Result<Vec<_>, _>>()
            .context("decode sender certificate chain")?;
        ensure!(!chain.is_empty(), "missing sender certificate");
        let key = PrivateKeyDer::from_pem_slice(key).context("decode sender private key")?;
        let mut config =
            ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])?
                .with_root_certificates(roots)
                .with_client_auth_cert(chain, key)
                .context("invalid sender certificate/private key")?;
        // Require a fresh authenticated handshake on every retry.
        config.resumption = rustls::client::Resumption::disabled();
        config.alpn_protocols = vec![ALPN.to_vec()];
        let server_name =
            ServerName::try_from(host.to_owned()).context("invalid TLS receiver name or IP")?;
        Ok(Self {
            host: host.to_owned(),
            server_name,
            port,
            config,
        })
    }

    pub async fn dial(&self) -> Result<TlsStream<TcpStream>> {
        tokio::time::timeout(DIAL_TIMEOUT, async {
            let stream = dial_host(&self.host, self.port, DIAL_TIMEOUT).await?;
            let mut config = self.config.clone();
            let resolver = Arc::new(RequiredClientAuth {
                inner: config.client_auth_cert_resolver.clone(),
                used: AtomicBool::new(false),
            });
            config.client_auth_cert_resolver = resolver.clone();
            let stream = TlsConnector::from(Arc::new(config))
                .connect(self.server_name.clone(), stream)
                .await
                .context("receiver TLS handshake failed")?;
            ensure!(
                stream.get_ref().1.alpn_protocol() == Some(ALPN),
                "receiver did not negotiate OpenDisplay TLS"
            );
            ensure!(
                resolver.used.load(Ordering::Relaxed),
                "receiver did not request sender authentication"
            );
            Ok(stream)
        })
        .await
        .context("receiver TLS connection timed out")?
    }
}

#[derive(Debug)]
struct RequiredClientAuth {
    inner: Arc<dyn ResolvesClientCert>,
    used: AtomicBool,
}

impl ResolvesClientCert for RequiredClientAuth {
    fn resolve(&self, hints: &[&[u8]], schemes: &[SignatureScheme]) -> Option<Arc<CertifiedKey>> {
        let key = self.inner.resolve(hints, schemes)?;
        key.key.choose_scheme(schemes)?;
        self.used.store(true, Ordering::Relaxed);
        Some(key)
    }

    fn has_certs(&self) -> bool {
        self.inner.has_certs()
    }
}

fn read_private_key(path: &Path) -> Result<Vec<u8>> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("open sender private key")?;
    let meta = file.metadata().context("inspect sender private key")?;
    // SAFETY: geteuid takes no arguments and has no memory side effects.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0,
        "sender private key must be a regular owner-only file owned by the current user (chmod 600)"
    );
    let mut bytes = Vec::new();
    file.take(MAX_KEY_BYTES + 1)
        .read_to_end(&mut bytes)
        .context("read sender private key")?;
    ensure!(
        bytes.len() as u64 <= MAX_KEY_BYTES,
        "sender private key PEM is too large"
    );
    Ok(bytes)
}
