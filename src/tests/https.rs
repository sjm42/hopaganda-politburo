use std::path::{Path, PathBuf};

use rustls::{ClientConfig, ProtocolVersion, RootCertStore, SupportedProtocolVersion, crypto::aws_lc_rs};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::tls;

pub(super) fn write_certificates(dir: &Path) -> (PathBuf, PathBuf) {
    let identities = vec!["localhost".to_string(), "127.0.0.1".to_string()];
    let rcgen::CertifiedKey { cert, signing_key } = rcgen::generate_simple_self_signed(identities).unwrap();
    let cert_path = dir.join("fictional-server.pem");
    let key_path = dir.join("fictional-server-key.pem");
    std::fs::write(&cert_path, cert.pem()).unwrap();
    std::fs::write(&key_path, signing_key.serialize_pem()).unwrap();
    (cert_path, key_path)
}

#[tokio::test]
async fn tls13_http11_alpn_only_and_no_early_data() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = write_certificates(dir.path());
    let server = tls::server_config(&cert, &key).unwrap();
    assert_eq!(server.max_early_data_size, 0);
    assert!(!server.send_half_rtt_data);
    let mut roots = RootCertStore::empty();
    let pem = std::fs::read(cert).unwrap();
    roots
        .add(rustls_pemfile::certs(&mut pem.as_slice()).next().unwrap().unwrap())
        .unwrap();

    for (version, alpn, ok) in [
        (&rustls::version::TLS13, &b"http/1.1"[..], true),
        (&rustls::version::TLS12, &b"http/1.1"[..], false),
        (&rustls::version::TLS13, &b"h2"[..], false),
    ] {
        let version: &'static SupportedProtocolVersion = version;
        let mut client = ClientConfig::builder_with_provider(aws_lc_rs::default_provider().into())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_root_certificates(roots.clone())
            .with_no_client_auth();
        client.alpn_protocols = vec![alpn.to_vec()];
        let client = TlsConnector::from(std::sync::Arc::new(client));
        let acceptor = TlsAcceptor::from(server.clone());
        let (left, right) = tokio::io::duplex(8192);
        let (client, accepted) = tokio::join!(
            client.connect("localhost".try_into().unwrap(), left),
            acceptor.accept(right)
        );
        assert_eq!(accepted.is_ok(), ok);
        assert_eq!(client.is_ok(), ok);
        if let Ok(stream) = accepted {
            assert_eq!(stream.get_ref().1.protocol_version(), Some(ProtocolVersion::TLSv1_3));
            assert_eq!(stream.get_ref().1.alpn_protocol(), Some(alpn));
        }
    }
}
