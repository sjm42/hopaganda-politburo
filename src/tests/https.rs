use std::path::{Path, PathBuf};

use rustls::{ClientConfig, ProtocolVersion, RootCertStore, SupportedProtocolVersion, crypto::aws_lc_rs};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use crate::{Config, auth::Auth, http, storage::Storage, tls};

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
async fn operator_listener_accepts_tls_or_loopback_http_and_refuses_incomplete_settings() {
    let temp = tempfile::tempdir().unwrap();
    let (cert, key) = write_certificates(temp.path());
    let mut config: toml::Value = toml::from_str(include_str!("../../politburo.example.toml")).unwrap();
    config["operator"]["certificate"] = cert.to_str().unwrap().into();
    config["operator"]["key"] = key.to_str().unwrap().into();
    let parse = |value: &toml::Value| -> Config { value.clone().try_into().unwrap() };
    let bind = "127.0.0.1:0".parse().unwrap();
    let (_, tls) = parse(&config).operator.open(bind).await.unwrap();
    assert!(tls.is_some());

    for field in ["certificate", "key"] {
        let mut incomplete = config.clone();
        incomplete["operator"].as_table_mut().unwrap().remove(field);
        let error = incomplete.try_into::<Config>().err().unwrap();
        assert!(error.to_string().contains("[operator].certificate and [operator].key"));

        let mut missing = config.clone();
        missing["device"].as_table_mut().unwrap().remove(field);
        assert!(missing.try_into::<Config>().is_err(), "device must require {field}");
    }

    let operator = config["operator"].as_table_mut().unwrap();
    operator.remove("certificate");
    operator.remove("key");
    operator.remove("bind");
    let config = parse(&config);
    assert_eq!(config.listener_binds().unwrap().0.to_string(), "127.0.0.1:65317");
    for address in ["0.0.0.0:0", "[::]:0", "192.0.2.10:0"] {
        let error = config.operator.open(address.parse().unwrap()).await.err().unwrap();
        let message = error.to_string();
        assert!(message.contains("requires a loopback bind"), "{message}");
        assert!(message.contains("password and session cookies would cross the network unencrypted"));
    }

    let (listener, tls) = config.operator.open(bind).await.unwrap();
    assert!(tls.is_none());
    let address = listener.local_addr().unwrap();
    let (storage, owner) = Storage::open(temp.path(), false).await.unwrap();
    let router = http::operator(storage, Auth::new(super::PHC.clone()).unwrap(), None).unwrap();
    let server = tokio::spawn(crate::serve_operator(listener, tls, router));
    let response = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("http://{address}/login"))
        .header("Host", "politburo.example.test")
        .header("X-Forwarded-Proto", "https")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let cookie = response.headers()[reqwest::header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("__Host-politburo-login=") && cookie.contains("; Secure;"));
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
    owner.await.unwrap();
}

#[tokio::test]
async fn tls13_http11_alpn_only_and_no_early_data() {
    let dir = tempfile::tempdir().unwrap();
    let (cert, key) = write_certificates(dir.path());
    let (server, identity) = tls::device_config(&cert, &key, 63749, None).unwrap();
    assert_eq!(server.max_early_data_size, 0);
    assert!(!server.send_half_rtt_data);
    let mut roots = RootCertStore::empty();
    let pem = std::fs::read(cert).unwrap();
    let leaf = rustls_pemfile::certs(&mut pem.as_slice()).next().unwrap().unwrap();
    use sha2::{Digest, Sha256};
    assert_eq!(identity.fingerprint, hex::encode(Sha256::digest(leaf.as_ref())));
    assert!(identity.enrollment_url.is_none());
    roots.add(leaf).unwrap();

    for (name, version, alpn, ok) in [
        ("localhost", &rustls::version::TLS13, &b"http/1.1"[..], true),
        ("127.0.0.1", &rustls::version::TLS13, &b"http/1.1"[..], true),
        ("wrong.example.test", &rustls::version::TLS13, &b"http/1.1"[..], false),
        ("localhost", &rustls::version::TLS12, &b"http/1.1"[..], false),
        ("localhost", &rustls::version::TLS13, &b"h2"[..], false),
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
        let (client, accepted) = tokio::join!(client.connect(name.try_into().unwrap(), left), acceptor.accept(right));
        assert_eq!(client.is_ok(), ok, "{name}");
        if ok {
            let stream = accepted.unwrap();
            assert_eq!(stream.get_ref().1.protocol_version(), Some(ProtocolVersion::TLSv1_3));
            assert_eq!(stream.get_ref().1.alpn_protocol(), Some(alpn));
        }
    }
}

#[test]
fn device_certificate_refuses_incompatible_leaves() {
    use rcgen::{CertificateParams, KeyPair, PKCS_ECDSA_P256_SHA256, PKCS_ED25519, date_time_ymd};

    let dir = tempfile::tempdir().unwrap();
    let cert_path = dir.path().join("fictional-device.pem");
    let key_path = dir.path().join("fictional-device-key.pem");
    for (algorithm, names, first_year, last_year, expected_error) in [
        (
            &PKCS_ED25519,
            vec!["relay.example.test".to_owned()],
            2000,
            2100,
            "Ed25519",
        ),
        (
            &PKCS_ECDSA_P256_SHA256,
            vec![],
            2000,
            2100,
            "subject alternative name (SAN)",
        ),
        (
            &PKCS_ECDSA_P256_SHA256,
            vec!["relay.example.test".to_owned()],
            2100,
            2200,
            "not yet valid",
        ),
        (
            &PKCS_ECDSA_P256_SHA256,
            vec!["relay.example.test".to_owned()],
            1999,
            2000,
            "has expired",
        ),
    ] {
        let key = KeyPair::generate_for(algorithm).unwrap();
        let mut params = CertificateParams::new(names).unwrap();
        params.not_before = date_time_ymd(first_year, 1, 1);
        params.not_after = date_time_ymd(last_year, 1, 1);
        std::fs::write(&cert_path, params.self_signed(&key).unwrap().pem()).unwrap();
        std::fs::write(&key_path, key.serialize_pem()).unwrap();

        let error = tls::device_config(&cert_path, &key_path, 63749, None).unwrap_err();
        assert!(error.to_string().contains(expected_error), "{error:#}");
    }
}

#[test]
fn enrollment_url_uses_the_device_port_and_a_certificate_name() {
    let dir = tempfile::tempdir().unwrap();
    let cert_path = dir.path().join("fictional-device.pem");
    let key_path = dir.path().join("fictional-device-key.pem");
    let install = |names: &[&str]| {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>())
                .unwrap();
        std::fs::write(&cert_path, cert.pem()).unwrap();
        std::fs::write(&key_path, signing_key.serialize_pem()).unwrap();
    };
    let url =
        |host| tls::device_config(&cert_path, &key_path, 61843, host).map(|(_, identity)| identity.enrollment_url);
    install(&["device.example.test", "192.0.2.10"]);
    assert_eq!(url(None).unwrap().as_deref(), Some("https://device.example.test:61843"));
    install(&["192.0.2.10", "127.0.0.1"]);
    assert_eq!(url(None).unwrap().as_deref(), Some("https://192.0.2.10:61843"));

    install(&["device.example.test", "mqtt.example.test", "192.0.2.10"]);
    assert!(url(None).unwrap().is_none());
    assert_eq!(
        url(Some("DEVICE.example.test")).unwrap().as_deref(),
        Some("https://device.example.test:61843")
    );
    assert!(
        url(Some("operator.example.test"))
            .unwrap_err()
            .to_string()
            .contains("certificate SAN")
    );
    for bad in [
        "127.0.0.1",
        "0.0.0.0",
        "https://device.example.test",
        "device.example.test:61843",
    ] {
        assert!(
            url(Some(bad))
                .unwrap_err()
                .to_string()
                .contains("DNS name or usable IPv4"),
            "{bad}"
        );
    }

    install(&["*.example.test"]);
    assert!(url(None).unwrap().is_none());
    assert_eq!(
        url(Some("device.example.test")).unwrap().as_deref(),
        Some("https://device.example.test:61843")
    );
}
