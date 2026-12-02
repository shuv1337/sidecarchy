//! Loopback-only TLS receiver fixture. Never uses the production iPad or credentials.
use std::sync::Arc;

use opendisplay_hypr::transport::tls::{ALPN, WifiTls};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, ExtendedKeyUsagePurpose, IsCa, KeyPair,
};
use rustls::pki_types::PrivateKeyDer;
use rustls::{RootCertStore, ServerConfig, server::WebPkiClientVerifier};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

struct Pairing {
    ca: Certificate,
    server: Certificate,
    server_key: KeyPair,
    client: Certificate,
    client_key: KeyPair,
}

impl Pairing {
    fn new() -> Self {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca = CertificateParams::new(Vec::new()).unwrap();
        ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca = ca.self_signed(&ca_key).unwrap();
        let mut server = CertificateParams::new(vec!["127.0.0.1".to_owned()]).unwrap();
        server.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        let server_key = KeyPair::generate().unwrap();
        let server = server.signed_by(&server_key, &ca, &ca_key).unwrap();
        let client_key = KeyPair::generate().unwrap();
        let client = Self::sender_cert(&ca, &ca_key, &client_key);
        Self {
            ca,
            server,
            server_key,
            client,
            client_key,
        }
    }

    fn sender_cert(ca: &Certificate, ca_key: &KeyPair, key: &KeyPair) -> Certificate {
        let mut client = CertificateParams::new(Vec::new()).unwrap();
        client.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        client.signed_by(key, ca, ca_key).unwrap()
    }

    fn sender(&self, host: &str, port: u16, trust: &Certificate) -> WifiTls {
        WifiTls::from_pem(
            host,
            port,
            trust.pem().as_bytes(),
            self.client.pem().as_bytes(),
            self.client_key.serialize_pem().as_bytes(),
        )
        .unwrap()
    }

    fn acceptor(&self, ask_client: bool, alpn: bool) -> TlsAcceptor {
        let builder =
            ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .unwrap();
        let builder = if ask_client {
            let mut roots = RootCertStore::empty();
            roots.add(self.ca.der().clone()).unwrap();
            let verifier = WebPkiClientVerifier::builder(Arc::new(roots))
                .build()
                .unwrap();
            builder.with_client_cert_verifier(verifier)
        } else {
            builder.with_no_client_auth()
        };
        let mut cfg = builder
            .with_single_cert(
                vec![self.server.der().clone()],
                PrivateKeyDer::Pkcs8(self.server_key.serialize_der().into()),
            )
            .unwrap();
        if alpn {
            cfg.alpn_protocols = vec![ALPN.to_vec()];
        }
        Arc::new(cfg).into()
    }
}

async fn accept_one(listener: &TcpListener) -> TcpStream {
    listener.accept().await.unwrap().0
}

#[tokio::test]
async fn mutually_authenticated_display_and_control_share_the_encrypted_stream() {
    let pair = Pairing::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = pair.acceptor(true, true);
    let server = tokio::spawn(async move {
        let mut stream = acceptor.accept(accept_one(&listener).await).await.unwrap();
        assert_eq!(stream.get_ref().1.peer_certificates().unwrap().len(), 1);
        stream.write_all(b"touch").await.unwrap();
        let mut data = [0; 5];
        stream.read_exact(&mut data).await.unwrap();
        assert_eq!(&data, b"frame");
    });
    let mut stream = pair
        .sender("127.0.0.1", port, &pair.ca)
        .dial()
        .await
        .unwrap();
    let mut data = [0; 5];
    stream.read_exact(&mut data).await.unwrap();
    assert_eq!(&data, b"touch");
    stream.write_all(b"frame").await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn rejects_wrong_ca_or_wrong_server_name() {
    let pair = Pairing::new();
    let other = Pairing::new();
    for (host, trust) in [("127.0.0.1", &other.ca), ("localhost", &pair.ca)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = pair.acceptor(true, true);
        let peer =
            tokio::spawn(
                async move { acceptor.accept(accept_one(&listener).await).await.is_err() },
            );
        assert!(pair.sender(host, port, trust).dial().await.is_err());
        assert!(peer.await.unwrap());
    }
}

#[tokio::test]
async fn rejects_a_tls_receiver_that_omits_sender_authentication_or_alpn() {
    let pair = Pairing::new();
    for (require_sender, alpn) in [(false, true), (true, false)] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let acceptor = pair.acceptor(require_sender, alpn);
        let peer = tokio::spawn(async move {
            let _ = acceptor.accept(accept_one(&listener).await).await;
        });
        let error = pair
            .sender("127.0.0.1", port, &pair.ca)
            .dial()
            .await
            .unwrap_err();
        assert!(error.to_string().contains(if alpn {
            "sender authentication"
        } else {
            "OpenDisplay TLS"
        }));
        peer.await.unwrap();
    }
}

#[tokio::test]
async fn receiver_rejects_an_untrusted_sender_certificate() {
    let pair = Pairing::new();
    let other = Pairing::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = pair.acceptor(true, true);
    let receive =
        tokio::spawn(async move { acceptor.accept(accept_one(&listener).await).await.is_err() });
    // The other sender still trusts the legitimate receiver.
    if let Ok(mut stream) = other.sender("127.0.0.1", port, &pair.ca).dial().await {
        // TLS 1.3 can complete locally before the server rejects the client certificate.
        // No receiver protocol bytes are delivered in that case.
        let mut byte = [0; 1];
        assert!(stream.read_exact(&mut byte).await.is_err());
    }
    assert!(receive.await.unwrap());
}

#[tokio::test]
async fn reconnect_to_plaintext_peer_cannot_downgrade() {
    let pair = Pairing::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = pair.acceptor(true, true);
    let peer = tokio::spawn(async move {
        let mut tls = acceptor.accept(accept_one(&listener).await).await.unwrap();
        tls.write_all(b"ready").await.unwrap();
        drop(tls);
        let mut plain = accept_one(&listener).await;
        plain.write_all(b"legacy OpenDisplay hello").await.unwrap();
        let mut header = [0; 1];
        plain.read_exact(&mut header).await.unwrap();
        assert_eq!(
            header[0], 22,
            "the reconnect begins with TLS, not OpenDisplay"
        );
    });
    let client = pair.sender("127.0.0.1", port, &pair.ca);
    let mut data = [0; 5];
    client
        .dial()
        .await
        .unwrap()
        .read_exact(&mut data)
        .await
        .unwrap();
    assert_eq!(&data, b"ready");
    assert!(client.dial().await.is_err());
    peer.await.unwrap();
}

#[test]
fn credential_loading_rejects_loose_or_symlinked_private_keys() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let pair = Pairing::new();
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    let cert = dir.path().join("client.pem");
    let key = dir.path().join("key.pem");
    let link = dir.path().join("link.pem");
    std::fs::write(&ca, pair.ca.pem()).unwrap();
    std::fs::write(&cert, pair.client.pem()).unwrap();
    std::fs::write(&key, pair.client_key.serialize_pem()).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(WifiTls::load("127.0.0.1", 9000, &ca, &cert, &key).is_err());
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(WifiTls::load("127.0.0.1", 9000, &ca, &cert, &key).is_ok());
    symlink(&key, &link).unwrap();
    assert!(WifiTls::load("127.0.0.1", 9000, &ca, &cert, &link).is_err());
}

#[tokio::test]
async fn explicit_cli_streams_real_protocol_frames_over_tls() {
    use opendisplay_hypr::wire::{Channel, LengthLimits, classify, read_frame, write_frame};
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::Duration;

    let pair = Pairing::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    let cert = dir.path().join("client.pem");
    let key = dir.path().join("key.pem");
    std::fs::write(&ca, pair.ca.pem()).unwrap();
    std::fs::write(&cert, pair.client.pem()).unwrap();
    std::fs::write(&key, pair.client_key.serialize_pem()).unwrap();
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mut sender = tokio::process::Command::new(env!("CARGO_BIN_EXE_opendisplay-hypr"))
        .kill_on_drop(true)
        .env("XDG_RUNTIME_DIR", dir.path())
        .stderr(Stdio::null())
        .args([
            "--transport",
            "wifi",
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .arg("--wifi-ca")
        .arg(&ca)
        .arg("--wifi-client-cert")
        .arg(&cert)
        .arg("--wifi-client-key")
        .arg(&key)
        .args(["--source", "testpattern", "--encoder", "x264"])
        .spawn()
        .unwrap();
    let acceptor = pair.acceptor(true, true);
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut rx = acceptor.accept(accept_one(&listener).await).await.unwrap();
        write_frame(
            &mut rx,
            br#"{"type":"hello","pixelsWide":640,"pixelsHigh":480,"scale":1,"pv":3}"#,
        )
        .await
        .unwrap();
        write_frame(&mut rx, br#"{"type":"ping","t":1}"#)
            .await
            .unwrap();
        let mut welcome = false;
        let mut pong = false;
        let mut video = false;
        while !(welcome && pong && video) {
            let frame = read_frame(&mut rx, LengthLimits::sender_to_receiver())
                .await
                .unwrap();
            match classify(&frame) {
                Channel::Control => {
                    let msg: serde_json::Value = serde_json::from_slice(&frame).unwrap();
                    welcome |= msg["type"] == "welcome";
                    pong |= msg["type"] == "pong";
                }
                Channel::Video => video = true,
            }
        }
    })
    .await
    .expect("welcome, pong and H.264 over TLS");
    sender.kill().await.unwrap();
}
