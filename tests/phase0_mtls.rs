//! Phase 0 cross-language vector verification and TLS 1.3 mTLS positive/negative tests.

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use opendisplay_hypr::transport::mtls::{
    ALPN_STREAMING, DeviceIdentity, PinnedSpkiClientVerifier, SPKI_P256_LEN, SPKI_P256_PREFIX,
    SpkiPin, build_mtls_client_config, build_mtls_server_acceptor, derive_id, dial_mtls,
    dial_mtls_streaming, extract_p256_spki_der, pair_tag, spki_sha256,
};
use opendisplay_hypr::wire::{
    Channel, LengthLimits, Outbound, classify, encode_control, encode_frame, parse_inbound,
    read_frame, strip_telemetry, walk_nal_types, write_frame,
};
use ring::signature::{ECDSA_P256_SHA256_ASN1, UnparsedPublicKey};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName};
use serde_json::Value;
use tokio::io::{AsyncWriteExt, split};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use x509_parser::prelude::{FromDer, X509Certificate, X509Version};

fn load_vectors() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("phase0-vectors.json");
    let raw = fs::read_to_string(&path).expect("read tests/fixtures/phase0-vectors.json");
    serde_json::from_str(&raw).expect("parse phase0-vectors.json")
}

fn decode_hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn identity_from_vector(v: &Value) -> DeviceIdentity {
    let cert_der = STANDARD
        .decode(v["cert_der_b64"].as_str().unwrap())
        .unwrap();
    let pkcs8_der = STANDARD
        .decode(v["private_key_pkcs8_der_b64"].as_str().unwrap())
        .unwrap();
    DeviceIdentity::from_cert_and_pkcs8_der(cert_der, pkcs8_der).unwrap()
}

#[test]
fn shared_phase0_vectors_match_byte_for_byte() {
    let doc = load_vectors();

    assert_eq!(
        decode_hex(doc["spki_p256_prefix_hex"].as_str().unwrap()),
        SPKI_P256_PREFIX
    );

    for role in ["sender", "receiver", "rogue"] {
        let entry = &doc["identities"][role];
        let cert_der = STANDARD
            .decode(entry["cert_der_b64"].as_str().unwrap())
            .unwrap();
        let spki = extract_p256_spki_der(&cert_der).expect("extract P-256 SPKI");
        assert_eq!(spki.len(), SPKI_P256_LEN);
        assert_eq!(
            spki.as_slice(),
            decode_hex(entry["spki_der_hex"].as_str().unwrap()).as_slice()
        );

        let pin = spki_sha256(&spki);
        assert_eq!(pin.to_hex(), entry["spki_sha256_hex"].as_str().unwrap());
        assert_eq!(
            pin.to_b64url(),
            entry["spki_sha256_b64url"].as_str().unwrap()
        );
        assert_eq!(
            SpkiPin::from_b64url(entry["spki_sha256_b64url"].as_str().unwrap()).unwrap(),
            pin
        );
        assert_eq!(pin.short_fp(), entry["spki_short_fp"].as_str().unwrap());
        assert_eq!(derive_id(&spki), entry["derived_id"].as_str().unwrap());

        // Re-signing the same PKCS#8 key produces the exact same SPKI, pin, and derived_id.
        let pkcs8_der = STANDARD
            .decode(entry["private_key_pkcs8_der_b64"].as_str().unwrap())
            .unwrap();
        let rebuilt = DeviceIdentity::from_pkcs8_der(&pkcs8_der).unwrap();
        assert_eq!(rebuilt.spki_der, spki);
        assert_eq!(rebuilt.pin, pin);
        assert_eq!(rebuilt.device_id, entry["derived_id"].as_str().unwrap());
    }

    for item in doc["pairing_tags"].as_array().unwrap() {
        let tok: [u8; 16] = decode_hex(item["tok_bytes_hex"].as_str().unwrap())
            .try_into()
            .unwrap();
        assert_eq!(pair_tag(&tok), item["pair_tag_hex"].as_str().unwrap());
    }

    // Wire pv-3 framing, demux, and Annex B vectors
    let welcome = &doc["wire_pv3"]["welcome"];
    let welcome_bytes = welcome["payload_utf8"].as_str().unwrap().as_bytes();
    assert_eq!(
        encode_frame(welcome_bytes),
        decode_hex(welcome["framed_hex"].as_str().unwrap())
    );
    assert_eq!(classify(welcome_bytes), Channel::Control);

    let hello = &doc["wire_pv3"]["hello"];
    let hello_bytes = hello["payload_utf8"].as_str().unwrap().as_bytes();
    assert_eq!(
        encode_frame(hello_bytes),
        decode_hex(hello["framed_hex"].as_str().unwrap())
    );
    assert_eq!(classify(hello_bytes), Channel::Control);

    let video = &doc["wire_pv3"]["video_keyframe"];
    let video_payload = decode_hex(video["payload_hex"].as_str().unwrap());
    assert_eq!(
        encode_frame(&video_payload),
        decode_hex(video["framed_hex"].as_str().unwrap())
    );
    assert_eq!(classify(&video_payload), Channel::Video);
    let (tele, annexb) = strip_telemetry(&video_payload);
    let tele = tele.expect("telemetry prefix");
    assert_eq!(tele.cap, 1000.5);
    assert_eq!(tele.snd, 1002.25);
    assert_eq!(annexb, decode_hex(video["annexb_hex"].as_str().unwrap()));
    assert_eq!(walk_nal_types(&video_payload), vec![7, 8, 5]);
}

#[test]
fn generated_x509_v3_profile_matches_rfc5280_and_rustls_webpki() {
    let id = DeviceIdentity::generate().expect("generate DeviceIdentity");
    let (rem, cert) = X509Certificate::from_der(&id.cert_der).expect("parse DER");
    assert!(rem.is_empty());
    assert_eq!(cert.version(), X509Version::V3);
    // Self-signature must verify cryptographically via ring ECDSA P-256 SHA-256.
    let raw_pub = &id.spki_der[SPKI_P256_PREFIX.len()..];
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, raw_pub)
        .verify(cert.tbs_certificate.as_ref(), cert.signature_value.as_ref())
        .expect("self-signed ECDSA signature valid");

    // Verify notBefore is UTCTime 250101000000Z and notAfter is GeneralizedTime 99991231235959Z.
    assert_eq!(
        cert.validity().not_before.to_datetime().year(),
        2025,
        "notBefore year"
    );
    assert_eq!(
        cert.validity().not_after.to_datetime().year(),
        9999,
        "notAfter no-expiration sentinel year"
    );
    // Confirm raw DER tags: 0x17 for UTCTime "250101000000Z" and 0x18 for GeneralizedTime "99991231235959Z".
    assert!(
        id.cert_der
            .windows(15)
            .any(|w| w == b"\x17\x0d250101000000Z"),
        "notBefore must be ASN.1 UTCTime 250101000000Z"
    );
    assert!(
        id.cert_der
            .windows(17)
            .any(|w| w == b"\x18\x0f99991231235959Z"),
        "notAfter must be ASN.1 GeneralizedTime 99991231235959Z"
    );

    let bc = cert
        .basic_constraints()
        .expect("BasicConstraints")
        .expect("present");
    assert!(bc.critical);
    assert!(!bc.value.ca);

    let ku = cert.key_usage().expect("KeyUsage").expect("present");
    assert!(ku.critical);
    assert!(ku.value.digital_signature());

    let eku = cert
        .extended_key_usage()
        .expect("ExtendedKeyUsage")
        .expect("present");
    assert!(eku.value.server_auth);
    assert!(eku.value.client_auth);

    let san = cert
        .subject_alternative_name()
        .expect("SAN")
        .expect("present");
    let expected_dns = format!("{}.sidecarchy.local", id.device_id);
    assert!(san.value.general_names.iter().any(|n| match n {
        x509_parser::extensions::GeneralName::DNSName(d) => *d == expected_dns,
        _ => false,
    }));
}

async fn spawn_mtls_server(
    server_id: DeviceIdentity,
    allowed_client_pins: Vec<SpkiPin>,
    alpn: &'static [u8],
) -> (
    SocketAddr,
    tokio::task::JoinHandle<anyhow::Result<(Option<String>, Option<Vec<u8>>)>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = build_mtls_server_acceptor(&server_id, allowed_client_pins, alpn).unwrap();

    let handle = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await?;
        let mut tls = acceptor.accept(tcp).await?;
        let (_, conn) = tls.get_ref();
        let sni = conn.server_name().map(str::to_owned);
        let negotiated_alpn = conn.alpn_protocol().map(|a| a.to_vec());

        // Require exact ALPN on server side too.
        anyhow::ensure!(
            negotiated_alpn.as_deref() == Some(alpn),
            "server negotiated ALPN mismatch"
        );

        let hello = serde_json::json!({
            "type": "hello",
            "pixelsWide": 2732,
            "pixelsHigh": 2048,
            "scale": 2.0,
            "device": "iPad",
            "id": server_id.device_id,
            "pv": 3,
        });
        write_frame(&mut tls, hello.to_string().as_bytes()).await?;
        tls.flush().await?;

        let frame = read_frame(&mut tls, LengthLimits::sender_to_receiver()).await?;
        assert!(frame.starts_with(b"{\"type\":\"welcome\""));
        Ok((sni, negotiated_alpn))
    });
    (addr, handle)
}

#[tokio::test]
async fn positive_mtls_handshake_verifies_sni_disabled_alpn_and_framing() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);

    let (addr, server_task) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], ALPN_STREAMING).await;

    let (mut stream, peer) = dial_mtls_streaming(addr, &sender, receiver.pin)
        .await
        .expect("mTLS handshake succeeds");
    assert_eq!(peer.alpn, ALPN_STREAMING);
    assert_eq!(peer.peer_pin, receiver.pin);
    assert_eq!(peer.peer_id, receiver.device_id);

    let (mut r, mut w) = split(&mut stream);
    let hello_raw = read_frame(&mut r, LengthLimits::receiver_to_sender())
        .await
        .expect("read hello");
    match parse_inbound(&hello_raw) {
        Some(opendisplay_hypr::wire::Inbound::Hello(h)) => {
            assert_eq!(h.id.as_deref(), Some(receiver.device_id.as_str()));
            assert_eq!(h.pv, Some(3));
        }
        other => panic!("expected Hello, got {other:?}"),
    }

    let welcome = encode_control(&Outbound::Welcome { pv: 3, min: 1 }).unwrap();
    write_frame(&mut w, &welcome).await.unwrap();
    w.flush().await.unwrap();

    let (sni, alpn) = server_task.await.unwrap().expect("server accepted cleanly");
    assert_eq!(sni, None, "enable_sni = false must not transmit SNI");
    assert_eq!(alpn.as_deref(), Some(ALPN_STREAMING));
}

#[tokio::test]
async fn generated_identities_complete_mtls_handshake() {
    let sender = DeviceIdentity::generate().unwrap();
    let receiver = DeviceIdentity::generate().unwrap();
    let (addr, server_task) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], ALPN_STREAMING).await;

    let (mut stream, peer) = dial_mtls_streaming(addr, &sender, receiver.pin)
        .await
        .expect("generated identities complete TLS 1.3 mTLS");
    assert_eq!(peer.peer_pin, receiver.pin);
    assert_eq!(peer.peer_id, receiver.device_id);

    let _ = read_frame(&mut stream, LengthLimits::receiver_to_sender())
        .await
        .unwrap();
    let welcome = encode_control(&Outbound::Welcome { pv: 3, min: 1 }).unwrap();
    write_frame(&mut stream, &welcome).await.unwrap();
    stream.flush().await.unwrap();
    server_task.await.unwrap().unwrap();
}

#[tokio::test]
async fn rejects_wrong_server_spki_pin() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);
    let rogue = identity_from_vector(&doc["identities"]["rogue"]);

    let (addr, _server) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], ALPN_STREAMING).await;

    // Client expects rogue's pin, server presents receiver's cert -> rejected.
    let err = dial_mtls_streaming(addr, &sender, rogue.pin)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("TLS 1.3 mTLS handshake failed"));
}

#[tokio::test]
async fn rejects_wrong_client_spki_pin() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);
    let rogue = identity_from_vector(&doc["identities"]["rogue"]);

    // Server authorizes only sender, but rogue dials.
    let (addr, server_task) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], ALPN_STREAMING).await;

    let client_res = dial_mtls_streaming(addr, &rogue, receiver.pin).await;
    let server_res = server_task.await.unwrap();
    assert!(
        server_res.is_err(),
        "server must reject unauthorized client SPKI"
    );
    // In TLS 1.3, client may see alert during connect or on first read; ensure either connect or read fails.
    if let Ok((mut stream, _)) = client_res {
        let read_res = read_frame(&mut stream, LengthLimits::receiver_to_sender()).await;
        assert!(
            read_res.is_err(),
            "connection must close on rejected client"
        );
    }
}

#[tokio::test]
async fn rejects_valid_pinned_server_cert_with_wrong_private_key() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);
    let rogue = identity_from_vector(&doc["identities"]["rogue"]);

    // Forged server presents receiver's exact pinned cert DER, but signs TLS 1.3 CertificateVerify with rogue's private key!
    let forged_server =
        DeviceIdentity::from_cert_and_pkcs8_der(receiver.cert_der.clone(), rogue.pkcs8_der.clone())
            .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Note: rustls `with_single_cert` checks cert/key consistency on server construction unless
    // we provide a custom `ResolvesServerCert` returning the mismatched CertifiedKey.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let rogue_signing_key = provider
        .key_provider
        .load_private_key(PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            forged_server.pkcs8_der.clone(),
        )))
        .unwrap();
    let mismatched_ck = Arc::new(rustls::sign::CertifiedKey::new(
        vec![CertificateDer::from(forged_server.cert_der.clone())],
        rogue_signing_key,
    ));

    #[derive(Debug)]
    struct FixedServerCert(Arc<rustls::sign::CertifiedKey>);
    impl rustls::server::ResolvesServerCert for FixedServerCert {
        fn resolve(
            &self,
            _client_hello: rustls::server::ClientHello<'_>,
        ) -> Option<Arc<rustls::sign::CertifiedKey>> {
            Some(Arc::clone(&self.0))
        }
    }

    let verifier = Arc::new(PinnedSpkiClientVerifier::new(vec![sender.pin]));
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_client_cert_verifier(verifier)
        .with_cert_resolver(Arc::new(FixedServerCert(mismatched_ck)));
    cfg.alpn_protocols = vec![ALPN_STREAMING.to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(cfg));

    tokio::spawn(async move {
        if let Ok((tcp, _)) = listener.accept().await {
            let _ = acceptor.accept(tcp).await;
        }
    });

    let err = dial_mtls_streaming(addr, &sender, receiver.pin)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("TLS 1.3 mTLS handshake failed"),
        "client must reject valid pinned cert signed by wrong private key: {err:#}"
    );
}

#[tokio::test]
async fn rejects_valid_pinned_client_cert_with_wrong_private_key() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);
    let rogue = identity_from_vector(&doc["identities"]["rogue"]);

    // Forged client presents sender's exact pinned cert DER, but signs TLS 1.3 CertificateVerify with rogue's private key!
    let forged_client =
        DeviceIdentity::from_cert_and_pkcs8_der(sender.cert_der.clone(), rogue.pkcs8_der.clone())
            .unwrap();

    let (addr, server_task) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], ALPN_STREAMING).await;

    let client_res = dial_mtls_streaming(addr, &forged_client, receiver.pin).await;
    let server_res = server_task.await.unwrap();
    assert!(
        server_res.is_err(),
        "server MUST reject valid pinned client cert signed by wrong private key"
    );
    if let Ok((mut stream, _)) = client_res {
        assert!(
            read_frame(&mut stream, LengthLimits::receiver_to_sender())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn rejects_server_that_omits_client_authentication() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(receiver.pkcs8_der.clone()));
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(receiver.cert_der.clone())], key)
        .unwrap();
    cfg.alpn_protocols = vec![ALPN_STREAMING.to_vec()];
    let acceptor = TlsAcceptor::from(Arc::new(cfg));

    tokio::spawn(async move {
        if let Ok((tcp, _)) = listener.accept().await {
            let _ = acceptor.accept(tcp).await;
        }
    });

    let err = dial_mtls_streaming(addr, &sender, receiver.pin)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("did not request mutual TLS client authentication"),
        "unexpected error: {err:#}"
    );
}

#[tokio::test]
async fn rejects_missing_and_wrong_alpn_on_both_sides() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);

    // Case 1: Server offers NO ALPN -> client rejects post-handshake.
    let (addr_no_alpn, _) = spawn_mtls_server(receiver.clone(), vec![sender.pin], b"").await;
    let err = dial_mtls_streaming(addr_no_alpn, &sender, receiver.pin)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("ALPN mismatch"),
        "expected ALPN mismatch, got: {err:#}"
    );

    // Case 2: Server offers wrong ALPN -> handshake fails with NoApplicationProtocol.
    let (addr_wrong_alpn, _) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], b"wrong-proto/1").await;
    let err = dial_mtls_streaming(addr_wrong_alpn, &sender, receiver.pin)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("TLS 1.3 mTLS handshake failed")
            || format!("{err:#}").contains("ALPN mismatch"),
        "unexpected error: {err:#}"
    );

    // Case 3: Client omits ALPN -> server rejects post-handshake.
    let (addr_srv, srv_task) =
        spawn_mtls_server(receiver.clone(), vec![sender.pin], ALPN_STREAMING).await;
    let (cfg, _) = build_mtls_client_config(&sender, receiver.pin, b"").unwrap();
    let connector = TlsConnector::from(Arc::new(cfg));
    let tcp = TcpStream::connect(addr_srv).await.unwrap();
    let _ = connector
        .connect(ServerName::try_from("sidecarchy.invalid").unwrap(), tcp)
        .await;
    assert!(
        srv_task.await.unwrap().is_err(),
        "server must reject missing client ALPN"
    );
}

#[tokio::test]
async fn rejects_tls12_downgrade_attempt() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);

    // Wire-level TLS 1.2 ServerHello downgrade attempt over loopback TCP is rejected.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut tcp, _)) = listener.accept().await {
            use tokio::io::AsyncReadExt;
            let mut buf = [0u8; 512];
            let _ = tcp.read(&mut buf).await;
            let mut sh = vec![
                0x02, 0x00, 0x00, 0x26, // Handshake: ServerHello, len 38
                0x03, 0x03, // TLS 1.2
            ];
            sh.extend_from_slice(&[0x42u8; 32]);
            sh.extend_from_slice(&[0x00, 0xc0, 0x2b, 0x00]);
            let mut rec = vec![0x16, 0x03, 0x03, 0x00, sh.len() as u8];
            rec.extend_from_slice(&sh);
            let _ = tcp.write_all(&rec).await;
            let _ = tcp.flush().await;
        }
    });

    let err = dial_mtls_streaming(addr, &sender, receiver.pin)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("TLS 1.3 mTLS handshake failed"));
}

#[tokio::test]
async fn resumption_disabled_forces_fresh_handshake_on_reconnect() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = build_mtls_server_acceptor(&receiver, vec![sender.pin], ALPN_STREAMING).unwrap();

    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            assert!(
                tls.get_ref().1.peer_certificates().is_some(),
                "fresh mutual auth must occur on every reconnect"
            );
            drop(tls);
        }
    });

    for _ in 0..2 {
        let (tls, peer) = dial_mtls_streaming(addr, &sender, receiver.pin)
            .await
            .expect("fresh handshake");
        assert_eq!(peer.peer_pin, receiver.pin);
        drop(tls);
    }
    srv.await.unwrap();
}

#[tokio::test]
async fn rejects_plaintext_tcp_peer() {
    let doc = load_vectors();
    let sender = identity_from_vector(&doc["identities"]["sender"]);
    let receiver = identity_from_vector(&doc["identities"]["receiver"]);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    tokio::spawn(async move {
        if let Ok((mut tcp, _)) = listener.accept().await {
            let _ = tcp.write_all(b"\x00\x00\x00\x10{\"type\":\"hello\"}").await;
            let _ = tcp.flush().await;
        }
    });

    let err = dial_mtls(
        addr,
        &sender,
        receiver.pin,
        ALPN_STREAMING,
        Duration::from_secs(2),
    )
    .await
    .unwrap_err();
    assert!(format!("{err:#}").contains("TLS 1.3 mTLS handshake failed"));
}
