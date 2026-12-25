mod auth;
mod broker;
mod changes;
mod commands;
mod content;
mod device;
mod error;
mod files;
mod http;
mod mqtt;
mod operator;
mod pages;
mod storage;
mod tls;
mod zone;

#[cfg(test)]
mod simulator;
#[cfg(test)]
mod tests;

use std::{
    io::{BufRead, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use hopaganda_proto::DeviceId;
use serde::Deserialize;
use storage::Storage;
use tokio::signal::unix::{SignalKind, signal};

const DEFAULT_OPERATOR_BIND: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 65317);
const DEFAULT_DEVICE_BIND: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 63749);

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[arg(long, default_value = "/etc/politburo/politburo.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start the operator listener, device HTTPS listener and MQTT publisher.
    Serve,
    /// Manage the despot account and Phase 1A relay inventory with the service stopped.
    Admin {
        #[command(subcommand)]
        action: Admin,
    },
    /// Publish a consistent database copy to a new file with the service stopped.
    Snapshot { destination: PathBuf },
}

#[derive(Subcommand)]
enum Admin {
    Bootstrap {
        /// Read one password line from standard input instead of prompting on the terminal.
        #[arg(long)]
        password_stdin: bool,
    },
    ResetPassword,
    AddRelay {
        id: DeviceId,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    state_dir: PathBuf,
    #[serde(default = "backup_retention_days")]
    backup_retention_days: u32,
    #[serde(default = "backup_quota_bytes")]
    backup_quota_bytes: i64,
    operator: tls::OperatorListener,
    device: tls::DeviceListener,
    mqtt: mqtt::Broker,
    broker_control: broker::Control,
}

impl Config {
    fn listener_binds(&self) -> Result<(SocketAddr, SocketAddr)> {
        let operator = self.operator.bind.unwrap_or(DEFAULT_OPERATOR_BIND);
        let device = self.device.bind.unwrap_or(DEFAULT_DEVICE_BIND);
        ensure!(
            operator.port() > 0 && device.port() > 0 && operator.port() != device.port(),
            "operator and device listeners require different nonzero ports"
        );
        Ok((operator, device))
    }
}

fn backup_retention_days() -> u32 {
    storage::DEFAULT_BACKUP_RETENTION_DAYS
}

fn backup_quota_bytes() -> i64 {
    storage::DEFAULT_BACKUP_QUOTA_BYTES
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // RUST_LOG replaces the default: warnings from libraries, and Politburo's own startup and daily events.
    let filter = if std::env::var_os("RUST_LOG").is_some() {
        tracing_subscriber::EnvFilter::from_default_env()
    } else {
        tracing_subscriber::EnvFilter::new("warn,hopaganda_politburo=info")
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(std::io::stderr)
        .init();
    let config: Config = toml::from_str(&std::fs::read_to_string(&cli.config).context("read Politburo config")?)
        .context("parse Politburo config")?;
    match cli.command {
        Command::Serve => serve(config).await,
        Command::Admin { action } => {
            let (storage, owner) = Storage::open(&config.state_dir, false)
                .await
                .context("open Politburo storage")?;
            let result = administer(&storage, action).await;
            drop(storage);
            owner.await?;
            result
        }
        Command::Snapshot { destination } => {
            let (storage, owner) = Storage::open(&config.state_dir, false)
                .await
                .context("open Politburo storage")?;
            let result = storage
                .call(move |db| Box::pin(async move { db.snapshot(&destination).await }))
                .await;
            drop(storage);
            owner.await?;
            result.context("write Politburo snapshot")
        }
    }
}

async fn administer(storage: &Storage, action: Admin) -> Result<()> {
    let reset = matches!(action, Admin::ResetPassword);
    match action {
        Admin::Bootstrap { .. } | Admin::ResetPassword => {
            let password = if matches!(action, Admin::Bootstrap { password_stdin: true }) {
                let mut line = String::new();
                std::io::stdin().lock().take(259).read_line(&mut line)?;
                if line.ends_with('\n') {
                    line.pop();
                    if line.ends_with('\r') {
                        line.pop();
                    }
                }
                line
            } else {
                let password = rpassword::prompt_password("Despot password: ")?;
                let again = rpassword::prompt_password("Repeat password: ")?;
                ensure!(password == again, "passwords differ");
                password
            };
            let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password)).await??;
            storage.call(move |db| Box::pin(db.set_password(hash, reset))).await?;
        }
        Admin::AddRelay { id } => storage.call(move |db| Box::pin(db.add_relay(id))).await?,
    }
    Ok(())
}

async fn serve(config: Config) -> Result<()> {
    tracing::info!(
        version = pages::version(),
        build = pages::build(),
        "Hopaganda Politburo starting"
    );
    let (operator_bind, device_bind) = config.listener_binds()?;
    let (operator_listener, operator_tls) = config.operator.open(operator_bind).await?;
    let (device_listener, device_tls, device_identity) = config.device.open_device(device_bind).await?;
    let broker = config.mqtt.options()?;
    let central = config.mqtt.central_account()?;
    let broker_access = config.mqtt.device_access(config.broker_control.relay_uri.clone())?;
    let (callback, management) = config.broker_control.open().await?;
    let (storage, mut owner) = Storage::open_configured(
        &config.state_dir,
        Some(config.backup_retention_days),
        config.backup_quota_bytes,
    )
    .await
    .context("open Politburo storage")?;
    let zone = zone::load();
    tracing::info!(zone = zone.label(), rule = zone.rule, "Server time zone");
    storage
        .call(|db| Box::pin(db.use_server_zone(&zone.rule)))
        .await
        .context("apply the server's time zone")?;
    let hash = storage
        .call(|db| Box::pin(db.password()))
        .await
        .context("load despot password")?;
    let commands = commands::Commands::default();
    let operator = http::operator_with(
        storage.clone(),
        auth::Auth::new(hash)?,
        Some(operator::Setup {
            broker: broker_access.clone(),
            fingerprint: device_identity.fingerprint,
            enrollment_url: device_identity.enrollment_url,
        }),
        commands.clone(),
    )?;
    let device = device::Api::new(storage.clone(), broker_access).router();
    let callbacks = broker::callbacks(storage.clone(), central);
    let mut terminate = signal(SignalKind::terminate())?;
    let operator_scheme = if operator_tls.is_some() { "https" } else { "http" };
    tracing::info!(operator = %operator_bind, operator_scheme, device = %device_bind, "Politburo listeners ready");
    let result = tokio::select! {
        result = serve_operator(operator_listener, operator_tls, operator) => result.context("operator listener stopped"),
        result = tls::serve(device_listener, device_tls, device) => result.context("device listener stopped"),
        result = axum::serve(callback, callbacks) => result.context("broker callback listener stopped"),
        result = management.run(storage.clone()) => result.context("broker revocation worker stopped"),
        result = mqtt::run(storage.clone(), broker, commands) => result.context("MQTT worker stopped"),
        result = &mut owner => {
            result.context("storage task failed")?;
            anyhow::bail!("storage task stopped");
        }
        result = tokio::signal::ctrl_c() => result.context("wait for interrupt"),
        _ = terminate.recv() => Ok(()),
    };
    drop(storage);
    owner.await?;
    result
}

async fn serve_operator(
    listener: tokio::net::TcpListener,
    acceptor: Option<tokio_rustls::TlsAcceptor>,
    router: axum::Router,
) -> Result<()> {
    if let Some(acceptor) = acceptor {
        tls::serve(listener, acceptor, router).await
    } else {
        Ok(axum::serve(listener, router).await?)
    }
}
