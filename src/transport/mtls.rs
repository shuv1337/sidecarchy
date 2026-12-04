//! Phase 0 mutually authenticated TLS 1.3 transport primitives.
//!
//! Enforces pinned 91-byte P-256 DER `SubjectPublicKeyInfo` (`SPKI`)
//! authentication with TLS 1.3 only, `ECDSA_NISTP256_SHA256` only, disabled SNI,
//! disabled session resumption/0-RTT, mandatory negotiated ALPN on both sides,
//! exact self-signed leaf chains, and a custom `ResolvesClientCert` tracker
//! confirming the peer requested client auth.

use std::fmt;
use std::fs::File;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use nix::errno::Errno;
use nix::fcntl::{OFlag, open, openat, renameat};
use nix::sys::stat::{Mode, fstat, mkdirat};
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair, KeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{ResolvesClientCert, Resumption};
use rustls::crypto::{CryptoProvider, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::sign::CertifiedKey;
use rustls::{
    ClientConfig, DigitallySignedStruct, DistinguishedName, Error as TlsError, PeerIncompatible,
    ServerConfig, SignatureScheme,
};
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use tokio_rustls::{
    TlsAcceptor, TlsConnector, client::TlsStream as ClientTlsStream,
    server::TlsStream as ServerTlsStream,
};
use x509_parser::prelude::{FromDer, X509Certificate};

use super::DIAL_TIMEOUT;

/// Mandatory streaming ALPN (WIRE-PROTOCOL.md §5.3).
pub const ALPN_STREAMING: &[u8] = b"sidecarchy-od/3";
/// Mandatory pairing ALPN (WIRE-PROTOCOL.md §5.3 / §6).
pub const ALPN_PAIRING: &[u8] = b"sidecarchy-pair/1";

/// Fixed 26-byte ASN.1 DER prefix for an uncompressed NIST P-256 `SubjectPublicKeyInfo`.
pub const SPKI_P256_PREFIX: [u8; 26] = [
    0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
];

/// Exact byte length of a DER-encoded uncompressed P-256 `SubjectPublicKeyInfo`.
pub const SPKI_P256_LEN: usize = 91;

/// Domain prefix for deterministic device ID derivation (`WIRE-PROTOCOL.md` §5.1).
pub const ID_DOMAIN: &[u8] = b"sidecarchy-id-v1";

/// Domain prefix for ephemeral pairing discovery tags (`WIRE-PROTOCOL.md` §6.2).
pub const PAIR_TAG_DOMAIN: &[u8] = b"sidecarchy-pair-tag-v1";

const MAX_KEY_BYTES: u64 = 64 * 1024;

/// 32-byte `SHA-256(DER(SPKI))` pin for a P-256 device identity.
#[derive(Clone, Copy)]
pub struct SpkiPin([u8; 32]);

impl SpkiPin {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn from_b64url(encoded: &str) -> Result<Self> {
        let decoded = URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .context("decode base64url SPKI pin")?;
        let arr: [u8; 32] = decoded
            .try_into()
            .map_err(|_| anyhow!("SPKI pin must be exactly 32 bytes"))?;
        Ok(Self(arr))
    }

    pub fn to_b64url(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    pub fn to_hex(&self) -> String {
        hex_lower(&self.0)
    }

    /// 8-char uppercase fingerprint formatted `XXXX-XXXX` for visual cross-check.
    pub fn short_fp(&self) -> String {
        let h = hex_upper(&self.0[..4]);
        format!("{}-{}", &h[..4], &h[4..8])
    }

    pub fn ct_eq(&self, other: &Self) -> bool {
        bool::from(self.0.ct_eq(&other.0))
    }
}

impl PartialEq for SpkiPin {
    fn eq(&self, other: &Self) -> bool {
        self.ct_eq(other)
    }
}

impl Eq for SpkiPin {}

impl fmt::Debug for SpkiPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpkiPin({})", self.short_fp())
    }
}

impl fmt::Display for SpkiPin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_b64url())
    }
}

/// Extract the exact 91-byte P-256 DER `SubjectPublicKeyInfo` from an X.509 DER certificate.
pub fn extract_p256_spki_der(cert_der: &[u8]) -> Result<[u8; SPKI_P256_LEN]> {
    let (rem, cert) = X509Certificate::from_der(cert_der)
        .map_err(|e| anyhow!("invalid X.509 DER certificate: {e}"))?;
    ensure!(rem.is_empty(), "trailing bytes after X.509 DER certificate");
    let raw = cert.tbs_certificate.subject_pki.raw;
    ensure!(
        raw.len() == SPKI_P256_LEN,
        "expected {SPKI_P256_LEN}-byte P-256 SPKI, got {} bytes",
        raw.len()
    );
    ensure!(
        raw[..SPKI_P256_PREFIX.len()] == SPKI_P256_PREFIX && raw[SPKI_P256_PREFIX.len()] == 0x04,
        "certificate public key is not an uncompressed NIST P-256 point"
    );
    let mut out = [0u8; SPKI_P256_LEN];
    out.copy_from_slice(raw);
    Ok(out)
}

/// Compute `SHA-256(spki_der)` for a 91-byte P-256 DER SPKI.
pub fn spki_sha256(spki_der: &[u8; SPKI_P256_LEN]) -> SpkiPin {
    let d = digest(&SHA256, spki_der);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    SpkiPin(out)
}

/// Derive deterministic lowercase UUID from a 91-byte P-256 DER SPKI (`WIRE-PROTOCOL.md` §5.1).
pub fn derive_id(spki_der: &[u8; SPKI_P256_LEN]) -> String {
    let mut input = Vec::with_capacity(ID_DOMAIN.len() + SPKI_P256_LEN);
    input.extend_from_slice(ID_DOMAIN);
    input.extend_from_slice(spki_der);
    let d = digest(&SHA256, &input);
    let mut b = [0u8; 16];
    b.copy_from_slice(&d.as_ref()[..16]);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format_uuid(&b)
}

pub(crate) fn format_uuid(bytes: &[u8; 16]) -> String {
    let h = hex_lower(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Compute 16-char lowercase hex Bonjour discovery tag for raw 16-byte pairing token (`WIRE-PROTOCOL.md` §6.2).
pub fn pair_tag(tok_bytes: &[u8; 16]) -> String {
    let mut hash = ring::digest::Context::new(&SHA256);
    hash.update(PAIR_TAG_DOMAIN);
    hash.update(tok_bytes);
    let d = hash.finish();
    hex_lower(&d.as_ref()[..8])
}

/// Self-signed P-256 device identity conforming to `WIRE-PROTOCOL.md` §5.2.
#[derive(Clone)]
pub struct DeviceIdentity {
    pub cert_der: Vec<u8>,
    pub pkcs8_der: Vec<u8>,
    pub spki_der: [u8; SPKI_P256_LEN],
    pub pin: SpkiPin,
    pub device_id: String,
}

impl DeviceIdentity {
    /// Generate a fresh P-256 keypair and self-signed RFC 5280 X.509 v3 DER certificate.
    pub fn generate() -> Result<Self> {
        let rng = SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
            .map_err(|_| anyhow!("generate P-256 PKCS#8 keypair"))?;
        Self::from_pkcs8_der(pkcs8.as_ref())
    }

    /// Build a self-signed X.509 v3 DER certificate for an existing P-256 PKCS#8 key.
    pub fn from_pkcs8_der(pkcs8_der: &[u8]) -> Result<Self> {
        let rng = SystemRandom::new();
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8_der, &rng)
            .map_err(|e| anyhow!("load P-256 PKCS#8 key: {e}"))?;
        let spki_der = spki_from_keypair(&key_pair)?;
        let pin = spki_sha256(&spki_der);
        let device_id = derive_id(&spki_der);

        let mut serial = [0u8; 16];
        rng.fill(&mut serial)
            .map_err(|_| anyhow!("generate random X.509 serial"))?;
        serial[0] &= 0x7f;
        if serial[0] == 0 {
            serial[0] = 0x01;
        }

        let cert_der = build_self_signed_p256_x509_v3(&key_pair, &spki_der, &device_id, &serial)?;
        let parsed_spki = extract_p256_spki_der(&cert_der)?;
        ensure!(parsed_spki == spki_der, "self-signed cert SPKI mismatch");

        Ok(Self {
            cert_der,
            pkcs8_der: pkcs8_der.to_vec(),
            spki_der,
            pin,
            device_id,
        })
    }

    /// Construct from a DER certificate and PKCS#8 DER key, verifying the private key matches the certificate SPKI.
    pub fn from_cert_and_pkcs8_der(cert_der: Vec<u8>, pkcs8_der: Vec<u8>) -> Result<Self> {
        let spki_der = extract_p256_spki_der(&cert_der)?;
        let rng = SystemRandom::new();
        let key_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8_der, &rng)
            .map_err(|e| anyhow!("load P-256 PKCS#8 key: {e}"))?;
        let key_spki = spki_from_keypair(&key_pair)?;
        ensure!(
            key_spki == spki_der,
            "private key public point does not match certificate SPKI"
        );
        let pin = spki_sha256(&spki_der);
        let device_id = derive_id(&spki_der);
        Ok(Self {
            cert_der,
            pkcs8_der,
            spki_der,
            pin,
            device_id,
        })
    }

    /// Load or atomically create a persistent identity key (`key.pkcs8`) inside `parent/subdir`.
    ///
    /// Enforces directory-relative `O_NOFOLLOW | O_CLOEXEC`, owner UID match, mode `0700` on
    /// `subdir`, mode `0600` regular file on `key.pkcs8`, and atomic temp-file + `fsync` +
    /// `renameat` + directory `fsync` writes (spec §2.4 / `src/control.rs` pattern).
    pub fn load_or_create_secure(parent: &Path, subdir: &str, key_name: &str) -> Result<Self> {
        let dir_fd = ensure_owner_dir_nofollow(parent, subdir)?;
        match openat(
            &dir_fd,
            key_name,
            OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC | OFlag::O_NONBLOCK,
            Mode::empty(),
        ) {
            Ok(fd) => {
                let st = fstat(&fd).with_context(|| format!("fstat {key_name}"))?;
                let uid = current_uid();
                ensure!(
                    (st.st_mode & libc::S_IFMT) == libc::S_IFREG
                        && st.st_uid == uid
                        && (st.st_mode & 0o077) == 0,
                    "{key_name} must be a regular owner-only (0600) file owned by uid {uid}"
                );
                let mut bytes = Vec::new();
                // SAFETY: `fd` is a freshly opened owned descriptor transferred to `File`.
                let file = unsafe { File::from_raw_fd(into_raw_fd(fd)) };
                file.take(MAX_KEY_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .with_context(|| format!("read {key_name}"))?;
                ensure!(
                    bytes.len() as u64 <= MAX_KEY_BYTES,
                    "{key_name} exceeds maximum allowed key size"
                );
                Self::from_pkcs8_der(&bytes)
            }
            Err(Errno::ENOENT) => {
                let id = Self::generate()?;
                write_file_atomic_nofollow(&dir_fd, key_name, &id.pkcs8_der)?;
                Ok(id)
            }
            Err(Errno::ELOOP) => {
                anyhow::bail!("{key_name} must not be a symlink");
            }
            Err(err) => Err(err).with_context(|| format!("open {key_name}")),
        }
    }

    pub fn certified_key(&self) -> Result<Arc<CertifiedKey>> {
        let provider = ring_provider();
        let signing_key = provider
            .key_provider
            .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
                self.pkcs8_der.clone(),
            )))
            .map_err(|e| anyhow!("load rustls signing key: {e}"))?;
        Ok(Arc::new(CertifiedKey::new(
            vec![CertificateDer::from(self.cert_der.clone())],
            signing_key,
        )))
    }
}

fn spki_from_keypair(key_pair: &EcdsaKeyPair) -> Result<[u8; SPKI_P256_LEN]> {
    let pub_bytes = key_pair.public_key().as_ref();
    ensure!(
        pub_bytes.len() == 65 && pub_bytes[0] == 0x04,
        "expected 65-byte uncompressed P-256 public key"
    );
    let mut spki_der = [0u8; SPKI_P256_LEN];
    spki_der[..SPKI_P256_PREFIX.len()].copy_from_slice(&SPKI_P256_PREFIX);
    spki_der[SPKI_P256_PREFIX.len()..].copy_from_slice(pub_bytes);
    Ok(spki_der)
}

fn current_uid() -> libc::uid_t {
    // SAFETY: `getuid` takes no arguments and has no memory side effects.
    unsafe { libc::getuid() }
}

fn into_raw_fd(fd: OwnedFd) -> std::os::fd::RawFd {
    use std::os::fd::IntoRawFd;
    fd.into_raw_fd()
}

pub(crate) fn ensure_owner_dir_nofollow(parent: &Path, subdir: &str) -> Result<OwnedFd> {
    std::fs::create_dir_all(parent)
        .with_context(|| format!("create parent dir {}", parent.display()))?;
    let parent_fd = open(
        parent,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .with_context(|| format!("open parent dir {}", parent.display()))?;
    match mkdirat(&parent_fd, subdir, Mode::from_bits_truncate(0o700)) {
        Ok(()) => nix::unistd::fsync(&parent_fd)?,
        Err(Errno::EEXIST) => {}
        Err(err) => return Err(err).with_context(|| format!("mkdirat {subdir}")),
    }
    let dir_fd = openat(
        &parent_fd,
        subdir,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| match err {
        Errno::ELOOP => anyhow!("{subdir} must not be a symlink"),
        other => anyhow!("openat {subdir}: {other}"),
    })?;
    let st = fstat(&dir_fd).with_context(|| format!("fstat {subdir}"))?;
    let uid = current_uid();
    ensure!(
        (st.st_mode & libc::S_IFMT) == libc::S_IFDIR
            && st.st_uid == uid
            && (st.st_mode & 0o077) == 0,
        "{subdir} must be an owner-only (0700) directory owned by uid {uid}"
    );
    Ok(dir_fd)
}

pub(crate) fn write_file_atomic_nofollow(
    dir_fd: &OwnedFd,
    file_name: &str,
    data: &[u8],
) -> Result<()> {
    let mut suffix = [0u8; 8];
    SystemRandom::new()
        .fill(&mut suffix)
        .map_err(|_| anyhow!("random temp suffix"))?;
    let tmp_name = format!(".{file_name}.{}.tmp", hex_lower(&suffix));
    let fd = openat(
        dir_fd,
        tmp_name.as_str(),
        OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC,
        Mode::from_bits_truncate(0o600),
    )
    .with_context(|| format!("create temp key file {tmp_name}"))?;
    // SAFETY: `fd` is a freshly opened owned descriptor transferred to `File`.
    let mut file = unsafe { File::from_raw_fd(into_raw_fd(fd)) };
    let write_res = (|| -> Result<()> {
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = nix::unistd::unlinkat(
            dir_fd,
            tmp_name.as_str(),
            nix::unistd::UnlinkatFlags::NoRemoveDir,
        );
        return Err(err);
    }
    drop(file);

    if let Err(err) = renameat(dir_fd, tmp_name.as_str(), dir_fd, file_name) {
        let _ = nix::unistd::unlinkat(
            dir_fd,
            tmp_name.as_str(),
            nix::unistd::UnlinkatFlags::NoRemoveDir,
        );
        return Err(err).with_context(|| format!("renameat {tmp_name} -> {file_name}"));
    }
    // fsync directory for rename durability.
    // SAFETY: `fsync` on a valid open directory fd is safe.
    if unsafe { libc::fsync(dir_fd.as_raw_fd()) } != 0 {
        return Err(std::io::Error::last_os_error()).context("fsync identity directory");
    }
    Ok(())
}

/// Custom `ServerCertVerifier`: exact leaf 91-byte P-256 SPKI + TLS 1.3 `ECDSA_NISTP256_SHA256` only.
#[derive(Debug)]
pub struct PinnedSpkiServerVerifier {
    expected_pin: SpkiPin,
    provider: Arc<CryptoProvider>,
}

impl PinnedSpkiServerVerifier {
    pub fn new(expected_pin: SpkiPin) -> Self {
        Self {
            expected_pin,
            provider: ring_provider(),
        }
    }
}

impl ServerCertVerifier for PinnedSpkiServerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, TlsError> {
        if !intermediates.is_empty() {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::BadEncoding,
            ));
        }
        let spki = extract_p256_spki_der(end_entity.as_ref())
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        let actual = spki_sha256(&spki);
        if !actual.ct_eq(&self.expected_pin) {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::PeerIncompatible(
            PeerIncompatible::Tls12NotOfferedOrEnabled,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        if dss.scheme != SignatureScheme::ECDSA_NISTP256_SHA256 {
            return Err(TlsError::PeerIncompatible(
                PeerIncompatible::NoSignatureSchemesInCommon,
            ));
        }
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

/// Only installed by `dial_pairing`. The SPKI is extracted from the completed
/// handshake, then authenticated by the QR secret and explicit user approval.
#[derive(Debug)]
struct PairingCertVerifier;

impl ServerCertVerifier for PairingCertVerifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        if !chain.is_empty() || extract_p256_spki_der(leaf.as_ref()).is_err() {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::BadEncoding,
            ));
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::PeerIncompatible(
            PeerIncompatible::Tls12NotOfferedOrEnabled,
        ))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        if dss.scheme != SignatureScheme::ECDSA_NISTP256_SHA256 {
            return Err(TlsError::PeerIncompatible(
                PeerIncompatible::NoSignatureSchemesInCommon,
            ));
        }
        verify_tls13_signature(
            message,
            cert,
            dss,
            &ring_provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

/// Outcome flags recorded by [`TrackingClientCertResolver`] for a single TLS handshake.
#[derive(Debug, Default)]
pub struct ClientAuthState {
    /// True if the server sent a `CertificateRequest` during the handshake.
    pub requested: AtomicBool,
    /// True if `ECDSA_NISTP256_SHA256` was offered and the local key satisfied the request.
    pub satisfied: AtomicBool,
}

/// Custom `ResolvesClientCert` tracking whether the server requested client auth and whether
/// P-256 signing satisfied it. Single-use per connection.
#[derive(Debug)]
pub struct TrackingClientCertResolver {
    key: Arc<CertifiedKey>,
    state: Arc<ClientAuthState>,
}

impl TrackingClientCertResolver {
    pub fn new(key: Arc<CertifiedKey>) -> (Arc<Self>, Arc<ClientAuthState>) {
        let state = Arc::new(ClientAuthState::default());
        let resolver = Arc::new(Self {
            key,
            state: Arc::clone(&state),
        });
        (resolver, state)
    }
}

impl ResolvesClientCert for TrackingClientCertResolver {
    fn resolve(
        &self,
        _root_hint_subjects: &[&[u8]],
        sigschemes: &[SignatureScheme],
    ) -> Option<Arc<CertifiedKey>> {
        self.state.requested.store(true, Ordering::Release);
        if !sigschemes.contains(&SignatureScheme::ECDSA_NISTP256_SHA256) {
            return None;
        }
        self.key
            .key
            .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])?;
        self.state.satisfied.store(true, Ordering::Release);
        Some(Arc::clone(&self.key))
    }

    fn has_certs(&self) -> bool {
        true
    }
}

/// Custom `ClientCertVerifier` enforcing exact leaf 91-byte P-256 SPKI + TLS 1.3 `ECDSA_NISTP256_SHA256` only.
#[derive(Debug)]
pub struct PinnedSpkiClientVerifier {
    expected_pins: Vec<SpkiPin>,
    provider: Arc<CryptoProvider>,
}

impl PinnedSpkiClientVerifier {
    pub fn new(expected_pins: Vec<SpkiPin>) -> Self {
        Self {
            expected_pins,
            provider: ring_provider(),
        }
    }
}

impl ClientCertVerifier for PinnedSpkiClientVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> std::result::Result<ClientCertVerified, TlsError> {
        if !intermediates.is_empty() {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::BadEncoding,
            ));
        }
        let spki = extract_p256_spki_der(end_entity.as_ref())
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        let actual = spki_sha256(&spki);
        let matched = self.expected_pins.iter().any(|pin| actual.ct_eq(pin));
        if !matched {
            return Err(TlsError::InvalidCertificate(
                rustls::CertificateError::UnknownIssuer,
            ));
        }
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        Err(TlsError::PeerIncompatible(
            PeerIncompatible::Tls12NotOfferedOrEnabled,
        ))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, TlsError> {
        if dss.scheme != SignatureScheme::ECDSA_NISTP256_SHA256 {
            return Err(TlsError::PeerIncompatible(
                PeerIncompatible::NoSignatureSchemesInCommon,
            ));
        }
        verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }

    fn client_auth_mandatory(&self) -> bool {
        true
    }
}

/// Result metadata from a verified mTLS connection.
#[derive(Debug, Clone)]
pub struct VerifiedPeerInfo {
    pub alpn: Vec<u8>,
    pub peer_pin: SpkiPin,
    pub peer_id: String,
}

/// Build a single-use TLS 1.3 mTLS `ClientConfig` (pinned SPKI, `enable_sni = false`, no resumption).
///
/// **Single-use invariant:** the returned [`ClientAuthState`] is bound to this config; callers MUST
/// construct a fresh config per dial (or use [`dial_mtls`]) so `requested`/`satisfied` flags never
/// carry over across connections.
pub fn build_mtls_client_config(
    local: &DeviceIdentity,
    expected_server_pin: SpkiPin,
    alpn: &[u8],
) -> Result<(ClientConfig, Arc<ClientAuthState>)> {
    client_config(
        local,
        Arc::new(PinnedSpkiServerVerifier::new(expected_server_pin)),
        alpn,
    )
}

fn client_config(
    local: &DeviceIdentity,
    verifier: Arc<dyn ServerCertVerifier>,
    alpn: &[u8],
) -> Result<(ClientConfig, Arc<ClientAuthState>)> {
    let certified = local.certified_key()?;
    let (resolver, auth_state) = TrackingClientCertResolver::new(certified);
    let mut config = ClientConfig::builder_with_provider(ring_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .context("configure TLS 1.3 client")?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_client_cert_resolver(resolver);
    config.enable_sni = false;
    config.resumption = Resumption::disabled();
    if !alpn.is_empty() {
        config.alpn_protocols = vec![alpn.to_vec()];
    }
    Ok((config, auth_state))
}

/// Dial an mTLS peer with strict post-handshake ALPN & client-auth verification.
pub async fn dial_mtls(
    addr: SocketAddr,
    local: &DeviceIdentity,
    expected_server_pin: SpkiPin,
    expected_alpn: &[u8],
    timeout: Duration,
) -> Result<(ClientTlsStream<TcpStream>, VerifiedPeerInfo)> {
    ensure!(!expected_alpn.is_empty(), "ALPN protocol must not be empty");
    let (config, auth_state) = build_mtls_client_config(local, expected_server_pin, expected_alpn)?;
    let tcp = super::dial_timeout(addr, timeout).await?;
    let (tls, verified) = handshake(tcp, config, auth_state, expected_alpn).await?;
    ensure!(
        verified.peer_pin.ct_eq(&expected_server_pin),
        "post-handshake peer SPKI pin mismatch"
    );
    Ok((tls, verified))
}

pub(crate) async fn dial_pairing(
    addr: SocketAddr,
    local: &DeviceIdentity,
) -> Result<(ClientTlsStream<TcpStream>, VerifiedPeerInfo)> {
    let tcp = super::dial_timeout(addr, Duration::from_secs(3)).await?;
    let (config, state) = client_config(local, Arc::new(PairingCertVerifier), ALPN_PAIRING)?;
    handshake(tcp, config, state, ALPN_PAIRING).await
}

#[derive(Debug, thiserror::Error)]
#[error("ALPN mismatch")]
pub struct AlpnMismatch;

/// Transient transport-level I/O or timeout error during TLS handshake (not a cert/pin/protocol failure).
#[derive(Debug, thiserror::Error)]
#[error("TLS handshake transient transport error")]
pub struct TransientTlsError;

async fn handshake(
    tcp: TcpStream,
    config: ClientConfig,
    auth_state: Arc<ClientAuthState>,
    expected_alpn: &[u8],
) -> Result<(ClientTlsStream<TcpStream>, VerifiedPeerInfo)> {
    let connector = TlsConnector::from(Arc::new(config));
    // SNI is disabled (`enable_sni = false`), so this placeholder name is never sent on the wire.
    let server_name = ServerName::try_from("sidecarchy.invalid")
        .map_err(|_| anyhow!("invalid placeholder server name"))?;

    tokio::time::timeout(Duration::from_secs(5), async {
        let tls = connector.connect(server_name, tcp).await.map_err(|err| {
            let tls_err = err.get_ref().and_then(|e| e.downcast_ref::<TlsError>());
            if matches!(
                tls_err,
                Some(TlsError::AlertReceived(
                    rustls::AlertDescription::NoApplicationProtocol
                ))
            ) {
                anyhow::Error::new(AlpnMismatch)
            } else if tls_err.is_none()
                && matches!(
                    err.kind(),
                    std::io::ErrorKind::TimedOut
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::UnexpectedEof
                )
            {
                anyhow::Error::new(err).context(TransientTlsError)
            } else {
                anyhow::Error::new(err).context("TLS 1.3 mTLS handshake failed")
            }
        })?;

        let (_, conn) = tls.get_ref();
        if conn.alpn_protocol() != Some(expected_alpn) {
            return Err(AlpnMismatch.into());
        }
        ensure!(
            auth_state.requested.load(Ordering::Acquire),
            "peer did not request mutual TLS client authentication"
        );
        ensure!(
            auth_state.satisfied.load(Ordering::Acquire),
            "peer requested client authentication without supporting ECDSA_NISTP256_SHA256"
        );
        let peer_certs = conn
            .peer_certificates()
            .context("missing peer certificate after handshake")?;
        let leaf = peer_certs.first().context("empty peer certificate chain")?;
        let spki = extract_p256_spki_der(leaf.as_ref())?;
        let peer_pin = spki_sha256(&spki);
        let peer_id = derive_id(&spki);

        Ok((
            tls,
            VerifiedPeerInfo {
                alpn: expected_alpn.to_vec(),
                peer_pin,
                peer_id,
            },
        ))
    })
    .await
    .map_err(|_| anyhow::Error::new(TransientTlsError).context("mTLS dial timed out"))?
}

/// Convenience helper for dialing with default timeout.
pub async fn dial_mtls_streaming(
    addr: SocketAddr,
    local: &DeviceIdentity,
    expected_server_pin: SpkiPin,
) -> Result<(ClientTlsStream<TcpStream>, VerifiedPeerInfo)> {
    dial_mtls(
        addr,
        local,
        expected_server_pin,
        ALPN_STREAMING,
        DIAL_TIMEOUT,
    )
    .await
}

/// Strict TLS 1.3 mTLS server acceptor that enforces mandatory negotiated ALPN post-handshake.
#[derive(Clone)]
pub struct MtlsServerAcceptor {
    inner: TlsAcceptor,
    expected_alpn: Vec<u8>,
}

impl MtlsServerAcceptor {
    pub fn new(
        local: &DeviceIdentity,
        allowed_client_pins: Vec<SpkiPin>,
        expected_alpn: &[u8],
    ) -> Result<Self> {
        ensure!(!expected_alpn.is_empty(), "ALPN protocol must not be empty");
        let verifier = Arc::new(PinnedSpkiClientVerifier::new(allowed_client_pins));
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(local.pkcs8_der.clone()));
        let mut config = ServerConfig::builder_with_provider(ring_provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .context("configure TLS 1.3 server")?
            .with_client_cert_verifier(verifier)
            .with_single_cert(vec![CertificateDer::from(local.cert_der.clone())], key)
            .context("configure server certificate")?;
        config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        config.alpn_protocols = vec![expected_alpn.to_vec()];
        Ok(Self {
            inner: TlsAcceptor::from(Arc::new(config)),
            expected_alpn: expected_alpn.to_vec(),
        })
    }

    /// Accept a TLS 1.3 mTLS connection and enforce exact negotiated ALPN (absent or mismatched ALPN fails closed).
    pub async fn accept(
        &self,
        tcp: TcpStream,
    ) -> Result<(ServerTlsStream<TcpStream>, VerifiedPeerInfo)> {
        let tls = self
            .inner
            .accept(tcp)
            .await
            .context("server TLS 1.3 mTLS handshake failed")?;
        let (_, conn) = tls.get_ref();
        ensure!(
            conn.alpn_protocol() == Some(self.expected_alpn.as_slice()),
            "server negotiated ALPN mismatch: expected {:?}, got {:?}",
            String::from_utf8_lossy(&self.expected_alpn),
            conn.alpn_protocol().map(String::from_utf8_lossy)
        );
        let peer_certs = conn
            .peer_certificates()
            .context("missing client certificate after handshake")?;
        let leaf = peer_certs
            .first()
            .context("empty client certificate chain")?;
        let spki = extract_p256_spki_der(leaf.as_ref())?;
        let peer_pin = spki_sha256(&spki);
        let peer_id = derive_id(&spki);
        Ok((
            tls,
            VerifiedPeerInfo {
                alpn: self.expected_alpn.clone(),
                peer_pin,
                peer_id,
            },
        ))
    }
}

#[allow(deprecated)]
fn ring_provider() -> Arc<CryptoProvider> {
    // Phase 0 uses `ring` (zero native C/CMake build deps); evaluate `aws-lc-rs` + X25519MLKEM768 before Phase 1.
    Arc::new(rustls::crypto::ring::default_provider())
}

// ---------------------------------------------------------------------------
// Minimal RFC 5280 ASN.1 DER X.509 v3 self-signed P-256 certificate builder
// ---------------------------------------------------------------------------

fn build_self_signed_p256_x509_v3(
    key_pair: &EcdsaKeyPair,
    spki_der: &[u8; SPKI_P256_LEN],
    device_id: &str,
    serial: &[u8; 16],
) -> Result<Vec<u8>> {
    // 1. version: [0] EXPLICIT INTEGER 2 (v3)
    let version = der_tlv(0xa0, &der_tlv(0x02, &[0x02]));

    // 2. serialNumber: positive non-zero INTEGER
    let serial_int = der_positive_integer(serial);

    // 3. signature: AlgorithmIdentifier ecdsa-with-SHA256 (1.2.840.10045.4.3.2), no params
    let sig_alg = der_sequence(&[der_oid(&[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02])]);

    // 4. issuer & subject: CN=sidecarchy
    let cn_atv = der_sequence(&[
        der_oid(&[0x55, 0x04, 0x03]), // 2.5.4.3 (commonName)
        der_tlv(0x0c, b"sidecarchy"), // UTF8String
    ]);
    let name = der_sequence(&[der_tlv(0x31, &cn_atv)]);

    // 5. validity: notBefore UTCTime 250101000000Z, notAfter GeneralizedTime 99991231235959Z
    let validity = der_sequence(&[
        der_tlv(0x17, b"250101000000Z"),
        der_tlv(0x18, b"99991231235959Z"),
    ]);

    // 6. extensions: [3] EXPLICIT SEQUENCE { BasicConstraints, KeyUsage, EKU, SAN }
    let ext_bc = der_extension(&[0x55, 0x1d, 0x13], true, &der_sequence(&[]));
    let ext_ku = der_extension(&[0x55, 0x1d, 0x0f], true, &der_tlv(0x03, &[0x07, 0x80]));
    let eku_val = der_sequence(&[
        der_oid(&[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]),
        der_oid(&[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02]),
    ]);
    let ext_eku = der_extension(&[0x55, 0x1d, 0x25], false, &eku_val);
    let san_dns = format!("{device_id}.sidecarchy.local");
    let san_val = der_sequence(&[der_tlv(0x82, san_dns.as_bytes())]);
    let ext_san = der_extension(&[0x55, 0x1d, 0x11], false, &san_val);

    let extensions = der_tlv(0xa3, &der_sequence(&[ext_bc, ext_ku, ext_eku, ext_san]));

    let tbs = der_sequence(&[
        version,
        serial_int,
        sig_alg.clone(),
        name.clone(),
        validity,
        name,
        spki_der.to_vec(),
        extensions,
    ]);

    let rng = SystemRandom::new();
    let sig = key_pair
        .sign(&rng, &tbs)
        .map_err(|_| anyhow!("sign X.509 tbsCertificate"))?;
    let mut sig_bits = Vec::with_capacity(1 + sig.as_ref().len());
    sig_bits.push(0x00);
    sig_bits.extend_from_slice(sig.as_ref());
    let sig_bit_string = der_tlv(0x03, &sig_bits);

    Ok(der_sequence(&[tbs, sig_alg, sig_bit_string]))
}

fn der_extension(oid_bytes: &[u8], critical: bool, inner_value: &[u8]) -> Vec<u8> {
    let mut parts = vec![der_oid(oid_bytes)];
    if critical {
        parts.push(der_tlv(0x01, &[0xff]));
    }
    parts.push(der_tlv(0x04, inner_value));
    der_sequence(&parts)
}

fn der_oid(body: &[u8]) -> Vec<u8> {
    der_tlv(0x06, body)
}

fn der_positive_integer(bytes: &[u8]) -> Vec<u8> {
    if bytes.is_empty() {
        return der_tlv(0x02, &[0x00]);
    }
    let mut start = 0;
    while start + 1 < bytes.len() && bytes[start] == 0 {
        start += 1;
    }
    let slice = &bytes[start..];
    if slice[0] & 0x80 != 0 {
        let mut out = Vec::with_capacity(slice.len() + 1);
        out.push(0x00);
        out.extend_from_slice(slice);
        der_tlv(0x02, &out)
    } else {
        der_tlv(0x02, slice)
    }
}

fn der_sequence(parts: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = parts.iter().map(Vec::len).sum();
    let mut body = Vec::with_capacity(total);
    for p in parts {
        body.extend_from_slice(p);
    }
    der_tlv(0x30, &body)
}

fn der_tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let len = value.len();
    let mut out = Vec::with_capacity(1 + 5 + len);
    out.push(tag);
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x83);
        out.push((len >> 16) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
    }
    out.extend_from_slice(value);
    out
}

fn hex_lower(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(TABLE[(b >> 4) as usize] as char);
        out.push(TABLE[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_upper(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(TABLE[(b >> 4) as usize] as char);
        out.push(TABLE[(b & 0x0f) as usize] as char);
    }
    out
}
