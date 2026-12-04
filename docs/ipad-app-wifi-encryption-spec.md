# Sidecarchy for iPad — Clean-Room Receiver & Encrypted Wi-Fi Architecture Specification

**TL;DR:** Build a clean-room Swift/Metal/VideoToolbox iPadOS receiver (`Sidecarchy for iPad`) speaking OpenDisplay protocol v3 over **mandatory TLS 1.3 mTLS** (pinned P-256 SPKI keys, QR/SAS pairing, `_sidecarchy._tcp`, zero plaintext Wi-Fi listener) alongside loopback-only USB-C (`127.0.0.1:9000`), so `dev.shuv.sidecarchy` and `opendisplay-hypr` can safely re-enable Wi-Fi on the Omarchy Marketplace.

> **Status:** Draft Specification (design only — no app implementation yet)  
> **Target:** Enable mutually authenticated, encrypted Wi-Fi transport on the published Omarchy Marketplace plugin (`dev.shuv.sidecarchy` + `opendisplay-hypr`) by pairing it with a clean-room iPadOS receiver built for Wi-Fi security from day one.  
> **Tracks:** [shuv1337/sidecarchy#6](https://github.com/shuv1337/sidecarchy/issues/6) · Draft backend baseline: [PR #9 (`sidecarchy/wifi-mtls`)](https://github.com/shuv1337/sidecarchy/pull/9) · Marketplace review: [omacom/omarchy-plugin-marketplace#16510](https://github.com/omacom/omarchy-plugin-marketplace/issues/16510)

---

## Table of Contents

1. [Context, Goals, and Clean-Room Licensing Boundary](#1-context-goals-and-clean-room-licensing-boundary)
2. [Wi-Fi Transport Security and Pairing Protocol](#2-wi-fi-transport-security-and-pairing-protocol)
3. [Wire Protocol Compatibility and Targeted Extensions](#3-wire-protocol-compatibility-and-targeted-extensions)
4. [iPadOS Receiver Architecture](#4-ipados-receiver-architecture)
5. [Required Changes to `opendisplay-hypr` and `dev.shuv.sidecarchy`](#5-required-changes-to-opendisplay-hypr-and-devshuvsidecarchy)
6. [Phased Roadmap, Test Plan, and Open Decisions](#6-phased-roadmap-test-plan-and-open-decisions)

---

## 1. Context, Goals, and Clean-Room Licensing Boundary

### 1.1 Problem Statement

Sidecarchy (`dev.shuv.sidecarchy` + `opendisplay-hypr`) currently ships **wired USB-C only** (`v0.1.2`). In the Omarchy Marketplace security review (`omacom/omarchy-plugin-marketplace#16510`), cleartext Wi-Fi streaming and automatic USB-to-Wi-Fi fallback were flagged as a Medium security finding because display frames and touch/control input crossed the local network without confidentiality or integrity.

The stock third-party [OpenDisplay](https://github.com/peetzweg/opendisplay) iPad app (`com.peetzweg.opensidecar.ios`, `GPL-3.0`) currently exposes a plaintext TCP listener on LAN port `9000` (tracked upstream in `peetzweg/opendisplay#16`). Even though draft PR #9 (`sidecarchy/wifi-mtls`) already prototypes a TLS 1.3 mutually authenticated Wi-Fi dialer in `opendisplay-hypr`, we cannot safely ship Wi-Fi on the Omarchy Marketplace until:

1. There is a compatible iPad receiver that terminates TLS 1.3 mutual authentication natively and **never opens a plaintext Wi-Fi listener**.
2. Pairing requires zero manual `openssl` commands and is resistant to LAN MITM attacks.
3. End-to-end physical iPad video, touch/Pencil, rejection, and reconnect tests pass cleanly.

### 1.2 Goals

- **Clean-room iPadOS app ("Sidecarchy for iPad")** implementing the OpenDisplay protocol v3 wire format over **mandatory TLS 1.3 mTLS on Wi-Fi** and **loopback-only USB (`usbmuxd`)**.
- **Marketplace-grade security invariants:** USB remains default with zero automatic Wi-Fi fallback; Wi-Fi fails closed on every authentication, pinning, ALPN, downgrade, or reconnect error; zero plaintext Wi-Fi bytes ever leave either host.
- **Zero-friction, MITM-resistant pairing:** QR scan from the Omarchy panel (with 6-digit SAS fallback and Phase 2 one-tap USB-assisted pairing), backed by persistent per-device pinned keys rather than manual certificate files or fragile IP SANs.
- **Native Apple Silicon iPad performance:** Hardware VideoToolbox decode (`VTDecompressionSession`) → zero-copy `IOSurface`/`CVMetalTextureCache` → `CAMetalLayer` presentation with low-latency hardware cursor compositing, full-screen edge-to-edge display, touch, two-finger scroll, and Apple Pencil input.
- **Backward compatibility on USB-C:** `opendisplay-hypr` continues to support both stock OpenDisplay for iPad and Sidecarchy for iPad over wired USB-C (`usbmuxd` port `9000`).

### 1.3 Non-Goals (Phase 1)

- Supporting plaintext Wi-Fi connections to stock OpenDisplay receivers (explicitly forbidden).
- Sharing or copying any GPLv3 source code from `peetzweg/opendisplay` into the iPadOS app.
- Replacing Wayland capture/encode architecture on Linux (existing `ext_image_copy_capture` + FFmpeg NVENC/x264 pipeline stays intact).
- Audio streaming, QUIC transport, clipboard sync, or virtual keyboard injection in Phase 1 (explicitly scoped to Phases 2–3).

### 1.4 Clean-Room Licensing & Distribution Boundary

| Boundary | Policy |
|---|---|
| **Repository separation** | New dedicated repository (recommended: `shuv1337/sidecarchy-ipad`) strictly isolated from `shuv1337/sidecarchy` (`GPL-3.0-only`). |
| **Clean-room implementation rule** | Zero code copied, translated, or adapted from `peetzweg/opendisplay` (`iOS/`, `Shared/`, `Mac/`). Implement exclusively from documented wire-protocol framing/JSON specs (mirrored in our own `src/wire/` Rust types) and Apple public SDK documentation (`Network`, `CryptoKit`, `Security`, `VideoToolbox`, `Metal`, `SwiftUI`, `UIKit`, `VisionKit`). |
| **Copyright & App Store eligibility** | Project owner retains 100% copyright of `sidecarchy-ipad` (permissive license such as MIT/Apache-2.0 or proprietary/all-rights-reserved). This avoids the GPLv3-vs-Apple-App-Store-DRM conflict that restricts third-party forks of GPLv3 apps from App Store distribution. |
| **Sender / plugin license** | `shuv1337/sidecarchy` (`opendisplay-hypr` + `dev.shuv.sidecarchy`) remains `GPL-3.0-only`. The two codebases interact strictly over the documented TCP/TLS wire protocol, preserving a clean network-protocol boundary. |
| **Third-party iOS dependencies** | **Zero** required third-party Swift packages for Phase 1. Every cryptographic, networking, camera/QR, decode, and rendering primitive ships in Apple system frameworks. |

### 1.5 Dual-Mode Transport Compatibility Contract

| Transport | Stock OpenDisplay iPad | Sidecarchy for iPad | Security Model |
|---|---|---|---|
| **USB-C (`usbmuxd`, port `9000`)** | Supported (default) | Supported (default) | Physical USB cable + iOS `lockdownd` host trust; Sidecarchy iPad binds port `9000` **strictly to loopback (`127.0.0.1` / `::1`)** so `usbmuxd` tunnels work while LAN/Wi-Fi interfaces can never reach port `9000`. |
| **Wi-Fi (TCP port `9443`)** | **Rejected / Not discovered** | **Supported (explicit opt-in)** | Mandatory TLS 1.3 mTLS with pinned device SPKI fingerprints, protocol ALPN, disabled resumption, no plaintext listener, no UDP side-channel. |

---

## 2. Wi-Fi Transport Security and Pairing Protocol

### 2.1 Transport Protocol Comparison

We evaluated three candidate transports for carrying 8–50 Mbps real-time H.264/HEVC video and interactive touch/Pencil control between Linux (`opendisplay-hypr`) and iPadOS (`Sidecarchy for iPad`):

| Criterion | Option A: TLS 1.3 mTLS over TCP (`Network.framework` + `rustls`) **[Recommended]** | Option B: Noise (`Noise_IK`/`Noise_XX`) + AEAD over TCP | Option C: QUIC (`NWProtocolQUIC` + `quinn`) |
|---|---|---|---|
| **iPadOS native support** | First-class (`NWProtocolTLS`, BoringSSL, hardware AES-GCM / ChaCha20-Poly1305, Keychain/Secure Enclave P-256 `SecIdentity`) | Requires custom framing/rekey/handshake state machine over `CryptoKit` | First-class (`NWProtocolQUIC`), but newer API surface & more edge cases |
| **Linux Rust support** | Mature (`tokio-rustls` + `ring` / `aws-lc-rs`); **already prototyped in PR #9** (`src/transport/tls.rs`) | Mature (`snow`), zero X.509 boilerplate | Mature (`quinn`), heavier dependency footprint |
| **High-bitrate CPU/latency overhead** | ~1–2% CPU at 20–50 Mbps (ARMv8 Crypto / AES-NI); 1-RTT TLS 1.3 handshake | Comparable AEAD cost; 1-RTT IK | Slightly higher userspace UDP/congestion CPU; 0/1-RTT |
| **Head-of-line blocking** | Single TCP stream (matches OpenDisplay framing directly; low queue cap + drop-to-IDR mitigates stall) | Same as TCP | Eliminates HoL blocking via separate control & video streams |
| **LAN / enterprise Wi-Fi compatibility** | TCP works everywhere (home Wi-Fi, hotspot, Tailscale, campus/hotel Wi-Fi) | TCP works everywhere | UDP sometimes blocked/throttled on restricted Wi-Fi |
| **Marketplace auditability** | **Highest** — standard RFC 8446 TLS 1.3 mTLS; reviewers verify immediately | Custom crypto transport requires deeper manual audit | Good (TLS 1.3 inside QUIC), larger protocol delta |
| **Verdict** | **Phase 1 choice** | Reject (unnecessary custom crypto surface) | **Defer to Phase 3 (`pv = 4`)** |

**Recommendation:** **Option A — TLS 1.3 mTLS over TCP**, evolving PR #9's `src/transport/tls.rs` from manual per-pairing CA + IP-SAN PEM files to **pinned P-256 self-signed device certificates verified by exact SHA-256 SPKI fingerprint**.

### 2.2 Cryptographic Identity & TLS 1.3 Parameters

#### Why P-256 (`secp256r1`) X.509 + SPKI Pinning (Important iPadOS Constraint)

Apple's `NWProtocolTLS` (`sec_protocol_options_set_local_identity`) requires a `SecIdentity` backed by `Security.framework` Keychain keys. While `CryptoKit` supports Ed25519 signing, `Security.framework` / `SecIdentity` on iPadOS natively supports **ECDSA P-256 (`kSecAttrKeyTypeECSECPrimeRandom`, 256-bit)** — including hardware **Secure Enclave** backing (`kSecAttrTokenIDSecureEnclave`) where the private key can never be exported from the iPad.

Furthermore, pinning the peer's **SHA-256 SubjectPublicKeyInfo (`SPKI`) fingerprint** instead of verifying IP/DNS SANs against a CA solves a major practical flaw of PR #9's manual PEM workflow: **iPad DHCP IP addresses change frequently on Wi-Fi, and users also connect over IPv6 or Tailscale (`100.x.y.z`)**. With SPKI pinning, identity is bound cryptographically to the device's hardware keypair regardless of IP churn.

#### Device Identity Generation (Once per Install)

- **iPad receiver (`Sidecarchy for iPad`):**
  1. Generates a random UUIDv4 `receiver_id` (also used as OpenDisplay `hello.id` and mDNS TXT `id`).
  2. Generates a P-256 private key in iOS Keychain (`kSecAttrTokenIDSecureEnclave` with fallback to Keychain `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly` on simulator/unsupported hardware; never synced to iCloud Keychain).
  3. Generates a self-signed X.509 v3 certificate (ASN.1 DER, ECDSA-SHA256, 10-year validity, `BasicConstraints: CA=FALSE`, `ExtendedKeyUsage: serverAuth, clientAuth`, `SAN: DNS:<receiver_id>.sidecarchy.local`).
  4. Computes `receiver_fp = SHA-256(DER(SPKI))` (32 bytes).
- **Linux sender (`opendisplay-hypr`):**
  1. On first `pair` run, creates `$XDG_CONFIG_HOME/sidecarchy/identity/` (`0700`) with a random UUIDv4 `sender_id`, P-256 private key (`key.pem`, mode `0600`), and matching self-signed X.509 v3 cert (`cert.pem`, `0644`, `SAN: DNS:<sender_id>.sidecarchy.local`).
  2. Computes `sender_fp = SHA-256(DER(SPKI))`.
  3. Private key is always opened with `O_NOFOLLOW | O_NONBLOCK` and checked for regular file, `uid == geteuid()`, `mode & 0o077 == 0`, and size `<= 64 KiB` (matching PR #9's `read_private_key`).

#### Mandatory TLS 1.3 Session Parameters

| Parameter | Linux Sender (`rustls`) | iPad Receiver (`NWProtocolTLS`) |
|---|---|---|
| **TLS version** | TLS 1.3 ONLY (`&[&rustls::version::TLS13]`) | `min = .TLSv13`, `max = .TLSv13` |
| **Cipher suites** | TLS 1.3 defaults (`AES_256_GCM_SHA384`, `AES_128_GCM_SHA256`, `CHACHA20_POLY1305_SHA256`) | BoringSSL TLS 1.3 defaults |
| **ALPN** | `sidecarchy-od/3` (exact match required post-handshake) | `sidecarchy-od/3` (added via `sec_protocol_options_add_tls_application_protocol`) |
| **SNI (`ServerName`)** | `<receiver_id>.sidecarchy.local` (logical identity, never raw IP) | Checked optionally; auth is bound to pinned SPKI |
| **Server authentication** | Custom `ServerCertVerifier`: verifies TLS 1.3 cert signature & handshake transcript + exact constant-time match of leaf `SHA-256(SPKI) == paired.receiver_fp`. **Zero system/public CAs loaded.** | Presents Keychain `SecIdentity` |
| **Client authentication** | Mandatory: presents sender `CertifiedKey`; `RequiredClientAuth` wrapper aborts if server did not request client auth | `sec_protocol_options_set_peer_authentication_required(true)` + `sec_protocol_options_set_verify_block` verifying client cert chain signature & exact constant-time match of leaf `SHA-256(SPKI)` in `IdentityStore` paired-senders map |
| **Session resumption / 0-RTT** | Disabled (`Resumption::disabled()`) | Disabled (`sec_protocol_options_set_tls_resumption_enabled(false)`, `sec_protocol_options_set_tls_tickets_enabled(false)`) |
| **Wi-Fi listening port** | Dials resolved port (default `9443`) | Listens on TCP `9443` (configurable; distinct from USB `9000`) |

### 2.3 First-Time Pairing & Trust Model

All pairing methods produce the exact same trust record on both devices: `(peer_id, spki_sha256, display_name, paired_at, last_known_endpoints)`.

#### Primary Ceremony: QR Code Scan (iPad Camera → Omarchy Panel)

Because an iPad has a rear camera and the Omarchy host has a screen, **the Omarchy host displays a short-lived QR code and the iPad scans it**.

```mermaid
sequenceDiagram
    autonumber
    participant User
    participant Omarchy as Omarchy Panel + opendisplay-hypr
    participant iPad as Sidecarchy for iPad

    User->>Omarchy: Click "Pair Wi-Fi iPad"
    Omarchy->>Omarchy: Bind ephemeral TLS 1.3 pairing port (TTL 120 s)<br/>Generate 128-bit single-use token (tok)
    Omarchy-->>User: Display QR code (sfp, sid, tok, host addrs, port, exp)
    User->>iPad: Scan QR code with iPad camera
    iPad->>Omarchy: TLS 1.3 mTLS dial (pins sfp from QR; presents iPad cert)
    Note over iPad,Omarchy: Active LAN MITM cannot impersonate host (sfp pinned in QR)<br/>or steal tok (sent only inside verified TLS 1.3)
    iPad->>Omarchy: pairCommit { tok, receiver_id, name, stream_port: 9443 }
    Omarchy->>Omarchy: Constant-time verify tok + TTL + single-use<br/>Extract receiver_fp from verified TLS client cert
    Omarchy-->>User: Show short SAS / fingerprint & iPad name for confirmation
    User->>Omarchy: Confirm pairing
    Omarchy->>iPad: pairAck { status: "ok", host_name, sender_id }
    Omarchy->>Omarchy: Save receiver_fp to paired.json (0600)<br/>Close ephemeral pairing listener
    iPad->>iPad: Save sender_fp to Keychain trust store
```

**QR URI Payload Format (`sidecarchy://pair?...`):**

```text
sidecarchy://pair?v=1&sid=<sender_uuid>&sfp=<base64url_32B_spki_sha256>&tok=<base64url_16B_random>&a=<ip1:port>,<ip2:port>&exp=<unix_seconds>
```

- **Expiry:** 120 seconds max; pairing listener auto-shuts down on expiry, cancel, or first completed pairing.
- **Single-use & rate-limited:** Token invalidated immediately after one valid attempt; after 3 invalid token attempts, pairing session aborts and must be restarted.
- **ALPN isolation:** Ephemeral pairing listener uses ALPN `sidecarchy-pair/1` (separate from streaming ALPN `sidecarchy-od/3`).
- **Mutual MITM proof:**
  1. The iPad pins `sfp` out-of-band via the QR code *before* sending `tok` → an attacker on Wi-Fi cannot impersonate the Linux host or capture `tok`.
  2. The Linux host receives `tok` *inside* a TLS 1.3 session authenticated by the iPad's client cert (`receiver_fp`) → an attacker who cannot see the Linux screen cannot pair.
  3. Both devices confirm peer name + 8-character human-readable fingerprint digest (e.g. `A4F2-9C1B`) before persisting trust.

#### Fallback Ceremony: 6-Digit SAS Code (No Camera / CLI / Headless)

For setups where QR scanning is inconvenient (e.g., iPad mounted on a stand or CLI-only pairing):

1. User taps **"Pair New Computer"** on the iPad (enables a 120-second pairing window on ALPN `sidecarchy-pair/1`).
2. User runs `opendisplay-hypr pair --sas <host-or-discovered-id>` (or clicks **"Pair…"** on a discovered unpaired `_sidecarchy._tcp` iPad in the Omarchy panel).
3. Both endpoints establish an ephemeral TLS 1.3 handshake exchanging their real device certificates (temporarily accepting the unknown cert ONLY on ALPN `sidecarchy-pair/1`, NEVER on `sidecarchy-od/3`).
4. Both endpoints derive a 6-digit Short Authentication String (SAS) using RFC 8446 TLS key material export:
   ```text
   sas_bytes = TLS-Exporter("EXPORTER-sidecarchy-pair-v1", sender_fp || receiver_fp, 32)
   sas_code  = (u32_be(sas_bytes[0..4]) % 1_000_000) formatted as "DDD DDD"
   ```
5. Both screens display the exact 6-digit code. Only after the user explicitly confirms match on **both** the iPad and the Omarchy host do both sides persist each other's `spki_sha256` and close the pairing connection.

#### Phase 2 Ceremony: One-Tap USB-Assisted Wi-Fi Pairing

When the iPad is already connected over USB-C (`usbmuxd`), physical possession and iOS Lockdown pairing are already proven. Adding a `"pairWifi"` control exchange over USB (with an explicit confirmation sheet on iPad: *"Allow `<hostname>` to also connect over encrypted Wi-Fi?"*) lets USB users enable encrypted Wi-Fi in one tap without scanning a QR code.

#### Trust Storage & Revocation

- **Linux (`opendisplay-hypr`):**
  - Identity dir: `$XDG_CONFIG_HOME/sidecarchy/identity/` (`0700`), `key.pem` (`0600`), `cert.pem` (`0644`).
  - Paired receivers store: `$XDG_CONFIG_HOME/sidecarchy/paired.json` (`0600`, atomic temp-file + `fsync` + `rename` writes). Schema:
    ```json
    {
      "schema": 1,
      "sender_id": "7f3a1c8e-...",
      "receivers": [
        {
          "id": "e91b42a0-...",
          "name": "iPad Pro",
          "spki_sha256": "base64url...",
          "port": 9443,
          "last_addresses": ["192.0.2.42", "198.51.100.12"],
          "manual_host": null,
          "paired_at": 1796340000
        }
      ]
    }
    ```
  - **Revoke:** `opendisplay-hypr pair --revoke <receiver_id>` (or **"Unpair"** in the Omarchy panel) deletes the record from `paired.json` and stops any active session to that receiver.
- **iPad (`Sidecarchy for iPad`):**
  - Paired senders stored in iOS Keychain (`kSecClassGenericPassword`, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`) keyed by `sender_id` → `{ spki_sha256, display_name, paired_at }`.
  - **Revoke:** Swiping to unpair a computer in iPad Settings deletes the Keychain record and immediately terminates any active `NWConnection` from that `sender_id`. Because TLS session resumption is disabled, any reconnect attempt fails during the TLS 1.3 handshake.

### 2.4 Security Invariants (Mapped to Marketplace Review `#16510` & Issue `#6`)

| # | Invariant | Enforcement Point |
|---|---|---|
| **S1** | **USB is always the default transport; zero automatic USB→Wi-Fi fallback.** | `opendisplay-hypr` CLI/session + `lib/Model.js` `buildLaunchArgv` |
| **S2** | **Wi-Fi requires explicit user selection of a paired receiver.** | `opendisplay-hypr` refuses `--transport=wifi` unless `--paired-id` resolves to a valid pinned entry in `paired.json` (or explicit pinned CLI test credentials); `dev.shuv.sidecarchy` never exposes a Connect action for unpaired Wi-Fi rows |
| **S3** | **Zero plaintext Wi-Fi listener on the iPad.** | Sidecarchy iPad binds USB port `9000` strictly to loopback (`127.0.0.1` / `::1`) and binds Wi-Fi port `9443` strictly with mandatory `NWProtocolTLS` + `peer_authentication_required(true)` |
| **S4** | **Fail-closed on every TLS, pin, ALPN, or downgrade error.** | No plaintext retry, no TLS < 1.3, no public CA fallback, no unauthenticated client cert, no `sidecarchy-pair/1` acceptance on streaming port |
| **S5** | **Re-authenticate on every reconnect.** | TLS resumption & session tickets disabled on both endpoints; every reconnect executes a full TLS 1.3 mTLS handshake against the pinned SPKI |
| **S6** | **No unencrypted auxiliary channels on Wi-Fi.** | `cursorPort` UDP channel is omitted by Sidecarchy iPad on Wi-Fi and ignored by `opendisplay-hypr` on Wi-Fi; video, cursor, touch, Pencil, and control all stay inside the single TLS 1.3 stream |
| **S7** | **Never trust mDNS for authentication.** | mDNS TXT (`id`, `fp` prefix, IP addresses) is strictly a discovery/routing hint; identity is established solely by the TLS 1.3 SPKI pin + post-TLS `hello.id == paired.id` check |

### 2.5 Discovery (`_sidecarchy._tcp`) and Tailscale / Direct IP Support

- **Service type:** `_sidecarchy._tcp` (distinct from stock OpenDisplay's plaintext `_opensidecar._tcp`).
  - Prevents Sidecarchy from discovering or displaying unencrypted OpenDisplay LAN receivers.
  - Prevents stock OpenDisplay senders from dialing Sidecarchy's TLS port and failing with confusing framing errors.
- **Privacy-preserving TXT record (zero host PII leakage):**
  - `v=1` — Sidecarchy transport profile version
  - `pv=3` — OpenDisplay wire protocol version
  - `tls=1` — Explicit TLS 1.3 mTLS indicator
  - `id=<receiver_uuid>` — Random per-install UUIDv4
  - `fp=<first 12 chars of base64url(receiver_fp)>` — Fast local matching hint against `paired.json` (never trusted for auth; full 32-byte `spki_sha256` is verified during TLS 1.3)
  - **Explicitly excluded from TXT:** iOS version, Apple ID, serial number, hardware UDID, owner full name, or extra address lists.
  - **Default Bonjour instance name:** Generic `"Sidecarchy iPad"` (user can customize in app settings if desired, avoiding leaking personal device names on shared Wi-Fi).
- **Tailscale / WireGuard / Direct IP support:**
  - Because authentication verifies pinned `spki_sha256` rather than IP SANs, a paired iPad can be dialed by:
    1. mDNS-resolved LAN IPv4/IPv6 (automatic refresh on DHCP IP change), OR
    2. User-configured `manual_host` (e.g., a Tailscale `100.x.y.z` IP, MagicDNS hostname, or static LAN IP) stored per paired receiver in `paired.json`.
  - Even over Tailscale/WireGuard, full TLS 1.3 mTLS remains mandatory end-to-end so Sidecarchy's security guarantee never depends on VPN configuration.

---

## 3. Wire Protocol Compatibility and Targeted Extensions

### 3.1 Baseline Wire Format (OpenDisplay `pv = 3`)

Sidecarchy for iPad speaks the exact OpenDisplay `pv = 3` wire format implemented in `src/wire/` (`frame.rs`, `demux.rs`, `annexb.rs`, `msg.rs`, `session.rs`):

- **Framing (`src/wire/frame.rs`):** Every message is `[u32 BE payload_len][payload]`.
  - Receiver → Sender limits: `1 ..= 1_048_575` bytes (`(1 << 20) - 1`).
  - Sender → Receiver limits: `1 ..= 16_777_216` bytes (`16 MiB`).
- **Sender → Receiver Demux (`src/wire/demux.rs`):**
  - Payload is **JSON control** iff `len < 32_768 && payload[0] == '{' && !payload.contains(0x00)`.
  - Otherwise payload is **video**: optional UTF-8 JSON telemetry prefix `{"cap":<f64>,"snd":<f64>}` immediately followed by H.264 Annex B NAL units with 4-byte start codes (`00 00 00 01`), AUD and filler stripped, and `SPS, PPS, IDR` guaranteed on every keyframe.
- **Receiver → Sender:** Always UTF-8 JSON control messages.
- **Session Lifecycle & Timers (`src/session.rs`):**
  - Upon TCP/TLS connect, receiver sends `hello`; sender verifies protocol version (`1..=3`) and `hello.id` (must match `paired.id` on Wi-Fi!), replies with `welcome`, creates the Hyprland headless display, and sends an initial IDR keyframe.
  - Sender sends `ping` health telemetry every `2 s`; watchdog disconnects after `5 s` of silence.
  - Receiver sends `ping` (`{type:"ping", t}`) for RTT measurement; sender replies with `pong` (`{type:"pong", t, mt}`).
  - Display dimension changes (`hello` re-sent on rotation / Stage Manager resize) are debounced for `300 ms` on the sender before rebuilding the Hyprland output.
  - Disconnect grace is `10 s`; `sleeping` snapshots Hyprland workspaces and tears down the virtual display until wake; `closing` ends the session cleanly.

### 3.2 Control Message Matrix

| Direction | Message `type` | Phase 1 Support | Notes |
|---|---|---|---|
| **R → S** | `hello` | **Required** | `pixelsWide`, `pixelsHigh`, `scale`, `device`, `id`, `pv: 3`, optional `maxEncodeWide`/`maxEncodeHigh`, plus Sidecarchy optional capability fields (§3.3). **Omits `cursorPort` on Wi-Fi.** |
| **R → S** | `ping` | **Required** | `{type:"ping", t}` for receiver-side RTT/latency HUD |
| **R → S** | `touch` | **Required** | `phase` (`began`/`moved`/`ended`/`cancelled`), normalized `x`, `y` (`0..1`), optional `t` |
| **R → S** | `scroll` | **Required** | Two-finger pan deltas `dx`, `dy` in video pixels (natural-scrolling sign) |
| **R → S** | `pencil` | **Required** | `phase` (`down`/`move`/`up`/`hover`), `x`, `y`, `pressure`, `azimuth`, `altitude`, `rotation`, optional `t` (`src/input/mod.rs` already consumes `pencil` at `pv = 3`) |
| **R → S** | `proximity` | **Required** | `entering` (`bool`), `x`, `y` |
| **R → S** | `kf` | **Required** | Request immediate IDR keyframe (on decode error, foreground resume, or stream start) |
| **R → S** | `stats` | **Required** | Periodic receiver telemetry (`fps`, optional decode/render ms) surfaced in Omarchy panel |
| **R → S** | `sleeping` | **Required** | Sent on screen lock / app background so Hyprland parks workspaces cleanly |
| **R → S** | `closing` | **Required** | Sent on user-initiated disconnect inside iPad app |
| **R → S** | `cursorAck` | **Required** | Acknowledges `cursorImg` updates |
| **S → R** | `welcome` | **Required** | `{type:"welcome", pv:3, min:1}` + optional Sidecarchy negotiation fields (§3.3) |
| **S → R** | `updateRequired` | **Required** | Displays clear update prompt if protocol floor ever rises |
| **S → R** | `pong` | **Required** | `{type:"pong", t, mt}` |
| **S → R** | `ping` | **Required** | Health metrics (`drops`, `encDrops`, `netDrops`, `pending`, `inp50`, `inp95`, `capFps`) |
| **S → R** | `cursor` | **Required** | Hardware cursor coordinates & visibility (`x`, `y`, `v`, `s`) over the encrypted stream |
| **S → R** | `cursorImg` | **Required** | Cursor sprite (`nw`, `nh`, `ax`, `ay`, base64 `png`) over the encrypted stream |

### 3.3 Backward-Compatible Sidecarchy Extensions (Within `pv = 3`)

OpenDisplay `pv = 3` specifies that **unknown fields on known JSON messages MUST be ignored** (`src/wire/msg.rs:3`). This lets Sidecarchy negotiate extra capabilities cleanly without breaking USB compatibility with stock OpenDisplay:

- **Optional `hello` fields (Sidecarchy iPad → `opendisplay-hypr`):**
  ```json
  {
    "type": "hello",
    "pixelsWide": 2732,
    "pixelsHigh": 2048,
    "scale": 2.0,
    "device": "iPad",
    "id": "e91b42a0-...",
    "pv": 3,
    "app": "sidecarchy-ipad",
    "appVersion": "0.1.0",
    "codecs": ["h264"],
    "maxFps": 60
  }
  ```
  - Phase 2 adds `"hevc"` to `codecs` and `maxFps: 120` on ProMotion iPads.
  - `cursorPort` is **never** sent on TLS sessions.
- **Optional `welcome` fields (`opendisplay-hypr` → Sidecarchy iPad):**
  ```json
  {
    "type": "welcome",
    "pv": 3,
    "min": 1,
    "codec": "h264",
    "senderId": "7f3a1c8e-..."
  }
  ```
- **Future `pv = 4` evolution (Phase 3, out of scope for Phase 1):**
  - Replace the `pv = 3` heuristic demux (`src/wire/demux.rs`) with an explicit 1-byte channel prefix (`0x01` JSON control, `0x02` H.264, `0x03` HEVC, `0x04` Opus audio). `src/wire/mod.rs` already isolates `classify()` for this transition.

---

## 4. iPadOS Receiver Architecture

### 4.1 High-Level Component Diagram

```mermaid
flowchart LR
    subgraph Net["Transport & Security Layer"]
        WIFI["NWListener :9443<br/>TLS 1.3 mTLS + ALPN<br/>_sidecarchy._tcp"]
        USB["NWListener 127.0.0.1:9000<br/>Loopback-only usbmuxd<br/>(No Bonjour)"]
        PAIR["PairingService<br/>QR Camera / 6-digit SAS<br/>ALPN sidecarchy-pair/1"]
        KEY["IdentityStore<br/>Keychain P-256 + Secure Enclave<br/>Paired SPKI Pins"]
    end

    subgraph Core["Session & Media Pipeline"]
        FRAME["WireFramer<br/>u32 BE framing + pv-3 demux"]
        SESS["SessionController<br/>hello/welcome, ping, kf, sleep"]
        DEC["VideoDecoder<br/>VideoToolbox H.264 (Phase 2: HEVC)<br/>RealTime + IOSurface"]
        MAIL["Latest-Frame Mailbox<br/>(1-slot drop-stale)"]
    end

    subgraph UI["Presentation & Input"]
        METAL["MetalDisplayView<br/>CAMetalLayer YCbCr->RGB<br/>+ Hardware Cursor Composite"]
        INPUT["InputCaptureView<br/>Touch, 2-Finger Scroll,<br/>Apple Pencil + Hover"]
        HUD["SwiftUI Shell & HUD<br/>Pairing Sheet, Paired Hosts,<br/>TLS Lock & Telemetry Overlay"]
    end

    KEY <--> WIFI
    KEY <--> PAIR
    WIFI --> FRAME
    USB --> FRAME
    FRAME --> SESS
    FRAME --> DEC
    DEC --> MAIL --> METAL
    SESS <--> METAL
    INPUT --> SESS
    SESS --> FRAME
    SESS --> HUD
    PAIR --> HUD
```

### 4.2 Core Modules (Swift 6, iPadOS 17.0+, Zero Third-Party Dependencies)

| Module | Apple Frameworks | Responsibilities |
|---|---|---|
| `IdentityStore` | `Security`, `CryptoKit` | Creates/loads non-exportable P-256 private key (Secure Enclave when available), generates self-signed X.509 DER cert (`SecIdentity`), computes SHA-256 SPKI fingerprints, manages Keychain CRUD for paired Linux senders. |
| `PairingService` | `Network`, `VisionKit` (`DataScannerViewController`), `CryptoKit` | Scans `sidecarchy://pair?...` QR codes, opens ephemeral TLS 1.3 client to host pinning `sfp` from QR, sends `pairCommit`, handles 6-digit SAS fallback (`TLS-Exporter` / `sec_protocol_metadata_create_secret`), surfaces confirmation UI. |
| `TransportServer` | `Network` | Manages two strictly isolated `NWListener` instances: (1) **Wi-Fi TLS listener** on `:9443` with `TLSv13`, ALPN `sidecarchy-od/3`, `peer_authentication_required(true)`, `verify_block` enforcing exact SPKI pin match, advertising `_sidecarchy._tcp`; (2) **USB loopback listener** bound strictly to `127.0.0.1:9000` (and `::1:9000` if needed) with **no Bonjour service** and **no LAN reachability**. Enforces single active streaming session (cleanly closes stale connection if same paired sender reconnects). |
| `WireFramer` | `Foundation`, `Network` | Incremental length-prefixed reader/writer (`[u32 BE][payload]`), enforces `1..=16 MiB` inbound / `1..=1 MiB - 1` outbound caps, classifies JSON control vs video per §3.1, strips optional `{"cap","snd"}` telemetry prefix. |
| `SessionController` | `Foundation`, `Combine` / `@Observable` | Drives `hello`/`welcome`, 2 s `ping`/RTT clock, 1 Hz `stats` emission, 300 ms debounced resize/rotation re-`hello`, automatic `kf` request on decode error or discontinuity, and `sleeping`/`closing` transitions. |
| `VideoDecoder` | `VideoToolbox`, `CoreMedia`, `CoreVideo` | Splits Annex B NALUs, caches `SPS`/`PPS` into `CMVideoFormatDescriptionCreateFromH264ParameterSets`, converts NALUs to 4-byte AVCC length-prefixed `CMBlockBuffer`, decodes via `VTDecompressionSession` with `RealTime = true` into `IOSurface`-backed `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` (or `VideoRange` matching VUI color range) Metal-compatible `CVPixelBuffer`s. On decode error, drops frames until next IDR and requests `kf`. |
| `MetalDisplayView` | `Metal`, `MetalKit`, `QuartzCore`, `CoreVideo` | `CAMetalLayer` backed by `CVMetalTextureCache` (zero-copy `r8Unorm` Y + `rg8Unorm` CbCr textures). Single-slot latest-frame mailbox prevents decoder/queue lag buildup. Fragment shader performs BT.709 YCbCr→RGB conversion and composites the hardware cursor sprite (`cursor`/`cursorImg`) directly on GPU so cursor motion stays crisp between video frames. |
| `InputCaptureView` | `UIKit` | Captures direct finger touches (`began`/`moved`/`ended`/`cancelled`), two-finger pan (`scroll` with video-pixel deltas), and Apple Pencil (`down`/`move`/`up`/`hover` + `proximity`, including `force`, `azimuthAngle`, `altitudeAngle`). Projects touch coordinates through the exact Metal viewport aspect-fit rect into normalized `[0..1]` video coordinates. |
| `AppShell & DiagnosticsHUD` | `SwiftUI` | Idle screen (USB ready + Wi-Fi encrypted ready status + "Scan QR to Pair Computer" button + paired computers list with unpair), full-screen live canvas, and toggleable diagnostics pill (3-finger tap) displaying `Wi-Fi · TLS 1.3` lock badge vs `USB-C`, host name + short fingerprint, resolution/scale, decode FPS, RTT ms, and drop counters. |

### 4.3 iPadOS Lifecycle, Full-Screen Behavior, and Platform Constraints

- **Edge-to-edge display:** `prefersStatusBarHidden = true`, `prefersHomeIndicatorAutoHidden = true`, `preferredScreenEdgesDeferringSystemGestures = .all`, and `UIApplication.shared.isIdleTimerDisabled = true` while streaming.
- **Orientation, Split View, & Stage Manager:** Observes `UIView.layoutSubviews` / `traitCollection` pixel dimensions (`bounds.size * displayScale`), debounces `300 ms`, and sends a new `hello` with updated `pixelsWide`, `pixelsHigh`, and `scale`. Hyprland resizes the virtual output cleanly in place.
- **Backgrounding & Lock Screen Recovery:**
  - iPadOS suspends listening sockets shortly after backgrounding or locking the screen.
  - On `sceneWillResignActive` / `sceneDidEnterBackground`: immediately sends `{"type":"sleeping"}` (so `opendisplay-hypr` parks Hyprland workspaces and removes the headless output instead of stranding windows on a dead monitor) and pauses Metal rendering.
  - On `sceneDidBecomeActive`: restarts `NWListener` if suspended, resets the `VTDecompressionSession` cleanly, accepts the sender's fresh mTLS reconnect handshake, sends `hello` + `kf`, and Hyprland restores parked workspaces onto the iPad automatically.
- **Required iPadOS `Info.plist` & Entitlements:**
  - `NSLocalNetworkUsageDescription` — explains encrypted LAN display discovery (`_sidecarchy._tcp`).
  - `NSBonjourServices` — `["_sidecarchy._tcp"]`.
  - `NSCameraUsageDescription` — explains QR code scanning for pairing with an Omarchy/Hyprland computer.
  - `UIApplicationSupportsIndirectInputEvents` — supports trackpad/mouse passthrough if needed later.
  - Note: Does **not** require private entitlements or MFi certification (`usbmuxd` connects to loopback port `9000` over standard iOS USB tunneling, identical to existing App Store USB display apps).

---

## 5. Required Changes to `opendisplay-hypr` and `dev.shuv.sidecarchy`

### 5.1 Backend Changes (`opendisplay-hypr`)

| Area / File | Change |
|---|---|
| **`src/transport/tls.rs`** (evolve from PR #9) | Upgrade from single-CA + IP-SAN verification to a custom `rustls::client::danger::ServerCertVerifier` verifying TLS 1.3 handshake signature + exact 32-byte `SHA-256(SPKI)` pin loaded from `paired.json` (while optionally retaining `--wifi-ca` / PEM flags for advanced/CI workflows). Switch ALPN to `sidecarchy-od/3` (pending Decision #3). Keep `TLS13` only, `Resumption::disabled()`, `RequiredClientAuth`, `O_NOFOLLOW \| O_NONBLOCK`, `chmod 600` + UID checks. |
| **New `src/pairing/` module** | Manage `$XDG_CONFIG_HOME/sidecarchy/identity/` (`0700`, `key.pem` `0600`) and `paired.json` (`0600`, atomic writes). Implement CLI subcommands: `opendisplay-hypr pair --qr --json` (120 s ephemeral TLS pairing listener on `sidecarchy-pair/1`, emits QR URI + matrix/code + fingerprint JSON, awaits approval), `pair --sas <target> --json`, `pair --list --json`, `pair --revoke <receiver_id> --json`, `pair --set-host <receiver_id> <ip-or-host>`. |
| **`src/transport/mdns.rs` & `--list --json`** | Browse **`_sidecarchy._tcp` ONLY** (never `_opensidecar._tcp`!). Join discovered entries against `paired.json` by `id` / `fp` prefix and emit Wi-Fi rows with `{ paired: bool, encrypted: true, fp_prefix, addresses, port }`. Also include offline/Tailscale paired devices that have a configured `manual_host`. Never emit an unencrypted Wi-Fi row. |
| **`src/control.rs` & `docs/CONTROL-PROTOCOL.md`** | Advertise `features: ["usb", "wifi-mtls"]` (intentionally **never** legacy `"wifi"` so older plugin versions cannot treat it as plaintext Wi-Fi and reviewers see an unambiguous encrypted-only contract). Add `receiver.security: { "mode": "tls13-mtls", "peer_fp": "sha256:..." }` (or `"mode": "usb-usbmuxd"` for USB) to `state`. Add terminal `ended` reasons: `tls_auth_failed`, `peer_not_paired`, `alpn_mismatch`. Keep `--usb-only` working cleanly. |
| **`src/main.rs` & `src/session.rs`** | Accept `--transport=wifi --paired-id=<receiver_id> [--host=<ip>] [--port=<port>]`. Refuse launch immediately if `paired_id` is absent from `paired.json`. Enforce `hello.id == paired.id` post-TLS before creating any Hyprland output. Ignore `hello.cursor_port` on Wi-Fi sessions. Never fall back from USB to Wi-Fi or from TLS to plaintext on any error or reconnect. |
| **`packaging/arch/PKGBUILD`** | Address `HANCORE-linux`'s non-blocking note from `#16510`: pin `source` to `#commit=<full_sha>` for release builds instead of mutable `#tag=`. |

### 5.2 Omarchy Plugin Changes (`dev.shuv.sidecarchy`)

| Area / File | Change |
|---|---|
| **`lib/Model.js`** | Update capability check: require `"usb"` and **still reject legacy `"wifi"`**; enable Wi-Fi UI **only** when `"wifi-mtls"` is present in `hello.features` and `--capabilities --json`. Update `parseList` to validate `paired` (`bool`) and `encrypted === true` on Wi-Fi rows (drop any Wi-Fi row without `encrypted === true`). Update `buildLaunchArgv`: for `transport === "wifi"`, require `row.paired === true && row.encrypted === true`, emit `--transport=wifi --paired-id=<id>` (plus validated `--host`/`--port`), and never pass plaintext options. Validate `receiver.security` in `sanitizeState`. |
| **`Service.qml`** | Add pairing lifecycle helpers (`startQrPairing()`, `confirmPairing()`, `cancelPairing()`, `revokePairedReceiver(id)`, `setManualHost(id, host)`) talking to bounded one-shot `opendisplay-hypr pair ... --json` commands via `lib/OneShot.qml` (keeping strict UTF-8 line caps and `Text.PlainText` sanitization). |
| **`ui/DeviceList.qml` & `ui/PanelContent.qml`** | Keep USB-C iPads listed first and default. Show paired Wi-Fi iPads with a clear **Encrypted Wi-Fi (`TLS 1.3`)** badge (`󰌾`) and short fingerprint tooltip; show discovered unpaired `_sidecarchy._tcp` iPads with a **"Pair…"** action only (never "Connect"). Show active session security badge (`USB-C` or `Wi-Fi · TLS 1.3`). Add **"Pair Wi-Fi iPad"** button and **"Unpair"** / **"Manual IP (Tailscale)"** controls. |
| **New `ui/PairingSheet.qml`** | Renders QR code directly from the boolean matrix returned by `opendisplay-hypr pair --qr --json` using pure QML `Canvas` (zero external deps, respects Omarchy theme contrast), displays countdown timer, 8-char fingerprint / 6-digit SAS confirmation prompt, and Approve/Cancel buttons. |
| **Static & UI tests (`tests/plugin/`)** | Add unit tests in `model.test.cjs` proving: legacy `"wifi"` capability is still rejected; unpaired or `encrypted !== true` Wi-Fi rows cannot build a launch argv; `buildLaunchArgv` never mixes USB fallback into Wi-Fi; `tls_auth_failed` / `peer_not_paired` produce clear end notices. Add UI tests in `run_ui.sh` and preview states for encrypted Wi-Fi & pairing sheet. |

### 5.3 Omarchy Marketplace Re-Review Proof Matrix

Before submitting a `[Verify]:` update to `omacom/omarchy-plugin-marketplace` to re-enable Wi-Fi on `dev.shuv.sidecarchy`, the PR must include automated test + physical QA evidence for every item below:

1. **Automated Rust integration suite (`tests/tls_transport.rs`):**
   - Paired mTLS H.264 + `hello`/`welcome` + `ping`/`pong` + `touch`/`pencil` end-to-end pass.
   - Wrong SPKI pin rejected (`tls_auth_failed`).
   - Missing client authentication request from peer rejected.
   - Unpaired / revoked sender rejected by receiver.
   - Wrong ALPN or missing ALPN rejected.
   - TLS 1.2 downgrade attempt rejected.
   - Plaintext TCP peer on initial connect AND on reconnect rejected (no fallback).
   - Unpaired `--paired-id` rejected before any network dial (`peer_not_paired`).
   - Sender private key with `chmod 0644` or symlink rejected (`O_NOFOLLOW`, mode check).
   - `hello.cursor_port` ignored on Wi-Fi (zero UDP packets sent).
2. **Automated plugin tests (`tests/plugin/`):**
   - Legacy `"wifi"` feature rejected; `"wifi-mtls"` required.
   - Unpaired or unencrypted Wi-Fi list rows cannot launch.
   - Zero USB→Wi-Fi fallback path anywhere in `Service.qml` or `lib/Model.js`.
3. **Physical hardware QA (MacBook running Omarchy + physical iPad):**
   - Fresh QR pairing over LAN Wi-Fi + fingerprint verification.
   - 60 fps H.264 streaming, touch, two-finger scroll, and Apple Pencil input over Wi-Fi.
   - Lock/unlock sleep & wake reconnect (confirming fresh TLS 1.3 handshake in logs).
   - Revoke/unpair on iPad → confirm immediate disconnect & handshake rejection on retry.
   - Packet capture (`tcpdump` / `tshark`) spot-check confirming only TLS 1.3 application data on port `9443` and zero plaintext traffic on port `9000` over Wi-Fi.

---

## 6. Phased Roadmap, Test Plan, and Open Decisions

### 6.1 Phased Roadmap

| Phase | Scope | Exit Criteria |
|---|---|---|
| **Phase 0: Spec Sign-Off & Repo Bootstrap** | Resolve open decisions (§6.2), create `shuv1337/sidecarchy-ipad` repo, publish cross-language pairing & SPKI test vectors (JSON + DER certs). | Signed-off spec; empty XcodeGen/SwiftUI project builds cleanly on iPadOS 17+. |
| **Phase 1: MVP — Encrypted Wi-Fi + USB Receiver & Updated Plugin** | Clean-room Sidecarchy iPad app (TLS 1.3 mTLS `:9443`, loopback USB `:9000`, `_sidecarchy._tcp`, QR + 6-digit SAS pairing, VideoToolbox H.264, Metal YCbCr + cursor, touch/scroll/Pencil, diagnostics HUD); `opendisplay-hypr` SPKI-pinned mTLS + `pair` CLI + `wifi-mtls`; `dev.shuv.sidecarchy` pairing UI + encrypted-only Wi-Fi gate; TestFlight build. | All automated tests + §5.3 Marketplace proof matrix + physical MacBook/iPad QA pass; `shuv1337/sidecarchy#6` closed; Omarchy Marketplace re-verified with encrypted Wi-Fi enabled. |
| **Phase 2: Bandwidth, ProMotion & Convenience** | HEVC (H.265) hardware encode/decode (~35–45% lower Wi-Fi bitrate), ProMotion 120 Hz, 1-tap USB-assisted Wi-Fi pairing, polished Tailscale direct-IP UX, public App Store submission. | Verified HEVC + 120 Hz on iPad Pro; App Store release live. |
| **Phase 3: Protocol v4 & Expanded Features** | Typed binary framing (`pv = 4`), optional QUIC (`NWProtocolQUIC` + `quinn`) for zero HoL blocking & roaming, low-latency Opus audio streaming, Wayland `zwp_tablet_v2` pressure/tilt, clipboard/keyboard sync. | `pv = 4` interop tests pass while keeping `pv = 3` USB compatibility. |

### 6.2 Open Decisions for Approval Before Implementation

| # | Decision | Options | Recommendation |
|---|---|---|---|
| **D1** | **iPad repo & license** | (a) Separate `shuv1337/sidecarchy-ipad` under MIT/Apache-2.0, (b) Separate repo proprietary/all-rights-reserved, (c) Monorepo subdirectory | **(a) Separate `shuv1337/sidecarchy-ipad` under MIT or Apache-2.0** — clean GPLv3 boundary, full copyright ownership for App Store, open for community trust & auditing. |
| **D2** | **App distribution & pricing** | (a) TestFlight first → free App Store release, (b) TestFlight → paid App Store release, (c) Sideload/TestFlight only | **(a) TestFlight for Phase 1 QA → free App Store release** (matches Sidecarchy's frictionless Omarchy onboarding). |
| **D3** | **TLS ALPN identifier** | (a) `sidecarchy-od/3` (distinct from stock OpenDisplay), (b) `opendisplay/3` (matches draft PR #9) | **(a) `sidecarchy-od/3`** — avoids claiming an upstream ALPN before upstream `peetzweg/opendisplay#16` finalizes its own spec, and guarantees zero cross-app confusion. |
| **D4** | **Certificate verification model** | (a) Pinned self-signed P-256 SPKI fingerprints (no CA, survives DHCP/Tailscale IP churn), (b) Per-pairing private CA + IP/DNS SAN (draft PR #9 model) | **(a) Pinned P-256 SPKI fingerprints** — drastically simpler UX (no IP SAN expiry on DHCP changes or Tailscale), native iPadOS Secure Enclave `SecIdentity`, stronger than a CA. |
| **D5** | **USB port `9000` security mode** | (a) Loopback-only `127.0.0.1:9000` plaintext over `usbmuxd` (compatible with both `opendisplay-hypr` v0.1.2 and stock OpenDisplay over USB), (b) Require TLS on USB too | **(a) Loopback-only `127.0.0.1:9000` over `usbmuxd`** — physically isolated from Wi-Fi/LAN, zero regression for existing USB users, and instant interoperability. |
| **D6** | **Phase 1 codec & audio scope** | (a) H.264 only in Phase 1, HEVC in Phase 2, Audio in Phase 3; (b) Include HEVC in Phase 1 | **(a) H.264 only in Phase 1** — `opendisplay-hypr` already ships rock-solid NVENC/x264 H.264, getting encrypted Wi-Fi onto the Omarchy Marketplace fastest. |
| **D7** | **Minimum iPadOS deployment target** | (a) iPadOS 17.0+, (b) iPadOS 16.0+ | **(a) iPadOS 17.0+** — modern `@Observable` SwiftUI, `VisionKit` `DataScannerViewController`, clean Metal/ProMotion APIs, covers virtually all USB-C / Apple Pencil iPads. |
