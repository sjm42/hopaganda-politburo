use std::{
    collections::BTreeSet,
    fs::File,
    io::BufReader,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use axum::Router;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use rumqttc::{TlsConfiguration, Transport};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    client::verify_server_name,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, ServerName},
    server::ParsedCertificate,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, sync::Semaphore, task::JoinSet, time::timeout};
use tokio_rustls::TlsAcceptor;
use x509_parser::{extensions::GeneralName, oid_registry::OID_SIG_ED25519, parse_x509_certificate, time::ASN1Time};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OperatorFields {
    bind: Option<SocketAddr>,
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(try_from = "OperatorFields")]
pub struct OperatorListener {
    pub bind: Option<SocketAddr>,
    tls_files: Option<(PathBuf, PathBuf)>,
}

impl TryFrom<OperatorFields> for OperatorListener {
    type Error = &'static str;

    fn try_from(fields: OperatorFields) -> Result<Self, Self::Error> {
        let tls_files = match (fields.certificate, fields.key) {
            (Some(cert), Some(key)) => Some((cert, key)),
            (None, None) => None,
            _ => return Err("[operator].certificate and [operator].key must be set together or both omitted"),
        };
        Ok(Self {
            bind: fields.bind,
            tls_files,
        })
    }
}

impl OperatorListener {
    pub async fn open(&self, bind: SocketAddr) -> Result<(TcpListener, Option<TlsAcceptor>)> {
        let acceptor = match &self.tls_files {
            Some((cert, key)) => Some(TlsAcceptor::from(server_config(cert, key)?)),
            None => {
                ensure!(
                    bind.ip().is_loopback(),
                    "plain HTTP for [operator] requires a loopback bind; the despot password and session cookies \
                     would cross the network unencrypted"
                );
                None
            }
        };
        let listener = TcpListener::bind(bind)
            .await
            .with_context(|| format!("bind operator listener on {bind}"))?;
        Ok((listener, acceptor))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceListener {
    pub bind: Option<SocketAddr>,
    enrollment_host: Option<String>,
    certificate: PathBuf,
    key: PathBuf,
}

#[derive(Debug)]
pub struct DeviceIdentity {
    pub fingerprint: String,
    pub enrollment_url: Option<String>,
}

impl DeviceListener {
    pub async fn open_device(&self, bind: SocketAddr) -> Result<(TcpListener, TlsAcceptor, DeviceIdentity)> {
        let (config, identity) = device_config(
            &self.certificate,
            &self.key,
            bind.port(),
            self.enrollment_host.as_deref(),
        )?;
        let listener = TcpListener::bind(bind)
            .await
            .with_context(|| format!("bind device HTTPS on {bind}"))?;
        Ok((listener, TlsAcceptor::from(config), identity))
    }
}

fn certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    rustls_pemfile::certs(&mut BufReader::new(
        File::open(path).with_context(|| format!("open {}", path.display()))?,
    ))
    .collect::<std::io::Result<_>>()
    .with_context(|| format!("parse certificates in {}", path.display()))
}

fn fingerprint(leaf: &CertificateDer<'_>) -> String {
    hex::encode(Sha256::digest(leaf.as_ref()))
}

pub(crate) fn device_config(
    certificate: &Path,
    key: &Path,
    port: u16,
    enrollment_host: Option<&str>,
) -> Result<(Arc<ServerConfig>, DeviceIdentity)> {
    let chain = certificates(certificate).context("read device HTTPS certificate")?;
    let leaf = chain.first().context("device TLS chain is empty")?;
    let identity = device_identity(leaf, port, enrollment_host)?;
    let config = configure_server(chain, key).context("configure device HTTPS TLS")?;
    Ok((config, identity))
}

fn device_identity(leaf: &CertificateDer<'_>, port: u16, enrollment_host: Option<&str>) -> Result<DeviceIdentity> {
    let (tail, cert) = parse_x509_certificate(leaf.as_ref()).context("parse device HTTPS leaf certificate")?;
    ensure!(tail.is_empty(), "device HTTPS leaf certificate has trailing DER bytes");
    ensure!(
        cert.public_key().algorithm.algorithm != OID_SIG_ED25519,
        "device HTTPS leaf certificate uses an Ed25519 key. Use ECDSA P-256 for relay compatibility"
    );
    let san = cert
        .subject_alternative_name()
        .context("parse device HTTPS subject alternative name (SAN)")?
        .context("device HTTPS leaf certificate needs a DNS or IP subject alternative name (SAN)")?;
    ensure!(
        san.value.general_names.iter().any(|name| match name {
            GeneralName::DNSName(dns) => !dns.is_empty(),
            GeneralName::IPAddress(ip) => matches!(ip.len(), 4 | 16),
            _ => false,
        }),
        "device HTTPS leaf certificate needs a DNS or IP subject alternative name (SAN)"
    );
    let now = ASN1Time::now();
    let validity = cert.validity();
    ensure!(
        now >= validity.not_before,
        "device HTTPS leaf certificate is not yet valid (notBefore {}). Check the server clock",
        validity.not_before
    );
    ensure!(
        now <= validity.not_after,
        "device HTTPS leaf certificate has expired (notAfter {})",
        validity.not_after
    );
    let host = if let Some(host) = enrollment_host {
        let host = host.to_ascii_lowercase();
        let name = relay_host(&host).context("[device].enrollment_host must be a DNS name or usable IPv4 address")?;
        let parsed = ParsedCertificate::try_from(leaf).context("read the device HTTPS certificate for enrollment")?;
        verify_server_name(&parsed, &name)
            .context("[device].enrollment_host must match the device HTTPS certificate SAN")?;
        Some(host)
    } else {
        infer_enrollment_host(&san.value.general_names)
    };
    Ok(DeviceIdentity {
        fingerprint: fingerprint(leaf),
        enrollment_url: host.map(|host| format!("https://{host}:{port}")),
    })
}

fn relay_host(host: &str) -> Option<ServerName<'_>> {
    // The relay enrollment form accepts DNS names and IPv4, without an embedded scheme, port or path.
    if host.len() > 253
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return None;
    }
    let name = ServerName::try_from(host).ok()?;
    let usable = match &name {
        ServerName::DnsName(dns) => {
            let dns = dns.as_ref().trim_end_matches('.');
            dns != "localhost" && !dns.ends_with(".localhost")
        }
        ServerName::IpAddress(ip) => {
            matches!(IpAddr::from(*ip), IpAddr::V4(ip) if usable_enrollment_ip(ip))
        }
        _ => false,
    };
    usable.then_some(name)
}

fn usable_enrollment_ip(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast()
}

fn infer_enrollment_host(names: &[GeneralName<'_>]) -> Option<String> {
    let mut dns_names = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    for name in names {
        match name {
            GeneralName::DNSName(dns) => {
                let host = dns.to_ascii_lowercase();
                if matches!(relay_host(&host), Some(ServerName::DnsName(_))) {
                    dns_names.insert(host);
                }
            }
            GeneralName::IPAddress([a, b, c, d]) => {
                let ip = Ipv4Addr::new(*a, *b, *c, *d);
                if usable_enrollment_ip(ip) {
                    addresses.insert(ip);
                }
            }
            _ => {}
        }
    }
    match (dns_names.len(), addresses.len()) {
        (1, _) => dns_names.into_iter().next(),
        (0, 1) => addresses.first().map(Ipv4Addr::to_string),
        _ => None,
    }
}

pub fn server_config(certificate: &Path, key: &Path) -> Result<Arc<ServerConfig>> {
    configure_server(certificates(certificate)?, key)
}

fn configure_server(certs: Vec<CertificateDer<'static>>, key: &Path) -> Result<Arc<ServerConfig>> {
    let private = rustls_pemfile::private_key(&mut BufReader::new(File::open(key).context("open HTTPS key")?))?
        .context("HTTPS PEM contains no private key")?;
    let mut config = ServerConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_no_client_auth()
        .with_single_cert(certs, private)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.max_early_data_size = 0;
    Ok(config.into())
}

pub fn mqtt_transport(ca: &Path) -> Result<Transport> {
    let mut roots = RootCertStore::empty();
    for cert in certificates(ca)? {
        roots.add(cert).context("invalid MQTT trust anchor")?;
    }
    anyhow::ensure!(!roots.is_empty(), "MQTT CA file contains no certificates");
    let config = ClientConfig::builder_with_provider(aws_lc_rs::default_provider().into())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Transport::tls_with_config(TlsConfiguration::Rustls(config.into())))
}

pub async fn serve(listener: TcpListener, acceptor: TlsAcceptor, router: Router) -> Result<()> {
    let connections = Arc::new(Semaphore::new(128));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            result = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Err(error)) = result {
                    tracing::error!(%error, "HTTPS connection task failed");
                }
            }
            incoming = listener.accept() => {
                let (stream, peer) = incoming.context("accept HTTPS connection")?;
                let Ok(permit) = connections.clone().try_acquire_owned() else { continue };
                let acceptor = acceptor.clone();
                let service = TowerToHyperService::new(router.clone().layer(axum::Extension(peer.ip())));
                tasks.spawn(async move {
                    let _permit = permit;
                    let Ok(Ok(stream)) = timeout(Duration::from_secs(5), acceptor.accept(stream)).await else {
                        return;
                    };
                    let deadline = timeout(
                        Duration::from_secs(120),
                        http1::Builder::new()
                            .timer(TokioTimer::new())
                            .header_read_timeout(Duration::from_secs(10))
                            .serve_connection(TokioIo::new(stream), service),
                    );
                    if let Ok(Err(error)) = deadline.await {
                        tracing::debug!(%error, "HTTP/1.1 connection ended");
                    }
                });
            }
        }
    }
}
