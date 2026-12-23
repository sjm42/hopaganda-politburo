use std::{net::SocketAddr, path::PathBuf, time::Duration};

use anyhow::{Context, Result, ensure};
use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, State, rejection::FormRejection},
    routing::post,
};
use hopaganda_proto::DeviceId;
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

use crate::{
    mqtt,
    storage::{Kick, Storage, digest},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub bind: SocketAddr,
    pub management: SocketAddr,
    pub management_token_file: PathBuf,
    pub relay_uri: Option<String>,
}

impl Control {
    pub async fn open(&self) -> Result<(TcpListener, Management)> {
        ensure!(
            self.bind.ip().is_loopback() && self.management.ip().is_loopback(),
            "broker callbacks and management must bind to loopback"
        );
        let listener = TcpListener::bind(self.bind).await.context("bind broker callbacks")?;
        let token = std::fs::read_to_string(&self.management_token_file).context("read broker management token")?;
        let token = token.trim_end_matches(['\r', '\n']);
        ensure!(
            token.len() == 64 && token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "broker management token must be 64 lowercase hexadecimal characters"
        );
        Ok((listener, Management::new(self.management, token.to_owned())?))
    }
}

#[derive(Clone)]
pub struct CentralAccount {
    client: String,
    user: String,
    hash: [u8; 32],
}

impl CentralAccount {
    pub fn new(client: &str, user: &str, password: &str) -> Self {
        Self {
            client: client.into(),
            user: user.into(),
            hash: digest(password),
        }
    }

    fn matches(&self, user: &str, client: &str) -> bool {
        self.user == user && self.client == client
    }
}

#[derive(Clone)]
struct Callbacks {
    store: Storage,
    central: CentralAccount,
}

pub fn callbacks(store: Storage, central: CentralAccount) -> Router {
    Router::new()
        .route("/mqtt/auth", post(authenticate))
        .route("/mqtt/acl", post(authorize))
        .with_state(Callbacks { store, central })
        .layer(DefaultBodyLimit::max(4096))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
    clientid: String,
    password: String,
    protocol: String,
    /// The client's address, from `ipaddress = "%a"` in the broker's callback parameters; optional.
    #[serde(default)]
    ipaddress: Option<String>,
}

/// An address as the broker writes it, alone or with a port.
fn client_address(text: &str) -> Option<std::net::IpAddr> {
    text.parse()
        .ok()
        .or_else(|| text.parse::<std::net::SocketAddr>().ok().map(|address| address.ip()))
}

async fn authenticate(
    State(app): State<Callbacks>,
    form: std::result::Result<Form<Login>, FormRejection>,
) -> &'static str {
    let Ok(Form(form)) = form else { return "deny" };
    if form.protocol != "4" {
        return "deny";
    }
    let hash = digest(&form.password);
    if app.central.matches(&form.username, &form.clientid) {
        return permission(hash.ct_eq(&app.central.hash).into());
    }
    let Some(relay) = relay(&form.username, &form.clientid) else {
        return "deny";
    };
    let address = form.ipaddress.as_deref().and_then(client_address);
    permission(
        app.store
            .call(move |db| {
                Box::pin(async move {
                    let allowed = db.authenticate_mqtt(relay, Some(hash)).await?;
                    if allowed
                        && let Some(address) = address
                        && let Err(error) = db.relay_seen_from(relay, crate::storage::Channel::Mqtt, address).await
                    {
                        tracing::warn!(%relay, %error, "Could not note the relay's address");
                    }
                    Ok(allowed)
                })
            })
            .await
            .unwrap_or(false),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acl {
    username: String,
    clientid: String,
    access: String,
    topic: String,
}

async fn authorize(State(app): State<Callbacks>, form: std::result::Result<Form<Acl>, FormRejection>) -> &'static str {
    let Ok(Form(form)) = form else { return "deny" };
    if app.central.matches(&form.username, &form.clientid) {
        return permission(match form.access.as_str() {
            "1" => mqtt::REPORT_FILTERS.contains(&form.topic.as_str()),
            "2" => mqtt::topic(&form.topic)
                .is_some_and(|(_, suffix)| matches!(suffix, "set" | "config" | "displays" | "command")),
            _ => false,
        });
    }
    let Some(relay) = relay(&form.username, &form.clientid) else {
        return "deny";
    };
    let Some((owner, suffix)) = mqtt::topic(&form.topic) else {
        return "deny";
    };
    if !scope(&form.access, suffix) {
        return "deny";
    }
    // A collected candidate can open MQTT for enrollment. A surviving connection still goes through
    // this callback for operations, including publications after expiry or revocation.
    // A bridge also has the topics of its remote relays.
    let allowed = if relay == owner && suffix == "availability" && form.access == "2" {
        app.store
            .call(move |db| Box::pin(db.authenticate_mqtt(relay, None)))
            .await
    } else {
        app.store.call(move |db| Box::pin(db.speaks_for(relay, owner))).await
    };
    permission(allowed.unwrap_or(false))
}

fn relay(user: &str, client: &str) -> Option<DeviceId> {
    (user == client).then(|| user.parse().ok()).flatten()
}

fn scope(access: &str, suffix: &str) -> bool {
    match access {
        "1" => matches!(suffix, "set" | "config" | "displays" | "command"),
        "2" => {
            matches!(
                suffix,
                "reported" | "config/reported" | "command/reported" | "status" | "availability"
            ) || suffix
                .strip_prefix("display/")
                .and_then(|s| s.strip_suffix("/status"))
                .is_some_and(|d| d.parse::<DeviceId>().is_ok())
        }
        _ => false,
    }
}

fn permission(allowed: bool) -> &'static str {
    if allowed { "allow" } else { "deny" }
}

pub struct Management {
    client: reqwest::Client,
    endpoint: SocketAddr,
    token: String,
}

impl Management {
    pub fn new(endpoint: SocketAddr, token: String) -> Result<Self> {
        ensure!(endpoint.ip().is_loopback(), "RMQTT management must be on loopback");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?;
        Ok(Self {
            client,
            endpoint,
            token,
        })
    }

    /// Disconnect `client` on account of a revoked relay: itself, or a remote relay it speaks for.
    async fn disconnect(&self, request: Kick, client: DeviceId) -> bool {
        let path = format!("http://{}/api/v1/clients/{client}", self.endpoint);
        let reply = self.client.delete(&path).bearer_auth(&self.token).send().await;
        if !reply.is_ok_and(|r| r.status().is_success() || r.status() == reqwest::StatusCode::NOT_FOUND) {
            return false;
        }
        if client != request.relay {
            // It is welcome back, and may be already.
            return true;
        }
        let status = self
            .client
            .get(format!("{path}/online"))
            .bearer_auth(&self.token)
            .send()
            .await;
        let Ok(response) = status else { return false };
        if !response.status().is_success() || response.content_length().is_some_and(|size| size > 64) {
            return false;
        }
        let mut response = response;
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if bytes.len() + chunk.len() <= 64 => bytes.extend_from_slice(&chunk),
                Ok(None) => break,
                _ => return false,
            }
        }
        serde_json::from_slice::<bool>(&bytes).is_ok_and(|online| !online)
    }

    pub async fn run(self, store: Storage) -> Result<()> {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            for (request, client) in store.call(|db| Box::pin(db.kicks())).await? {
                if self.disconnect(request, client).await {
                    store
                        .call(move |db| Box::pin(async move { db.kicked(request) }))
                        .await?;
                } else {
                    tracing::warn!(relay = %request.relay, "broker disconnection still pending");
                }
            }
        }
    }
}
