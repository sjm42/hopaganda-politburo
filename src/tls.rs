use std::{
    fs::File,
    io::BufReader,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result};
use axum::Router;
use hyper::server::conn::http1;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use rumqttc::{TlsConfiguration, Transport};
use rustls::{ClientConfig, RootCertStore, ServerConfig, crypto::aws_lc_rs, pki_types::CertificateDer};
use serde::Deserialize;
use tokio::{net::TcpListener, sync::Semaphore, task::JoinSet, time::timeout};
use tokio_rustls::TlsAcceptor;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listener {
    pub bind: SocketAddr,
    pub certificate: PathBuf,
    pub key: PathBuf,
}

impl Listener {
    pub async fn open(&self) -> Result<(TcpListener, TlsAcceptor)> {
        let acceptor = server_config(&self.certificate, &self.key)?;
        let listener = TcpListener::bind(self.bind)
            .await
            .with_context(|| format!("bind HTTPS on {}", self.bind))?;
        Ok((listener, TlsAcceptor::from(acceptor)))
    }
}

fn certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    rustls_pemfile::certs(&mut BufReader::new(
        File::open(path).with_context(|| format!("open {}", path.display()))?,
    ))
    .collect::<std::io::Result<_>>()
    .with_context(|| format!("parse certificates in {}", path.display()))
}

pub fn fingerprint(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let chain = certificates(path)?;
    let cert = chain.first().context("device TLS chain is empty")?;
    Ok(hex::encode(Sha256::digest(cert.as_ref())))
}

pub fn server_config(certificate: &Path, key: &Path) -> Result<Arc<ServerConfig>> {
    let certs = certificates(certificate)?;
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
