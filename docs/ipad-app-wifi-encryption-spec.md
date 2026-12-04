# Sidecarchy iPad Receiver & Encrypted Wi-Fi Architecture Specification (Rev 3)

**TL;DR:** Build an independent Swift/Metal/VideoToolbox iPadOS receiver speaking OpenDisplay protocol v3 over **mandatory TLS 1.3 mTLS** (pinned P-256 SPKI keys, zero inbound pairing or streaming TCP listeners on Linux, zero plaintext Wi-Fi listener on iPad) alongside loopback-only USB-C (`127.0.0.1:9000`), so `dev.shuv.sidecarchy` and `opendisplay-hypr` can safely re-enable Wi-Fi on the Omarchy Marketplace.

> **Status:** Draft Specification — Revision 3 (design only; no app code written yet)  
> **Tracks:** [shuv1337/sidecarchy#6](https://github.com/shuv1337/sidecarchy/issues/6) · Draft backend baseline: [PR #9 (`sidecarchy/wifi-mtls`)](https://github.com/shuv1337/sidecarchy/pull/9) · Marketplace review: [omacom/omarchy-plugin-marketplace#16510](https://github.com/omacom/omarchy-plugin-marketplace/issues/16510)

---

## Table of Contents

1. [Context, Goals, and Independent-Implementation Boundary](#1-context-goals-and-independent-implementation-boundary)
2. [Wi-Fi Transport Security, Pairing Protocol, and Trust Store](#2-wi-fi-transport-security-pairing-protocol-and-trust-store)
3. [Wire Protocol Compatibility, Color/Cursor Contract, and Extensions](#3-wire-protocol-compatibility-colorcursor-contract-and-extensions)
4. [iPadOS Receiver Architecture](#4-ipados-receiver-architecture)
5. [Required Changes to `opendisplay-hypr` and `dev.shuv.sidecarchy`](#5-required-changes-to-opendisplay-hypr-and-devshuvsidecarchy)
6. [Phased Roadmap, Proof Matrix, and Open Decisions](#6-phased-roadmap-proof-matrix-and-open-decisions)

---

## 1. Context, Goals, and Independent-Implementation Boundary

### 1.1 Problem Statement

Sidecarchy (`dev.shuv.sidecarchy` + `opendisplay-hypr`) currently ships **wired USB-C only** (`v0.1.2`). During Omarchy Marketplace review (`omacom/omarchy-plugin-marketplace#16510`), cleartext Wi-Fi streaming and automatic USB-to-Wi-Fi fallback were flagged as a Medium security finding because display pixels and touch/control traffic crossed the local network without transport confidentiality or integrity.

The stock third-party [OpenDisplay](https://github.com/peetzweg/opendisplay) iPad app (`com.peetzweg.opensidecar.ios`, `GPL-3.0`) currently listens in plaintext on LAN TCP port `9000` (tracked upstream in `peetzweg/opendisplay#16`). Even though draft PR #9 (`sidecarchy/wifi-mtls`) prototyped a TLS 1.3 dialer in `opendisplay-hypr`, we cannot safely ship Wi-Fi on the Omarchy Marketplace until:

1. A compatible iPad receiver terminates TLS 1.3 mutual authentication natively and **never opens a plaintext Wi-Fi listener**.
2. Pairing works out of the box behind Omarchy's default `ufw` firewall (`default deny incoming`), requires zero manual `openssl` commands, and resists active LAN MITM attacks.
3. End-to-end automated rejection tests and physical MacBook/iPad QA pass cleanly.

### 1.2 Goals

- **Independent Swift/Metal/VideoToolbox iPadOS receiver** speaking OpenDisplay protocol v3 over **mandatory TLS 1.3 mTLS on Wi-Fi** and **loopback-only USB (`usbmuxd`)**.
- **Zero inbound TCP listeners on Linux:** `opendisplay-hypr` **only ever dials outbound TCP+TLS** — neither pairing nor streaming opens an inbound TCP listening port on Linux (in-process mDNS in `src/transport/mdns.rs:103` binds UDP only for multicast discovery), working cleanly with Omarchy's default `ufw` firewall and giving Marketplace reviewers an airtight network posture.
- **Marketplace-grade fail-closed security:** USB stays default with zero automatic Wi-Fi fallback; Wi-Fi uses one single trust policy (paired ID + exact stored leaf SPKI pin, zero CA/manual-PEM fallback in production); every auth, pin, ALPN, downgrade, or reconnect failure aborts immediately.
- **Native iPadOS video & input pipeline:** Hardware VideoToolbox H.264 decode → 1-slot latest-decoded-frame mailbox → zero-copy `CVMetalTextureCache` / `CAMetalLayer` presentation with accurate color-space handling, edge-to-edge display, touch, two-finger scroll, and Apple Pencil input.
- **Backward compatibility on USB-C:** `opendisplay-hypr` continues to drive both stock OpenDisplay for iPad and our iPad receiver over wired USB-C (`usbmuxd` port `9000`).

### 1.3 Non-Goals (Phase 1)

- Supporting plaintext Wi-Fi to stock OpenDisplay receivers (explicitly forbidden).
- Opening any inbound pairing or streaming TCP listening socket on the Linux host.
- Unreviewed or 6-digit plain `TLS-Exporter` SAS pairing (explicitly removed from Phase 1; see §2.3).
- Separate `cursorImg` sprite streaming (Phase 1 uses the embedded compositor cursor already produced by `src/runtime.rs:484`; deferred to Phase 2).
- HEVC (H.265), ProMotion 120 Hz, USB-assisted Wi-Fi pairing, Opus audio, QUIC, clipboard sync, or virtual keyboard injection in Phase 1 (scoped to Phases 2–3).

### 1.4 Licensing, Trademark, and Independent-Implementation Provenance

| Boundary | Policy |
|---|---|
| **Repository separation** | Dedicated repository (recommended: `shuv1337/sidecarchy-ipad`) strictly separate from `shuv1337/sidecarchy` (`GPL-3.0-only`). |
| **Independent-implementation provenance** | Implement all Swift/Metal/UIKit code independently from an **owner-authored, facts-only, permissively licensed `WIRE-PROTOCOL.md`** (derived from our own `src/wire/` framing/message definitions) plus Apple public SDK docs. Maintain a `PROVENANCE.md` log in the iPad repo. **Hard engineering rule:** contributors and AI agents working on the iPad repository MUST NOT open, read, copy, or adapt `peetzweg/opendisplay`'s `iOS/`, `Shared/`, or `Mac/` source files. |
| **Copyright & App Store eligibility** | Project owner retains 100% copyright of `sidecarchy-ipad` (permissive MIT/Apache-2.0 or proprietary), avoiding the GPLv3-vs-App-Store-DRM restriction that blocks third-party GPLv3 forks from App Store distribution. |
| **Apple `Sidecar®` trademark** | **"Sidecar®"** is an Apple registered trademark (US Reg. 7287273). The **App Store display name MUST NOT contain "Sidecar"** (see Open Decision **D0** in §6.3; e.g., `OmaPad`, `HyprPad`, or `DeskPane`). Internal service identifiers (`_sidecarchy._tcp`, `_sidecarchy-pair._tcp`) and the Omarchy plugin ID (`dev.shuv.sidecarchy`) remain unaffected. |
| **Zero third-party iPadOS packages** | Phase 1 uses only Apple system frameworks (`Network`, `Security`, `CryptoKit`, `VideoToolbox`, `CoreMedia`, `CoreVideo`, `Metal`, `QuartzCore`, `SwiftUI`, `UIKit`, `VisionKit`). |

### 1.5 Dual-Mode Transport Compatibility Contract

| Transport | Stock OpenDisplay iPad | Our iPad Receiver | Security & Isolation Model |
|---|---|---|---|
| **USB-C (`usbmuxd`, port `9000`)** | Supported (default) | Supported (default) | Physical USB cable + iOS `lockdownd` host trust. Our iPad receiver binds port `9000` strictly to **loopback (`127.0.0.1:9000`, `requiredInterfaceType = .loopback`)**, fails closed on bind conflict (e.g., if stock OpenDisplay is open), and never advertises port `9000` over Bonjour. |
| **Wi-Fi (TCP port `9443`)** | **Rejected / Not discovered** | **Supported (explicit opt-in)** | Mandatory TLS 1.3 mTLS with exact leaf SPKI pinning, ALPN `sidecarchy-od/3`, disabled resumption, zero plaintext Wi-Fi listener, zero UDP side-channel. Default-off Wi-Fi receive toggle on iPad until paired and enabled. |

---

## 2. Wi-Fi Transport Security, Pairing Protocol, and Trust Store

### 2.1 Transport Protocol Comparison

| Criterion | Option A: TLS 1.3 mTLS over TCP (`Network.framework` + `tokio-rustls`) **[Recommended]** | Option B: Noise (`Noise_IK`/`Noise_XX`) + AEAD over TCP | Option C: QUIC (`NWProtocolQUIC` + `quinn`) |
|---|---|---|---|
| **iPadOS native support** | First-class (`NWProtocolTLS`, BoringSSL, hardware AES-GCM / ChaCha20-Poly1305, Keychain/Secure Enclave P-256 `SecIdentity`) | Requires custom framing, nonce/rekey, and handshake state machine over `CryptoKit` | Native (`NWProtocolQUIC`), larger edge-case surface |
| **Linux Rust support** | Mature (`tokio-rustls` + `ring` / `aws-lc-rs`), directly builds on PR #9 | Mature (`snow`), custom wire framing | Mature (`quinn`), heavier crate graph |
| **High-bitrate CPU/latency overhead** | ~1–2% CPU at 18–50 Mbps (ARMv8 Crypto / AES-NI); 1-RTT TLS 1.3 handshake | Comparable AEAD cost | Slightly higher userspace UDP/CC CPU |
| **LAN / hotspot / Tailscale reliability** | TCP works everywhere | TCP works everywhere | UDP occasionally throttled or blocked on restricted Wi-Fi |
| **Marketplace auditability** | **Highest** — standard RFC 8446 TLS 1.3 mTLS | Custom crypto transport raises review friction | Good, larger protocol delta |
| **Verdict** | **Phase 1 choice** | Reject | **Defer to Phase 3 (`pv = 4`)** |

### 2.2 Cryptographic Identity, Exact Certificate Profile, and TLS 1.3 Parameters

#### Exact SPKI Fingerprint Definition

Both endpoints identify peers exclusively by the **SHA-256 digest of the complete ASN.1 DER `SubjectPublicKeyInfo` (`SPKI`)** of the peer's P-256 leaf certificate:

- For NIST P-256 (`secp256r1` / `prime256v1`) uncompressed public keys (`0x04 || X(32) || Y(32)`), DER `SubjectPublicKeyInfo` is always **91 bytes**: a fixed 26-byte ASN.1 prefix `3059301306072a8648ce3d020106082a8648ce3d030107034200` followed by the 65-byte uncompressed SEC1 public key point.
- `spki_sha256 = SHA-256(spki_der_91_bytes)` (32 bytes, serialized as unpadded `base64url` in JSON/QR and formatted as uppercase hex chunks `ABCD-EF01-...` for human verification).
- Phase 0 publishes cross-language test vectors confirming identical `spki_sha256` output from Swift (`Security` + `CryptoKit`) and Rust (`x509-parser` + `sha2`).

#### Strict Self-Signed X.509 v3 Certificate Profile

To ensure 100% interoperability between Apple `Network.framework` (`SecIdentity` / BoringSSL) and `rustls` / `rustls-webpki`:

- **Key algorithm:** ECDSA P-256 (`kSecAttrKeyTypeECSECPrimeRandom` 256-bit on iPadOS; P-256 PKCS#8 on Linux). `SecIdentity` on iPadOS supports P-256 natively (and Secure Enclave where available), whereas Ed25519 X.509 is not supported by `SecIdentity`.
- **X.509 v3 fields (strict `rustls-webpki` profile):**
  - `version`: v3 (`2`)
  - `serialNumber`: random positive 16-byte integer (MSB cleared, non-zero)
  - `signatureAlgorithm`: `ecdsa-with-SHA256` (`1.2.840.10045.4.3.2`)
  - `validity`: `notBefore = 250101000000Z` (ASN.1 **UTCTime**, required by RFC 5280 for years through 2049), `notAfter = 99991231235959Z` (ASN.1 **GeneralizedTime** no-expiration sentinel — paired keys never silently expire)
  - `BasicConstraints`: `CA = FALSE` (critical)
  - `KeyUsage`: `digitalSignature` (critical)
  - `ExtendedKeyUsage`: `serverAuth`, `clientAuth`
  - `SubjectAltName`: `DNS:<device_id>.sidecarchy.local`
- **No chain / date evaluation:** Neither endpoint ever calls `SecTrustEvaluate*`, loads system/public CAs, or checks certificate validity dates. Authentication consists strictly of:
  1. Verifying exact leaf `SHA-256(DER(SPKI)) == expected_pin` in constant time, and
  2. Completing TLS 1.3 `CertificateVerify` signature verification (proving possession of the pinned P-256 private key).
- **Device ID binding:** Derive `device_id` deterministically from `SPKI` (`UUID` formatted from `SHA-256("sidecarchy-id-v1" || spki_der)[0..16]`) or store `device_id` atomically in Keychain alongside the keypair. **Recommended:** deterministic derivation from `SPKI` so an app reinstall or `UserDefaults` reset can never desync `receiver_id` from the Keychain keypair!
- **iPad Keychain & Secure Enclave fallback:** Attempt Secure Enclave P-256 key creation (`kSecAttrTokenIDSecureEnclave`, `kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`) + `kSecClassIdentity` binding first; if Secure Enclave `SecIdentity` lookup fails on a device/OS version (tested in the Phase 0 physical-iPad spike), fall back cleanly to a non-exportable software Keychain P-256 key (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never synced to iCloud Keychain).

#### Mandatory TLS 1.3 Session Parameters (Streaming & Pairing)

| Parameter | Linux Sender (`tokio-rustls`) | iPad Receiver (`NWProtocolTLS`) |
|---|---|---|
| **TLS version** | TLS 1.3 ONLY (`&[&rustls::version::TLS13]`); `verify_tls12_signature` unconditionally returns `Err` | `min = .TLSv13`, `max = .TLSv13` |
| **Cipher suites** | TLS 1.3 defaults (`AES_256_GCM_SHA384`, `AES_128_GCM_SHA256`, `CHACHA20_POLY1305_SHA256`) | BoringSSL TLS 1.3 defaults |
| **Signature scheme** | Restricted strictly to `SignatureScheme::ECDSA_NISTP256_SHA256` | ECDSA P-256 SHA-256 |
| **SNI (`ServerName`)** | **`config.enable_sni = false`** (never leaks device ID in cleartext `ClientHello` SNI on Wi-Fi) | Ignored; auth is bound strictly to pinned SPKI |
| **ALPN (mandatory on BOTH sides)** | Streaming: `sidecarchy-od/3`; Pairing: `sidecarchy-pair/1`. Post-handshake MUST check `alpn_protocol() == Some(expected)` | Streaming: `sidecarchy-od/3`; Pairing: `sidecarchy-pair/1`. Post-handshake MUST check `sec_protocol_metadata_get_negotiated_protocol(meta) == expected`; **absent or mismatched ALPN MUST close immediately!** |
| **Server authentication** | `dangerous().with_custom_certificate_verifier(PinnedSpkiVerifier)`: checks exact `SHA-256(spki_der)` in constant time (`subtle::ConstantTimeEq`) and delegates TLS 1.3 signature check to `rustls::crypto::verify_tls13_signature`. Zero CA trust store. | Presents Keychain `SecIdentity` |
| **Client authentication** | Mandatory: presents sender `CertifiedKey` via a custom `ResolvesClientCert` wrapper that records whether the server requested a client cert (verified post-handshake; aborts if not requested) | `sec_protocol_options_set_peer_authentication_required(true)` + `sec_protocol_options_set_verify_block` verifying exact leaf `SHA-256(spki_der)` against `IdentityStore` (streaming) or `QR.sfp` (pairing) |
| **Resumption / 0-RTT** | Disabled (`Resumption::disabled()`) | Disabled (`tls_resumption_enabled(false)`, `tls_tickets_enabled(false)`) |

### 2.3 First-Time Pairing Protocol (Outbound-Only Linux QR Ceremony)

#### Why Linux Opens Zero Inbound Pairing or Streaming TCP Listeners

Stock Omarchy enforces **`ufw default deny incoming`** (allowing only LocalSend `53317` and mDNS `5353`). If Linux opened a pairing TCP listener, iPad→Linux pairing connections would silently time out unless users manually punched firewall holes.

Instead, **Linux displays the QR code, the iPad opens a short-lived pairing listener on a separate ephemeral port, and Linux dials OUT**. This works through stock `ufw` with zero firewall changes and gives Omarchy Marketplace reviewers an exact, verifiable guarantee: **zero inbound pairing or streaming TCP listeners on Linux** (in-process mDNS in `src/transport/mdns.rs:103` binds UDP only for multicast discovery).

#### Why 6-Digit Plain `TLS-Exporter` SAS Is Removed from Phase 1

Plain 6-digit truncation of `TLS-Exporter` has no commit-before-reveal binding: an active LAN MITM can brute-force 10⁶ `ServerHello.random` values offline in seconds to match the displayed 6-digit code. It also risked reusing port `:9443` (violating S4). Because Omarchy hosts always have a display (showing a QR code) and camera-less iPads are covered in Phase 2 by USB-assisted pairing, **SAS is dropped from Phase 1 completely**. Any future Phase 3 SAS/PAKE fallback MUST use a reviewed PAKE (e.g., SPAKE2+) or commit-before-disclose SAS with `sec_protocol_metadata_create_secret_with_context` and label `EXPERIMENTAL-sidecarchy-pair-v1` on a dedicated pairing port.

#### Outbound-Only QR Enrollment Sequence

```mermaid
sequenceDiagram
    autonumber
    participant User
    participant Linux as Omarchy Panel + opendisplay-hypr pair
    participant iPad as iPad Receiver App

    User->>Linux: Click "Pair Wi-Fi iPad"
    Linux->>Linux: Generate tx_id + 128-bit single-use tok<br/>Start 120 s monotonic host deadline
    Linux-->>User: Render QR { v:1, sid, sfp, tok } in panel Canvas
    User->>iPad: Tap "Scan QR" (triggers iOS Local Network prompt if needed) & scan QR
    iPad->>iPad: Check Keychain for QR.sid pin conflict before listening<br/>Start 120 s ephemeral NWListener on dynamic port (ALPN sidecarchy-pair/1, pin client SPKI == QR.sfp)<br/>Show iPad name + short SPKI fp on wait screen<br/>Advertise _sidecarchy-pair._tcp TXT pair=hex_lower(SHA256("sidecarchy-pair-tag-v1" || tok_bytes)[0..8])
    Note over Linux,iPad: Or user enters manual/Tailscale ip:port in Omarchy panel
    Linux->>iPad: Outbound TLS 1.3 dial (ALPN sidecarchy-pair/1,<br/>presents Linux client cert sfp; captures iPad leaf SPKI)
    iPad->>iPad: TLS verify_block checks client SPKI == QR.sfp<br/>+ negotiated ALPN == sidecarchy-pair/1
    Note over Linux,iPad: Attacker on Wi-Fi lacks private key for QR.sfp -> rejected at TLS handshake
    iPad->>Linux: pairCommit { tok, receiver_id, name, stream_port: 9443 }
    Linux->>Linux: Constant-time check tok + monotonic deadline<br/>Verify receiver_id == derive_id(verified_leaf_SPKI)<br/>Reserve tok atomically to tx_id (single-use)
    Linux-->>User: Show candidate (name + short iPad SPKI fp) for visual cross-check
    User->>Linux: Click Confirm (confirm tx_id)
    Linux->>Linux: Lock paired.lock, recheck ID/pin conflict,<br/>durable write + fsync paired.json (single commit point)
    Linux->>iPad: pairAck { status: "ok", sender_id, host_name }
    iPad->>iPad: Verify pairAck.sender_id == QR.sid<br/>Persist (sender_id, QR.sfp) to Keychain<br/>Close ephemeral pairing listener immediately
```

#### QR URI Payload Format (`sidecarchy://pair?...`)

```text
sidecarchy://pair?v=1&sid=<sender_uuid>&sfp=<base64url_32B_spki_sha256>&tok=<base64url_16B_random>
```

- **No host IP/port in QR** (Linux never listens).
- **No wall-clock `exp` enforced on iPad:** Linux enforces a **120 s monotonic host deadline** (`Instant::now() + 120s`); iPad runs its own independent **120 s monotonic listener timer** after scanning, preventing clock-skew failures.
- **Secret hygiene:** `tok` MUST NEVER appear in CLI argv, logs, crash dumps, clipboard, or `settings.json`; it flows strictly between `opendisplay-hypr pair` stdout NDJSON (`ready` event) and QML in-memory Canvas rendering.

#### Exact Enrollment State Machine, Wire Framing & Authorization Binding

- **Pairing wire framing & per-candidate timeouts (`sidecarchy-pair/1`):** `[u32 BE payload_len][UTF-8 JSON]`, strict payload cap `1 ..= 8192` bytes, **`3 s` TCP connect timeout**, **`5 s` TLS handshake timeout**, **`5 s` first-frame (`pairCommit`) timeout**, and **`120 s` total monotonic host deadline**.
- **Pairing-only server cert capture (`sidecarchy-pair/1` ONLY) & MITM proof:** On `sidecarchy-pair/1` (and **never** on `sidecarchy-od/3`), Linux uses a dedicated `PairingCertVerifier` that enforces TLS 1.3 + `ECDSA_NISTP256_SHA256` + `rustls::crypto::verify_tls13_signature` and captures the peer's verified 91-byte DER `SPKI` (`verified_leaf_SPKI`). It does **not** trust that `SPKI` until `pairCommit.tok` matches `tok` in constant time and `pairCommit.receiver_id` equals the deterministic SPKI-derived ID `derive_id(verified_leaf_SPKI)`. Because the iPad's TLS `verify_block` refuses to send `pairCommit` to any client that does not prove private-key possession of `QR.sfp`, an active LAN attacker cannot obtain `tok` from the iPad and cannot spoof `pairCommit` toward Linux; relaying raw TCP passes the real iPad's TLS 1.3 transcript and `verified_leaf_SPKI` untouched.
- **Discovery token blinding (single canonical definition):** Let `tok_bytes` be the raw 16 random token octets (encoded as 22-char unpadded `base64url` in QR `tok`). The iPad's ephemeral `_sidecarchy-pair._tcp` Bonjour TXT advertises ONLY `v=1` and `pair = hex_lower(SHA-256("sidecarchy-pair-tag-v1" || tok_bytes)[0..8])` (16 lowercase hex chars). Phase 0 publishes a shared Swift/Rust test vector verifying exact `pair` tag output. Raw `tok_bytes` NEVER appear in mDNS TXT.
- **Single-use atomic reservation & candidate rotation on bad peer:**
  - During pairing discovery, if a candidate endpoint fails TCP connect (`3 s`), TLS handshake (`5 s`), ALPN check, `pairCommit` timeout (`5 s`), `tok` validation, or `receiver_id` SPKI-derivation check, Linux closes ONLY that connection, records that candidate endpoint as failed, and **automatically advances to the next untried candidate** within the 120 s monotonic window without burning `tok`. (Invariant **S5**'s terminal-exit rule applies strictly to **streaming** sessions, not pairing candidate rotation.)
  - Once Linux receives a valid `pairCommit` matching `tok` (constant-time) and `derive_id(verified_leaf_SPKI)`, it atomically reserves `tok` to that exact `tx_id` and freezes dialing for that transaction.
  - Any second/concurrent connection attempting to use `tok` is rejected while `tx_id` is pending; `tok` is permanently invalidated upon confirmation, explicit cancellation, conflict error, or deadline expiry.
- **Single commit point, authorization binding, conflict checks, and `pairAck`-loss recovery:**
  - **Pre-commit iPad conflict check:** Immediately after scanning QR (and before sending `pairCommit`), the iPad checks its Keychain for `QR.sid`. If `QR.sid` already exists with a **different** `spki_sha256`, the iPad rejects immediately with `id_pin_conflict` without opening a pairing session or sending `pairCommit`.
  - **Linux confirmation & single commit point:** User confirmation (`confirm <tx_id>`) is bound strictly to the immutable 4-tuple `(tx_id, verified_leaf_SPKI, receiver_id, sender_id)` captured from the live verified pairing connection. Upon `confirm <tx_id>`, Linux verifies the tuple matches and the pairing connection is still open, acquires `paired.lock`, **rechecks `paired.json` for ID/pin conflict under the write lock** (rejecting with `id_pin_conflict` if `receiver_id` exists with a different `spki_sha256`), and performs an atomic write + `fsync` of `paired.json`. **This durable write + `fsync` is the single commit point.**
  - **Post-commit `pairAck` & idempotent recovery:** Immediately after the durable write commits, Linux sends and flushes `pairAck { status: "ok", sender_id, host_name }` and emits `terminal: paired`. If the connection drops or `pairAck` is lost in flight *after* the durable write, Linux keeps the persisted record intact (no rollback). Re-running QR pairing with the **exact same `(receiver_id, verified_leaf_SPKI)`** is permitted as an idempotent metadata refresh so the iPad receives `pairAck` cleanly without requiring revoke.
  - **iPad commit:** The iPad verifies `pairAck.sender_id == QR.sid` (exact match) AND `verified_peer_SPKI == QR.sfp` BEFORE writing to Keychain, then immediately closes the ephemeral pairing listener.
- **iPad pairing wait UX & manual / Tailscale pairing:** Tapping **"Scan QR"** triggers the iOS Local Network permission prompt up front (before the 120 s timer starts). After scanning, the iPad wait screen displays its own display name, its **short SPKI fingerprint** (so the user can visually cross-check Linux's confirmation dialog), and its ephemeral `ip:port` for manual/Tailscale entry (`dial_manual` over the pairing child stdin).

#### Phase 2 Ceremony: One-Tap USB-Assisted Wi-Fi Pairing

Because loopback `127.0.0.1:9000` on iPadOS is reachable by other local apps on the same iPad (loopback alone is NOT cryptographic authentication), Phase 2 USB-assisted Wi-Fi pairing MUST:
1. Exchange `(sender_id, sender_fp)` and `(receiver_id, receiver_fp)` over the active USB session,
2. Present an **explicit interactive confirmation modal on the iPad screen** displaying the Linux host name and short `sender_fp` digest (*"Allow `macbook-omarchy` (FP: `A4F2-9C1B`) to connect over encrypted Wi-Fi?"*), and
3. Persist trust only after explicit user confirmation on both devices.

### 2.4 Linux & iPad Trust Store, Serialization, Revocation, and DoS Bounds

- **Linux storage path (moved out of `~/.config` so dotfiles repos never commit private keys!):**
  - Base directory: **`$XDG_DATA_HOME/opendisplay-hypr/`** (default `~/.local/share/opendisplay-hypr/`), mode `0700`.
  - Identity files: `$XDG_DATA_HOME/opendisplay-hypr/identity/key.pem` (`0600`) and `cert.pem` (`0644`).
  - Paired store: `$XDG_DATA_HOME/opendisplay-hypr/paired.json` (`0600`).
  - **Safe serialized I/O:** Reuse the exact `src/control.rs:729` (`open_marker_dir_existing` / `ensure_marker_dir`) directory-relative `openat(..., O_NOFOLLOW | O_CLOEXEC)` + owner/mode (`uid == getuid()`, `mode & 0o077 == 0`) verification pattern, serialized with `flock(LOCK_EX)` on `$XDG_DATA_HOME/opendisplay-hypr/paired.lock`, writing temp files + `fsync` + atomic `renameat` + dir `fsync`.
  - Schema (`paired.json`):
    ```json
    {
      "schema": 1,
      "sender_id": "7f3a1c8e-...",
      "receivers": [
        {
          "id": "e91b42a0-...",
          "name": "<App Store Name>",
          "spki_sha256": "base64url...",
          "port": 9443,
          "last_addresses": ["192.0.2.42", "198.51.100.12"],
          "manual_host": null,
          "paired_at": 1796340000
        }
      ]
    }
    ```
  - **Reload per dial:** `opendisplay-hypr` reloads `paired.json` before every dial and every reconnect attempt.
  - **Immediate revoke:** `opendisplay-hypr pair --revoke <receiver_id>` removes the entry atomically and signals any active/pending `sidecarchy-session` targeting that receiver to stop immediately.
- **iPad storage, default-off Wi-Fi, revocation & multi-host policy:**
  - **Default-off Wi-Fi listener:** Fresh installs do NOT bind `:9443` or advertise `_sidecarchy._tcp`. The listener runs ONLY when at least one paired computer exists AND the user has enabled **"Encrypted Wi-Fi Receive"** (enabled automatically upon completing the user's first Wi-Fi pairing, toggleable off anytime).
  - **Active sessions keyed by verified SPKI:** All active Wi-Fi connections are keyed by `sender_spki_sha256` (never IP or display name). Unpairing a computer deletes its Keychain entry and immediately cancels any active `NWConnection` with that `sender_spki_sha256`.
  - **Multi-host busy vs. reconnect policy:**
    - If paired Host B dials while paired Host A is actively streaming, the iPad **does NOT hijack Host A**: it completes mTLS, sends `{"type":"busy","activeHost":"<Host A display name>"}` (or closes cleanly if pre-`hello`), and closes Host B's connection.
    - If **same paired Host A** (`sender_spki_sha256 == active_spki`) dials again (e.g., after a dropped Wi-Fi packet or sleep wake), the iPad replaces the stale connection cleanly.
  - **Listener DoS bounds:** Cap concurrent pending handshakes at **`4`** on `:9443` and **`4`** on the ephemeral pairing listener; enforce **`5 s` TLS handshake timeout** and **`5 s` first-`hello`/`pairCommit` timeout** before dropping idle sockets.

### 2.5 Security Invariants (Mapped to Marketplace Review `#16510` & Issue `#6`)

| # | Invariant | Enforcement Point |
|---|---|---|
| **S1** | **USB is default; zero automatic USB→Wi-Fi fallback.** | `opendisplay-hypr` CLI/session + `lib/Model.js` `buildLaunchArgv` |
| **S2** | **Zero inbound pairing or streaming TCP listeners on Linux.** | Both pairing (`sidecarchy-pair/1`) and streaming (`sidecarchy-od/3`) dial outbound TCP+TLS from Linux (in-process mDNS `src/transport/mdns.rs:103` binds UDP only for multicast discovery) |
| **S3** | **One streaming Wi-Fi trust policy: paired ID + exact leaf SPKI pin.** | Zero CA or manual PEM credential fallback in shipped production binary; `--usb-only` mutually exclusive with Wi-Fi |
| **S4** | **Zero plaintext Wi-Fi listener on the iPad.** | USB `:9000` bound strictly to `127.0.0.1:9000` (`.loopback`, fails closed on bind conflict); Wi-Fi `:9443` mandatory TLS 1.3 mTLS + `peer_authentication_required(true)` |
| **S5** | **Fail-closed on every TLS, pin, ALPN, or downgrade error (terminal on streaming).** | Both sides verify negotiated ALPN (`sidecarchy-od/3`), TLS 1.3 only, `ECDSA_NISTP256_SHA256` only, `enable_sni = false`, no public CAs; on **streaming**, auth/pin/ALPN failures exit immediately with terminal reason (zero retry loop). During **pairing**, a bad candidate fails closed and Linux rotates to the next untried candidate within the 120 s window. |
| **S6** | **Fresh authenticated handshake on every reconnect.** | TLS resumption & session tickets disabled on both sides; `paired.json` reloaded per dial |
| **S7** | **No unencrypted auxiliary channels on Wi-Fi.** | `cursorPort` omitted on Wi-Fi by iPad and ignored by `opendisplay-hypr` on Wi-Fi; all video, touch, Pencil, and control stay inside TLS 1.3 |
| **S8** | **Never trust mDNS for authentication or UI lock badges.** | mDNS TXT (`_sidecarchy._tcp`) carries no public `fp` tracking beacon and is purely a routing hint; lock badge & verified peer fingerprint render ONLY after live TLS 1.3 + `hello` admission |

### 2.6 Discovery (`_sidecarchy._tcp`) and Privacy Scope

- **Streaming service type:** `_sidecarchy._tcp` (never `_opensidecar._tcp`!).
- **Minimal, non-tracking TXT record:**
  - `v=1` — Sidecarchy transport profile version
  - `pv=3` — OpenDisplay wire protocol version
  - `tls=1` — Explicit TLS 1.3 mTLS indicator
  - `id=<receiver_id>` — Opaque receiver ID (matched locally against `paired.json`)
  - **Explicitly excluded:** NO `fp` prefix (avoids an extra public tracking beacon), NO iOS version, NO owner name, NO hardware UDID, NO address lists. Default Bonjour instance name is generic `"<App Store Name>"` (populated once Decision **D0** is chosen; user-editable).
- **Bounded mDNS/Avahi parsing:** Both `mdns-sd` and `avahi-browse` fallback parsers enforce strict bounds (`<= 64` discovered services, `<= 16` TXT keys per service, `<= 256` B per TXT value, `<= 8` addresses per service, strict UTF-8 / token allowlist sanitization).
- **Explicit privacy scope:** TLS 1.3 mTLS protects **display video frames, touch/scroll/Pencil input, and all control messages** against LAN eavesdropping and tampering. As with any Bonjour-discoverable LAN service, mDNS broadcast presence, IP addresses, and packet-timing metadata remain visible on the local network; users on untrusted Wi-Fi can disable Bonjour advertisement and connect via a saved manual/Tailscale `manual_host`.

---

## 3. Wire Protocol Compatibility, Color/Cursor Contract, and Extensions

### 3.1 Baseline Wire Format (OpenDisplay `pv = 3`)

- **Framing (`src/wire/frame.rs`):** `[u32 BE payload_len][payload]`.
  - Receiver → Sender: `1 ..= 1_048_575` bytes (`(1 << 20) - 1`).
  - Sender → Receiver: `1 ..= 16_777_216` bytes (`16 MiB`).
- **Sender → Receiver Demux (`src/wire/demux.rs`):**
  - Payload is JSON control iff `len < 32_768 && payload[0] == '{' && !payload.contains(0x00)`.
  - Otherwise payload is one complete H.264 Annex B access unit (optional JSON telemetry prefix `{"cap":<f64>,"snd":<f64>}` + 4-byte start codes `00 00 00 01`, AUD/filler stripped, `SPS, PPS, IDR` guaranteed on every keyframe).
- **Wi-Fi Strict `hello` Admission Gate (`src/session.rs`):**
  - Separate from legacy USB `hello` handling: on Wi-Fi, **every** initial connection AND **every** re-`hello` MUST pass strict admission before creating/rebuilding any output or accepting any input:
    1. First receiver frame MUST be `hello` within `5 s` (any pre-`hello` `touch`/`scroll`/`pencil`/`proximity`/`kf`/`stats` closes the connection immediately).
    2. `hello.id` MUST be present and equal `paired.id` exactly (missing or mismatched `id` terminates immediately with `identity_mismatch` — no "unverified identity" warning bypass on Wi-Fi!).
    3. `hello.pv` MUST equal `3` (`pixelsWide`, `pixelsHigh`, `scale` within sane bounds).
    4. `hello.cursor_port` is strictly ignored on Wi-Fi.

### 3.2 Color Space & Cursor Contract (Verified Against Current Sender)

- **Color matrix & range (`src/encode/ffmpeg.rs`):**
  - `BandedScaler` currently runs `sws_getContext(Pixel::BGRA -> Pixel::NV12)` without explicit `sws_setColorspaceDetails`, which outputs **BT.601 limited range** (`Y: 16–235, CbCr: 16–240`).
  - **Phase 1 contract:** VideoToolbox decodes to `kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange` (limited range) when VUI tags are absent or limited, and the Metal fragment shader reads `CVBufferCopyAttachment(pixelBuffer, kCVImageBufferYCbCrMatrixKey)` (and range) dynamically, defaulting to **BT.601 limited range** rather than hardcoding BT.709!
  - If we later upgrade `src/encode/ffmpeg.rs` to tag & convert **BT.709** (`SWS_CS_ITU709` + H.264 VUI `colour_primaries=1, transfer_characteristics=1, matrix_coeffs=1`), the dynamic attachment reader on iPad switches to BT.709 automatically with zero color shift.
- **Embedded compositor cursor in Phase 1 (`src/runtime.rs:484`):**
  - `opendisplay-hypr` already embeds the Hyprland cursor directly into captured video frames (`capture_config.show_cursor = !self.config.hidden_cursor`) and treats `cursorAck` as a no-op.
  - **Phase 1 MVP** uses this embedded compositor cursor (zero extra cursor-sprite transport code required). Separate hardware cursor sprite overlay (`cursor`/`cursorImg`, strictly capped `< 32,768` B to respect `pv = 3` demux) is deferred to **Phase 2**.
- **H.264 zero-reorder latency check:** Ensure FFmpeg encoder VUI / baseline/constrained settings emit zero B-frames and `max_num_reorder_frames = 0` (verified in Phase 1 glass-to-glass latency check) so VideoToolbox delivers decoded pictures with 0-frame reorder buffering.

### 3.3 Control Message Matrix & Targeted Extensions

| Direction | Message `type` | Phase 1 | Notes |
|---|---|---|---|
| **R → S** | `hello` | **Required** | `pixelsWide`, `pixelsHigh`, `scale`, `device`, `id` (mandatory on Wi-Fi), `pv: 3`, optional `maxEncodeWide`/`maxEncodeHigh`, plus optional `app`, `appVersion`, `codecs: ["h264"]`, `maxFps: 60`. **Never sends `cursorPort` on Wi-Fi.** |
| **R → S** | `ping`, `touch`, `scroll`, `pencil`, `proximity`, `kf`, `stats`, `sleeping`, `closing` | **Required** | Identical to `src/wire/msg.rs` & `src/input/mod.rs`. Rejected before `hello` on Wi-Fi. |
| **R → S** | `busy` | **New (optional)** | `{"type":"busy","activeHost":"..."}` sent when a second paired host dials while another paired host is actively streaming. |
| **S → R** | `welcome`, `updateRequired`, `pong`, `ping` | **Required** | `welcome` may include optional `codec: "h264"` and `senderId` (ignored by unknown-field rule on legacy peers). |
| **S → R** | `cursor`, `cursorImg` | **Phase 2** | In-band over TLS only, strictly `< 32,768` B. |

---

## 4. iPadOS Receiver Architecture

### 4.1 High-Level Component Diagram

```mermaid
flowchart LR
    subgraph Net["Transport & Security Layer"]
        WIFI["NWListener :9443<br/>TLS 1.3 mTLS + ALPN<br/>_sidecarchy._tcp (default off)"]
        PAIR["Ephemeral Pairing Listener<br/>Dynamic port, ALPN sidecarchy-pair/1<br/>_sidecarchy-pair._tcp (120 s TTL)"]
        USB["NWListener 127.0.0.1:9000<br/>Loopback-only usbmuxd<br/>(No Bonjour, fail-closed on conflict)"]
        KEY["IdentityStore<br/>Keychain P-256 (SE + SW fallback)<br/>Paired SPKI Pins"]
    end

    subgraph Core["Session & Media Pipeline"]
        FRAME["WireFramer<br/>u32 BE framing + pv-3 demux"]
        SESS["SessionController<br/>hello/welcome, ping, kf, sleep, busy"]
        DEC["VideoDecoder<br/>VideoToolbox H.264 (1 AU / sample)<br/>RealTime + IOSurface"]
        MAIL["Latest-Decoded-Frame Mailbox<br/>(1-slot drop-stale decoded pixels)"]
    end

    subgraph UI["Presentation & Input"]
        METAL["MetalDisplayView<br/>CAMetalLayer CVMetalTextureCache<br/>Dynamic BT.601/709 YCbCr->RGB"]
        INPUT["InputCaptureView<br/>Touch, 2-Finger Scroll,<br/>Apple Pencil + Hover"]
        HUD["SwiftUI Shell & Corner Pill<br/>QR Scanner, Paired Hosts,<br/>TLS Lock & Telemetry"]
    end

    KEY <--> WIFI
    KEY <--> PAIR
    WIFI --> FRAME
    USB --> FRAME
    FRAME --> SESS
    FRAME --> DEC
    DEC --> MAIL --> METAL
    INPUT --> SESS
    SESS --> FRAME
    SESS --> HUD
    PAIR --> HUD
```

### 4.2 Core Modules (Swift 6, iPadOS 17.0+, Zero Third-Party Packages)

| Module | Apple Frameworks | Responsibilities |
|---|---|---|
| `IdentityStore` | `Security`, `CryptoKit` | Generates/loads non-exportable P-256 keypair (Secure Enclave primary, software Keychain fallback), builds strict `rustls-webpki`-compatible DER X.509 v3 cert (`notBefore = 250101000000Z` UTCTime, `notAfter = 99991231235959Z` GeneralizedTime), derives deterministic `receiver_id` from SPKI, computes 91-byte DER `spki_sha256`, manages Keychain CRUD for paired Linux senders. |
| `PairingService` | `Network`, `VisionKit`, `CryptoKit` | Triggers iOS Local Network permission prompt when user taps "Scan QR" (before starting the 120 s timer), scans `sidecarchy://pair?...` QR via `DataScannerViewController`, checks Keychain for `QR.sid` pin conflict before listening, spins up ephemeral `NWListener` (dynamic port, ALPN `sidecarchy-pair/1`, `verify_block` pinning `QR.sfp`, negotiated-ALPN check, `_sidecarchy-pair._tcp` with blinded `pair` tag), shows iPad name + short SPKI fingerprint + manual `ip:port` on wait screen, sends `pairCommit`, verifies `pairAck.sender_id == QR.sid`, persists to Keychain, shuts down listener immediately. |
| `TransportServer` | `Network` | Manages isolated listeners: (1) **Wi-Fi TLS `:9443`** (off by default until paired + enabled; TLS 1.3 only, ALPN `sidecarchy-od/3` verified via `sec_protocol_metadata_get_negotiated_protocol`, `peer_authentication_required(true)`, SPKI pin check, max 4 pending handshakes, 5 s handshake/hello timeouts, busy-reject vs same-SPKI reconnect); (2) **USB loopback `127.0.0.1:9000`** (`requiredInterfaceType = .loopback`, no Bonjour, fails closed with clear UI warning on port conflict). |
| `WireFramer` & `SessionController` | `Foundation`, `Network` | Bounded `[u32 BE][payload]` framing (`1..=16 MiB` inbound / `1..=1 MiB - 1` outbound), `pv = 3` control/video demux, telemetry prefix strip, `hello`/`welcome`, 2 s `ping`/RTT, 1 Hz `stats`, 300 ms debounced resize re-`hello`, automatic `kf` on decode error, `sleeping`/`closing`/`busy`. |
| `VideoDecoder` | `VideoToolbox`, `CoreMedia`, `CoreVideo` | Assembles **one complete H.264 access unit per `CMSampleBuffer`** (handling SEI NALUs, multi-slice pictures, and mid-stream `SPS`/`PPS` updates by recreating `CMVideoFormatDescription` + `VTDecompressionSession` cleanly). Converts Annex B NALUs to 4-byte AVCC `CMBlockBuffer`, decodes via `VTDecompressionSession` (`RealTime = true`, `IOSurface` + Metal-compatible `CVPixelBuffer`). **Never drops compressed inter-frames before decoding** — drops only stale **decoded** `CVPixelBuffer`s in the 1-slot mailbox; on any decode error, discards until next IDR and sends `kf`. |
| `MetalDisplayView` | `Metal`, `QuartzCore`, `CoreVideo` | `CAMetalLayer` + `CVMetalTextureCache` zero-copy Y (`r8Unorm`) + CbCr (`rg8Unorm`) fragment shader reading `kCVImageBufferYCbCrMatrixKey` and range attachments (defaulting to BT.601 limited range). **Texture lifetime rule:** retain both the `CVMetalTexture` wrappers and backing `CVPixelBuffer` inside `MTLCommandBuffer.addCompletedHandler` until GPU completion so textures are never recycled mid-draw. |
| `InputCaptureView` | `UIKit` | Maps finger touches (`began`/`moved`/`ended`/`cancelled`), two-finger pan (`scroll`), and Apple Pencil (`down`/`move`/`up`/`hover` + `proximity`, `force`, `azimuthAngle`, `altitudeAngle`) through the exact Metal aspect-fit viewport into `[0..1]` normalized video coordinates. |
| `AppShell & CornerPill` | `SwiftUI` | Idle screen (USB ready + default-off Encrypted Wi-Fi toggle + "Scan QR to Pair Computer" + paired hosts list with Unpair), full-screen live canvas, and a **subtle auto-hiding corner status pill** (plus `Cmd+Opt+D` / 4-finger tap — avoiding 3-finger tap which collides with iPadOS system Undo/Zoom!) showing `Wi-Fi · TLS 1.3` vs `USB-C`, verified host name + short fingerprint, resolution/scale, decode FPS, RTT ms, and drop counters. |

### 4.3 iPadOS Lifecycle, Backgrounding, and App Store Operations

- **Edge-to-edge display:** `prefersStatusBarHidden = true`, `prefersHomeIndicatorAutoHidden = true`, `preferredScreenEdgesDeferringSystemGestures = .all`, `UIApplication.shared.isIdleTimerDisabled = true` while streaming.
- **Stage Manager / Split View / Rotation:** Observe `bounds * displayScale` changes, debounce `300 ms`, send updated `hello`.
- **Backgrounding & Lock Screen (critical UIKit detail):**
  - Send `{"type":"sleeping"}` on **`sceneDidEnterBackground`** inside a short `UIApplication.beginBackgroundTask` flush window — **NOT on `sceneWillResignActive`** (which fires whenever the user opens Control Center, Notification Center, alerts, or shifts Stage Manager focus and would prematurely tear down the display!).
  - On `sceneDidBecomeActive`: check `NWListener` state and **recreate cancelled/failed listeners cleanly** before resuming; reset `VTDecompressionSession`, accept the sender's fresh mTLS reconnect, and send `hello` + `kf`.
- **App Store & TestFlight operational notes:**
  - `Info.plist`: `NSLocalNetworkUsageDescription`, `NSBonjourServices` (`["_sidecarchy._tcp", "_sidecarchy-pair._tcp"]`), `NSCameraUsageDescription`, `ITSAppUsesNonExemptEncryption = false` (standard TLS 1.3 transport encryption qualifies for exemption; confirm during App Store Connect compliance flow).
  - **App Review preparation:** Include a short demo video showing QR pairing and streaming from an Omarchy Linux laptop to an iPad (App Review reviewers will not have an Omarchy host on hand) and keep USB-C loopback + idle/pairing UX clear without requiring a live host to launch.
  - **TestFlight cadence:** Plan around TestFlight's 90-day build expiry during Phase 1/2 testing before public App Store launch.

---

## 5. Required Changes to `opendisplay-hypr` and `dev.shuv.sidecarchy`

### 5.1 Backend Changes (`opendisplay-hypr`)

| Area / File | Change |
|---|---|
| **New Rust crates (`Cargo.toml`)** | `tokio-rustls`, `rustls` (with `ring`), `rcgen` (P-256 self-signed cert gen), `x509-parser` (DER SPKI extraction), `sha2`, `base64`, `subtle` (constant-time comparisons), `rand` (128-bit pairing token), `qrcode` (QR boolean matrix generation). All locked in `Cargo.lock`. |
| **`src/transport/tls.rs`** (evolve from PR #9) | **Single production streaming trust policy:** remove `--wifi-ca` / `--wifi-client-cert` / `--wifi-client-key` manual credential fallback from shipped binary (keep CA/test helpers strictly under `#[cfg(test)]`). Implement `PinnedSpkiVerifier` (`dangerous().with_custom_certificate_verifier`) verifying exact 32-byte `SHA-256(spki_der)`, `ECDSA_NISTP256_SHA256` only via `rustls::crypto::verify_tls13_signature`, `verify_tls12_signature` fail-closed, `enable_sni = false`, `Resumption::disabled()`, custom `ResolvesClientCert` recording whether the server requested a client cert (verified post-handshake), and ALPN `sidecarchy-od/3`. |
| **`src/transport/writer.rs`** | Replace `mpsc::unbounded_channel()` with a **bounded control queue** (e.g., max 64 messages / 512 KiB) AND **explicitly call `sink.flush().await` at batch/idle boundaries** (after draining queued control frames and after writing a video frame) so `tokio-rustls::TlsStream` never stalls buffered TLS records! |
| **New `src/pairing/` module** | Store identity (`key.pem` `0600`, `cert.pem` `0644`) and `paired.json` (`0600`) in **`$XDG_DATA_HOME/opendisplay-hypr/`** using `src/control.rs:729`'s `openat(..., O_NOFOLLOW | O_CLOEXEC)` + `flock` + atomic `renameat` + `fsync`. Implement long-lived interactive `opendisplay-hypr pair --qr --json` (outbound-only dialer to `_sidecarchy-pair._tcp` or manual `ip:port`, ASCII-escaped NDJSON events `ready`/`candidate`/`terminal`, live stdin `confirm`/`cancel`/`dial_manual`, immediate teardown on EOF/SIGTERM) plus non-interactive `pair --list --json`, `pair --revoke <id> --json`, `pair --set-host <id> <addr> --json`. |
| **`src/transport/mdns.rs` & `--list --json`** | Browse **`_sidecarchy._tcp` ONLY** (never `_opensidecar._tcp`!) when `--wifi-mtls` is passed, with strict record/field size caps. Join discovered entries with `paired.json` by `id` (never trust mDNS for auth); also list paired devices with configured `manual_host`. `--usb-only` and `--wifi-mtls` are **mutually exclusive** (rejected with exit code 2 before any networking). |
| **`src/control.rs`, `src/main.rs`, `src/session.rs`** | Bump control protocol to **`proto: 2`**, advertising `features: ["usb", "wifi-mtls"]` (NEVER legacy `"wifi"`). Require legacy-unrecognized **`--wifi-mtls`** flag on Wi-Fi scan & launch (`--wifi-mtls --transport=wifi --paired-id=<id>`). Reload `paired.json` on every dial; enforce strict Wi-Fi `hello` admission gate (§3.1); treat TLS/pin/ALPN/unpaired errors as **terminal** (`tls_auth_failed`, `peer_not_paired`, `alpn_mismatch`, zero infinite retry); use exponential backoff / mDNS-triggered wake while iPad is `sleeping`; add `receiver.security: { "mode": "tls13-mtls", "peer_fp": "sha256:..." }` (or `"mode": "usb-usbmuxd"`) to `state` ONLY after live handshake + `hello`. |
| **Packaging & installer pinning** | Pin `packaging/arch/PKGBUILD` `source` to `#commit=<full_40_char_sha>` + `--locked`, AND pin the clone/checkout recipe in `Service.qml:35-36` and `README.md` to the exact reviewed commit SHA (no floating mutable branch/tag). |

### 5.2 Omarchy Plugin Changes (`dev.shuv.sidecarchy`)

| Area / File | Change |
|---|---|
| **`lib/Model.js`** | Support `proto: 2` (accept `proto: 1` USB-only with `--usb-only`, enable Wi-Fi **only** when `proto === 2 && features.includes("wifi-mtls") && !features.includes("wifi")`). Reject legacy `"wifi"` unconditionally. Require `row.paired === true && row.encrypted === true` in `buildLaunchArgv` for Wi-Fi, emitting `--wifi-mtls --transport=wifi --paired-id=<id>` (and validated `--host`/`--port`). Validate `receiver.security` in `sanitizeState`; never display lock badge or peer fingerprint before live verified `state`. |
| **New `lib/PairingSession.qml`** | Dedicated long-lived Quickshell `Process` (replacing `OneShot.qml` for interactive QR pairing) with bounded 64 KiB `SplitParser` stdout (`ready`, `candidate`, `terminal`) and writable stdin (`confirm`, `cancel`, `dial_manual`). Panel close, shell reload, stdin EOF, or child exit immediately cancels any pending approval and kills the child cleanly. Keep `lib/OneShot.qml` for non-interactive `pair --list`, `pair --revoke`, `pair --set-host`. |
| **`Service.qml`, `ui/ReceiverRow.qml`, `ui/PanelContent.qml`, `ui/SessionBlock.qml`** | Keep USB-C iPads first and default. Show paired Wi-Fi rows as selectable encrypted targets (`Wi-Fi (paired)`); show the **`Wi-Fi · TLS 1.3` lock badge + short peer fingerprint** ONLY in `ui/SessionBlock.qml` once live TLS + `hello` verification succeeds. Never expose a "Connect" button for unpaired Wi-Fi rows. Add **"Pair Wi-Fi iPad"**, **"Unpair"**, and **"Manual IP (Tailscale)"** actions. |
| **New `ui/PairingSheet.qml`** | Renders QR matrix from `ready.qr_matrix` using pure QML `Canvas` (zero external deps, theme-contrasted quiet zone), countdown timer, optional manual `ip:port` input, and `candidate` confirmation view showing receiver name + short SPKI fingerprint with **Confirm** / **Cancel** buttons. Never logs or copies `tok` to clipboard. |
| **Tests (`tests/plugin/`)** | Extend `model.test.cjs`, `static.test.cjs`, and `run_ui.sh` to verify: `proto` 1 vs 2 version gating in all 4 old/new combinations; legacy `"wifi"` rejected; unpaired/unencrypted Wi-Fi rows rejected by `buildLaunchArgv`; `--usb-only` and `--wifi-mtls` never combined; `PairingSession.qml` panel-close cancellation; lock badge hidden prior to live verified `state`. |

---

## 6. Phased Roadmap, Proof Matrix, and Open Decisions

### 6.1 Phased Roadmap

| Phase | Scope | Exit Criteria |
|---|---|---|
| **Phase 0: Spec Sign-Off, Repo Bootstrap & Physical-iPad Crypto Spike** | Approve decisions **D0–D7**; create `shuv1337/sidecarchy-ipad` + owner-authored `WIRE-PROTOCOL.md` + `PROVENANCE.md`; publish cross-language 91-byte SPKI, cert, and `pair` tag (`SHA-256("sidecarchy-pair-tag-v1" \|\| tok_bytes)[0..8]`) test vectors; **run real physical-iPad ↔ Linux TLS 1.3 mTLS spike** (Secure Enclave + SW Keychain fallback, `rustls-webpki` DER cert `250101000000Z` UTCTime / `99991231235959Z` GeneralizedTime, `PinnedSpkiVerifier`, custom `ResolvesClientCert` server-request check, negotiated ALPN check on BOTH sides, `enable_sni = false`, negative wrong-private-key tests in both directions). | Physical iPad + Linux mTLS handshake passes positive and all negative crypto tests before any UI/video work begins. |
| **Phase 1: MVP — Encrypted Wi-Fi + USB Receiver & Updated Plugin** | Complete iPad receiver (`TransportServer` `:9443` default-off + loopback `:9000`, outbound-only QR pairing, VideoToolbox H.264 with dynamic BT.601/709 shader & 1-slot decoded mailbox, touch/scroll/Pencil, `didEnterBackground` sleep/wake, corner pill HUD); `opendisplay-hypr` SPKI-pinned mTLS + `writer.rs` flush/bounds + `src/pairing/` + `proto: 2` + `--wifi-mtls`; `dev.shuv.sidecarchy` `PairingSession.qml` + `PairingSheet.qml`; TestFlight build; full §6.2 proof matrix + Marketplace re-review. | All §6.2 tests & physical QA pass; `shuv1337/sidecarchy#6` closed; Omarchy Marketplace re-verified with encrypted Wi-Fi enabled. |
| **Phase 2: Bandwidth, ProMotion, Cursor & Convenience** | HEVC (H.265) hardware encode/decode, BT.709 end-to-end color upgrade, ProMotion 120 Hz, separate GPU hardware cursor sprite (`cursor`/`cursorImg` < 32 KiB), 1-tap USB-assisted Wi-Fi pairing (with explicit iPad confirmation modal), App Store public launch. | Verified HEVC + 120 Hz on iPad Pro; App Store release live. |
| **Phase 3: Protocol v4 & Expanded Features** | Typed binary framing (`pv = 4`), optional QUIC (`NWProtocolQUIC` + `quinn`), Opus audio streaming, Wayland `zwp_tablet_v2` pressure/tilt, reviewed SPAKE2+ fallback (if needed), clipboard/keyboard. | `pv = 4` interop tests pass while preserving `pv = 3` USB compatibility. |

### 6.2 Omarchy Marketplace Re-Review Proof Matrix

Security acceptance and video-performance benchmarks are tracked separately (current measured baseline in `docs/VALIDATION.md:54` is `26.3 fps @ 2732×2048` capture + swscale, default `30 fps`):

1. **Independent automated security tests (Rust + Swift + Node):**
   - Paired TLS 1.3 mTLS end-to-end stream (`hello`/`welcome`, H.264, `ping`/`pong`, `touch`/`pencil`).
   - **Wrong SPKI pin** rejected immediately (`tls_auth_failed`, no retry).
   - **Valid pinned cert DER with wrong private key** rejected in **both** directions (`CertificateVerify` failure).
   - **Missing client auth request** from server rejected (custom `ResolvesClientCert` post-handshake check).
   - **Unpaired or revoked sender** rejected by iPad `verify_block`; active session terminated immediately on revoke.
   - **Missing ALPN** AND **wrong ALPN** rejected on **both** Linux and iPad.
   - **TLS 1.2 downgrade** rejected (`verify_tls12_signature` error).
   - **TLS session resumption / ticket** refused on reconnect (fresh handshake verified).
   - **Plaintext TCP peer** on initial connect AND on reconnect rejected (zero fallback).
   - **Wi-Fi `hello` admission gate negative tests:** pre-`hello` input (`touch`/`scroll`/`pencil`/`proximity`/`kf`) and invalid initial or repeat `hello` (missing/mismatched `id`, invalid `pv`, or invalid dimensions) close the connection immediately without injecting any input or creating/rebuilding a Hyprland output.
   - **`--usb-only` + `--wifi-mtls`** rejected with exit 2 before networking; old `v0.1.2` binary rejects `--wifi-mtls`; `proto` 1 vs 2 plugin/backend combinations fail closed.
   - **Enrollment security & candidate rotation:** `tok` single-use reservation, bad/attacker candidate advertised on `_sidecarchy-pair._tcp` fails closed and Linux rotates to the real iPad so pairing **finishes with the same QR**, `pairCommit.receiver_id != derive_id(verified_leaf_SPKI)` rejected, iPad rejects existing `QR.sid` pin conflict before sending `pairCommit`, Linux rechecks pin conflict under `paired.lock`, `pairAck.sender_id != QR.sid` rejected, idempotent same-pin re-pair recovers cleanly after `pairAck` loss, and panel close cancels pending approval.
   - **Local key hygiene:** symlink (`O_NOFOLLOW`) and `0644` key permissions rejected; `hello.cursor_port` ignored on Wi-Fi (zero UDP packets sent).
2. **Physical hardware QA (MacBook on Omarchy + physical iPad):**
   - **USB-C loopback streaming:** wired USB-C streaming (`usbmuxd` → `127.0.0.1:9000`) succeeds end-to-end against our new loopback-only iPad receiver (video + touch/Pencil).
   - **LAN port-9000 isolation:** active LAN scan/connect to `<ipad_lan_ip>:9000` returns **`ECONNREFUSED`** (proving loopback-only USB isolation).
   - Fresh QR pairing behind stock Omarchy `ufw default deny incoming` (proving outbound-only Linux pairing).
   - Video + touch + two-finger scroll + Apple Pencil + glass-to-glass latency check (`max_num_reorder_frames = 0`) at default `30 fps` (and measured against `docs/VALIDATION.md:54` baseline).
   - Lock screen / `didEnterBackground` → `sleeping` → foreground wake reconnect (confirming fresh TLS 1.3 handshake + workspace restore).
   - Control Center / Notification Center pull-down does NOT trigger premature `sleeping` disconnect.
   - Revoke on iPad → immediate disconnect & handshake failure on retry.
   - Packet capture (`tshark`/`tcpdump`) confirming TLS 1.3 application data only on `:9443`, `enable_sni = false` (no cleartext device ID in `ClientHello`), zero traffic on `:9000`, and zero UDP cursor traffic.

### 6.3 Open Decisions for Approval Before Implementation

| # | Decision | Options | Recommendation |
|---|---|---|---|
| **D0** | **App Store display name (Apple `Sidecar®` trademark)** | Choose a name that avoids Apple's registered trademark **"Sidecar®"** (US Reg. 7287273), e.g., `OmaPad`, `HyprPad`, `DeskPane`, or another preferred name | **Pick a distinct non-"Sidecar" App Store name** (internal `_sidecarchy._tcp` and Omarchy plugin `dev.shuv.sidecarchy` stay unchanged). |
| **D1** | **iPad repo & license** | (a) Separate `shuv1337/sidecarchy-ipad` under MIT/Apache-2.0, (b) Separate repo proprietary, (c) Monorepo subdirectory | **(a) Separate `shuv1337/sidecarchy-ipad` under MIT or Apache-2.0** — clean GPLv3 boundary, full copyright for App Store, open for auditing. |
| **D2** | **Distribution & pricing** | (a) TestFlight (Phase 1) → free App Store release (Phase 2), (b) Paid App Store, (c) TestFlight/sideload only | **(a) TestFlight for Phase 1 QA → free App Store release.** |
| **D3** | **TLS ALPN identifiers** | (a) `sidecarchy-od/3` (streaming) + `sidecarchy-pair/1` (pairing), (b) `opendisplay/3` for streaming | **(a) `sidecarchy-od/3` + `sidecarchy-pair/1`** — prevents collision with upstream `peetzweg/opendisplay#16`. |
| **D4** | **Certificate verification model** | (a) Pinned self-signed P-256 SPKI fingerprints (no CA, survives DHCP/Tailscale), (b) Per-pairing private CA + IP/DNS SAN (PR #9 model) | **(a) Pinned P-256 SPKI fingerprints** — zero CA/IP-SAN churn, native iPadOS Keychain/SE support. |
| **D5** | **USB port `9000` mode** | (a) Loopback-only `127.0.0.1:9000` over `usbmuxd` (compatible with `v0.1.2` & stock OpenDisplay over USB), (b) TLS on USB too | **(a) Loopback-only `127.0.0.1:9000`** — zero LAN exposure, seamless USB compatibility. |
| **D6** | **Phase 1 codec & cursor scope** | (a) H.264 + embedded compositor cursor in Phase 1; HEVC + GPU cursor sprite in Phase 2; Audio in Phase 3; (b) Pull HEVC into Phase 1 | **(a) H.264 + embedded cursor in Phase 1** — ships verified encrypted Wi-Fi to Omarchy Marketplace fastest. |
| **D7** | **Minimum iPadOS target** | (a) iPadOS 17.0+, (b) iPadOS 16.0+ | **(a) iPadOS 17.0+** — modern `@Observable` SwiftUI, `VisionKit` QR scanner, clean Metal/ProMotion APIs. |
