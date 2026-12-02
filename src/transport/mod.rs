//! How the sender reaches TCP port 9000 on the receiver.
//!
//! The wire protocol is transport-agnostic beyond "a TCP byte stream". These
//! bindings find that stream: LAN dial, mDNS browse, usbmuxd USB tunnel, and
//! the sole outbound writer that serializes every frame.

pub mod mdns;
pub mod tcp;
pub mod tls;
pub mod usbmux;
pub mod writer;

pub use mdns::{BrowseEvent, MdnsError, Peer, browse, browse_with_fallback, parse_avahi_browse};
pub use tcp::{DEFAULT_PORT, DIAL_TIMEOUT, DialError, dial, dial_host, dial_timeout};
pub use usbmux::{
    APP_PORT, LOCKDOWN_PORT, SOCKET_PATH, UsbmuxDevice, UsbmuxError, connect as usbmux_connect,
    device_name, dial as usbmux_dial, list_devices, mux_port, spawn_watcher,
};
pub use writer::{SubmitError, WriterHandle, WriterStats, spawn_writer};
