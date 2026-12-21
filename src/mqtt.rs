use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, ensure};
use hopaganda_proto::{
    DeviceId, Message, Report, ReportResult, Target, decode,
    managed::{self, Availability, CommandReport, ConfigReported, DisplayStatus, RelayStatus},
};
use rumqttc::SubscribeFilter;
use rumqttc::{AsyncClient, Event, MqttOptions, Outgoing, Packet, Publish, QoS, SubscribeReasonCode};
use serde::Deserialize;
use tokio::{sync::mpsc, task::JoinSet, time::Instant};

use crate::{
    commands::{Commands, Outgoing as Command},
    storage::{Publication, Storage},
    tls,
};

const ROOT: &str = "hopaganda/v1/relay";
pub const REPORT_FILTERS: &[&str] = &[
    "hopaganda/v1/relay/+/reported",
    "hopaganda/v1/relay/+/config/reported",
    "hopaganda/v1/relay/+/status",
    "hopaganda/v1/relay/+/availability",
    "hopaganda/v1/relay/+/display/+/status",
    "hopaganda/v1/relay/+/command/reported",
];
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Broker {
    host: String,
    #[serde(default = "default_port")]
    port: u16,
    client_id: String,
    username: String,
    password_file: PathBuf,
    ca: PathBuf,
}

const fn default_port() -> u16 {
    62483
}

impl Broker {
    pub fn central_account(&self) -> Result<crate::broker::CentralAccount> {
        let password = std::fs::read_to_string(&self.password_file).context("read MQTT password file")?;
        let password = password.strip_suffix('\n').unwrap_or(&password);
        ensure!(
            self.client_id.parse::<DeviceId>().is_err(),
            "central MQTT client ID must differ from relay IDs"
        );
        Ok(crate::broker::CentralAccount::new(
            &self.client_id,
            &self.username,
            password,
        ))
    }

    pub fn device_access(&self, uri: Option<String>) -> Result<crate::storage::MqttIdentity> {
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let uri = uri.unwrap_or_else(|| format!("mqtts://{host}:{}", self.port));
        Ok(crate::storage::MqttIdentity {
            uri,
            ca: std::fs::read_to_string(&self.ca).context("read MQTT CA for enrolled devices")?,
        })
    }

    pub fn options(&self) -> Result<MqttOptions> {
        let password = std::fs::read_to_string(&self.password_file).context("read MQTT password file")?;
        let password = password.strip_suffix('\n').unwrap_or(&password);
        ensure!(
            !self.host.is_empty() && self.port > 0,
            "MQTT host and port are required"
        );
        ensure!(
            !self.client_id.is_empty()
                && self.client_id.len() <= 128
                && !self.client_id.chars().any(|c| c.is_whitespace() || c.is_control()),
            "invalid MQTT client ID"
        );
        ensure!(
            !self.username.is_empty() && self.username.len() <= 1024,
            "invalid MQTT username"
        );
        ensure!(
            !password.is_empty() && password.len() <= 1024,
            "invalid MQTT password length"
        );
        let mut options = MqttOptions::new(&self.client_id, &self.host, self.port);
        options.set_credentials(&self.username, password);
        options.set_transport(tls::mqtt_transport(&self.ca)?);
        Ok(options)
    }
}

pub async fn run(storage: Storage, mut options: MqttOptions, commands: Commands) -> Result<()> {
    options
        .set_clean_session(true)
        .set_inflight(1)
        .set_manual_acks(true)
        .set_max_packet_size(32 * 1024, 32 * 1024)
        .set_keep_alive(Duration::from_secs(15));
    let mut backoff = Duration::from_secs(1);
    loop {
        let start = Instant::now();
        let session = connected_session(&storage, options.clone(), &commands).await;
        commands.set_connected(false);
        if let Err(error) = session {
            tracing::warn!(%error, "MQTT session stopped");
        }
        if start.elapsed() >= Duration::from_secs(30) {
            backoff = Duration::from_secs(1);
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

async fn connected_session(storage: &Storage, options: MqttOptions, commands: &Commands) -> Result<()> {
    // Drop the event loop on disconnect. The database supplies retries and supersedes any queued old bytes.
    let (client, mut driver) = AsyncClient::new(options, 16);
    let (send, mut events) = mpsc::channel(16);
    let mut tasks = JoinSet::new();
    tasks.spawn(async move {
        loop {
            let event = driver.poll().await;
            let failed = event.is_err();
            if send.send(event).await.is_err() || failed {
                break;
            }
        }
    });

    let connected = tokio::time::timeout(REPLY_TIMEOUT, events.recv()).await?;
    ensure!(
        matches!(
            connected.context("MQTT driver exited")??,
            Event::Incoming(Packet::ConnAck(_))
        ),
        "expected MQTT CONNACK"
    );
    client
        .try_subscribe_many(
            REPORT_FILTERS
                .iter()
                .map(|name| SubscribeFilter::new((*name).into(), QoS::AtLeastOnce)),
        )
        .context("queue MQTT report subscription")?;
    let subscribe_deadline = Instant::now() + REPLY_TIMEOUT;
    let mut subscribed = false;
    let mut flight: Option<InFlight> = None;
    let mut idle = tokio::time::interval(Duration::from_millis(150));
    idle.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let deadline = flight.as_ref().map_or(subscribe_deadline, |sent| sent.deadline);
        tokio::select! {
            _ = tokio::time::sleep_until(deadline), if !subscribed || flight.is_some() => {
                anyhow::bail!("MQTT acknowledgement timed out");
            }
            _ = idle.tick(), if subscribed && flight.is_none() => {
                // One-time commands go first: they expire within a minute, retained records can wait.
                let now = u64::try_from(crate::storage::now_ms()?)?;
                if let Some(command) = commands.take(now) {
                    flight = Some(InFlight::command(&client, command)?);
                    continue;
                }
                let sender = client.clone();
                flight = storage.call(move |db| Box::pin(async move {
                    db.next_publication().await?.map(|publication| InFlight::send(&sender, publication)).transpose()
                })).await?;
            }
            event = events.recv() => match event.context("MQTT driver exited")?? {
                Event::Incoming(Packet::SubAck(ack)) if !subscribed => {
                    ensure!(
                        ack.return_codes == vec![SubscribeReasonCode::Success(QoS::AtLeastOnce); REPORT_FILTERS.len()],
                        "broker did not grant the QoS 1 report subscription"
                    );
                    storage.call(|db| Box::pin(db.rebuild())).await?;
                    subscribed = true;
                    commands.set_connected(true);
                    tracing::info!("MQTT connected; desired content queued for retained rebuild");
                }
                Event::Outgoing(Outgoing::Publish(pkid)) if pkid != 0 => {
                    if let Some(sent) = &mut flight {
                        sent.packet = Some(pkid);
                    }
                }
                Event::Incoming(Packet::PubAck(ack)) => {
                    if let Some(sent) = flight.take_if(|sent| sent.packet == Some(ack.pkid)) {
                        if !sent.command {
                            storage
                                .call(move |db| Box::pin(db.ack_stream(sent.relay, sent.stream, sent.generation)))
                                .await?;
                        }
                        idle.reset_immediately();
                    }
                }
                Event::Incoming(Packet::Publish(publish)) => {
                    ingest(storage, &publish).await?;
                    client.try_ack(&publish).context("queue acknowledgement for MQTT report")?;
                }
                _ => {}
            }
        }
    }
}

struct InFlight {
    relay: String,
    generation: i64,
    stream: String,
    /// A one-time command: nothing to acknowledge in the database.
    command: bool,
    packet: Option<u16>,
    deadline: Instant,
}

impl InFlight {
    fn send(client: &AsyncClient, publication: Publication) -> crate::error::Result<Self> {
        client
            .try_publish(
                format!("{ROOT}/{}/{}", publication.relay, publication.stream),
                QoS::AtLeastOnce,
                true,
                publication.payload,
            )
            .map_err(|_| crate::error::Error::Unavailable)?;
        Ok(Self {
            relay: publication.relay,
            generation: publication.generation,
            stream: publication.stream,
            command: false,
            packet: None,
            deadline: Instant::now() + REPLY_TIMEOUT,
        })
    }

    fn command(client: &AsyncClient, command: Command) -> crate::error::Result<Self> {
        client
            .try_publish(
                format!("{ROOT}/{}/command", command.relay),
                QoS::AtLeastOnce,
                false,
                command.payload,
            )
            .map_err(|_| crate::error::Error::Unavailable)?;
        Ok(Self {
            relay: command.relay.to_string(),
            generation: 0,
            stream: "command".into(),
            command: true,
            packet: None,
            deadline: Instant::now() + REPLY_TIMEOUT,
        })
    }
}

#[cfg(test)]
pub fn set_topic(relay: &str) -> String {
    format!("{ROOT}/{relay}/set")
}

pub async fn ingest(storage: &Storage, publish: &Publish) -> crate::error::Result<bool> {
    let Some((relay, suffix)) = topic(&publish.topic) else {
        return Ok(false);
    };
    if suffix == "reported" {
        let Ok(Message::Report(Report {
            relay: sender,
            target: Target::Relay(target),
            revision,
            result: ReportResult::Accepted,
        })) = decode(&publish.payload)
        else {
            return Ok(false);
        };
        if sender != relay || target != relay {
            return Ok(false);
        }
        let retained = publish.retain;
        return storage
            .call(move |db| Box::pin(db.accept_report(relay, revision, retained)))
            .await;
    }

    if suffix == "command/reported" {
        let Ok(report) = managed::decode::<CommandReport>(&publish.payload) else {
            return Ok(false);
        };
        if report.relay != relay {
            return Ok(false);
        }
        return storage.call(move |db| Box::pin(db.command_report(relay, report))).await;
    }

    let Some(report) = observation(relay, suffix, &publish.payload) else {
        return Ok(false);
    };
    let suffix = suffix.to_owned();
    let payload = publish.payload.to_vec();
    let retained = publish.retain;
    storage
        .call(move |db| Box::pin(db.record_observation(relay, suffix, report, payload, retained)))
        .await
}

pub struct Observation {
    pub display: Option<DeviceId>,
    pub observed: Option<u64>,
    pub revisions: Vec<(&'static str, u64)>,
    pub applied: Option<u64>,
}

fn observation(relay: DeviceId, suffix: &str, body: &[u8]) -> Option<Observation> {
    let (observed, revisions, display, applied) = match suffix {
        "config/reported" => {
            let report: ConfigReported = managed::decode(body).ok()?;
            if report.relay != relay {
                return None;
            }
            let revisions = [("config", report.settings), ("displays", report.displays)]
                .into_iter()
                .flat_map(|(stream, acceptance)| {
                    acceptance
                        .revision
                        .into_iter()
                        .chain(acceptance.refused.map(|r| r.revision))
                        .map(move |revision| (stream, revision))
                })
                .collect();
            (report.observed_ms, revisions, None, None)
        }
        "status" => {
            let report: RelayStatus = managed::decode(body).ok()?;
            if report.relay != relay {
                return None;
            }
            (report.observed_ms, revisions(report.content_revision), None, None)
        }
        "availability" => {
            Availability::decode(body).ok()?;
            (None, Vec::new(), None, None)
        }
        _ => {
            let display: DeviceId = suffix.strip_prefix("display/")?.strip_suffix("/status")?.parse().ok()?;
            let report: DisplayStatus = managed::decode(body).ok()?;
            if report.display != display || report.relay != relay {
                return None;
            }
            (
                report.observed_ms,
                revisions(report.content.stored.into_iter().chain(report.content.applied)),
                Some(display),
                report.content.applied,
            )
        }
    };
    Some(Observation {
        display,
        observed,
        revisions,
        applied,
    })
}

fn revisions(values: impl IntoIterator<Item = u64>) -> Vec<(&'static str, u64)> {
    values.into_iter().map(|revision| ("set", revision)).collect()
}

pub fn topic(name: &str) -> Option<(DeviceId, &str)> {
    let (relay, suffix) = name.strip_prefix(ROOT)?.strip_prefix('/')?.split_once('/')?;
    Some((relay.parse().ok()?, suffix))
}
