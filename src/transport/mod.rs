//! How the sender reaches TCP port 9000 on the receiver.
//!
//! The wire protocol is transport-agnostic beyond "a TCP byte stream". These
//! bindings find that stream: LAN dial, mDNS browse, usbmuxd USB tunnel, and
//! the sole outbound writer that serializes every frame.

pub mod mdns;
pub mod mtls;
pub mod tcp;
pub mod usbmux;
pub mod writer;

pub use mdns::{BrowseEvent, MdnsError, Peer, browse, browse_with_fallback, parse_avahi_browse};
pub use mtls::{
    ALPN_PAIRING, ALPN_STREAMING, ClientAuthState, DeviceIdentity, MtlsServerAcceptor,
    PinnedSpkiClientVerifier, PinnedSpkiServerVerifier, SPKI_P256_LEN, SPKI_P256_PREFIX, SpkiPin,
    TrackingClientCertResolver, VerifiedPeerInfo, build_mtls_client_config, derive_id, dial_mtls,
    dial_mtls_streaming, extract_p256_spki_der, pair_tag, spki_sha256,
};
pub use tcp::{DEFAULT_PORT, DIAL_TIMEOUT, DialError, dial, dial_host, dial_timeout};
pub use usbmux::{
    APP_PORT, LOCKDOWN_PORT, SOCKET_PATH, UsbmuxDevice, UsbmuxError, connect as usbmux_connect,
    device_name, dial as usbmux_dial, list_devices, mux_port, spawn_watcher,
};
pub use writer::{SubmitError, WriterHandle, WriterStats, spawn_writer};
