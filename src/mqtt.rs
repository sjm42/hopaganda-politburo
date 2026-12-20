use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, ensure};
use hopaganda_proto::{DeviceId, Message, Report, ReportResult, Target, decode};
use rumqttc::{AsyncClient, Event, MqttOptions, Outgoing, Packet, Publish, QoS, SubscribeReasonCode};
use serde::Deserialize;
use tokio::{sync::mpsc, task::JoinSet, time::Instant};

use crate::{
    storage::{Publication, Storage},
    tls,
};

const ROOT: &str = "hopaganda/v1/relay";
const REPORT_FILTER: &str = "hopaganda/v1/relay/+/reported";
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Broker {
    host: String,
    port: u16,
    client_id: String,
    username: String,
    password_file: PathBuf,
    ca: PathBuf,
}

impl Broker {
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

pub async fn run(storage: Storage, mut options: MqttOptions) -> Result<()> {
    options
        .set_clean_session(true)
        .set_inflight(1)
        .set_manual_acks(true)
        .set_max_packet_size(8192, 8192)
        .set_keep_alive(Duration::from_secs(15));
    let mut backoff = Duration::from_secs(1);
    loop {
        let start = Instant::now();
        if let Err(error) = connected_session(&storage, options.clone()).await {
            tracing::warn!(%error, "MQTT session stopped");
        }
        if start.elapsed() >= Duration::from_secs(30) {
            backoff = Duration::from_secs(1);
        }
        tokio::time::sleep(backoff).await;
        backoff = (backoff * 2).min(Duration::from_secs(15));
    }
}

async fn connected_session(storage: &Storage, options: MqttOptions) -> Result<()> {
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
        .try_subscribe(REPORT_FILTER, QoS::AtLeastOnce)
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
                if let Some(publication) = storage.call(|db| Box::pin(db.next_publication())).await? {
                    flight = Some(InFlight::send(&client, publication)?);
                }
            }
            event = events.recv() => match event.context("MQTT driver exited")?? {
                Event::Incoming(Packet::SubAck(ack)) if !subscribed => {
                    ensure!(
                        ack.return_codes == [SubscribeReasonCode::Success(QoS::AtLeastOnce)],
                        "broker did not grant the QoS 1 report subscription"
                    );
                    storage.call(|db| Box::pin(db.rebuild())).await?;
                    subscribed = true;
                    tracing::info!("MQTT connected; desired content queued for retained rebuild");
                }
                Event::Outgoing(Outgoing::Publish(pkid)) if pkid != 0 => {
                    if let Some(sent) = &mut flight {
                        sent.packet = Some(pkid);
                    }
                }
                Event::Incoming(Packet::PubAck(ack)) if flight.as_ref().is_some_and(|sent| sent.packet == Some(ack.pkid)) => {
                    if let Some(sent) = flight.take() {
                        storage.call(move |db| Box::pin(db.acknowledge(sent.relay, sent.generation))).await?;
                    }
                    idle.reset_immediately();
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
    packet: Option<u16>,
    deadline: Instant,
}

impl InFlight {
    fn send(client: &AsyncClient, publication: Publication) -> Result<Self> {
        client
            .try_publish(
                set_topic(&publication.relay),
                QoS::AtLeastOnce,
                true,
                publication.payload,
            )
            .context("queue MQTT content publish")?;
        Ok(Self {
            relay: publication.relay,
            generation: publication.generation,
            packet: None,
            deadline: Instant::now() + REPLY_TIMEOUT,
        })
    }
}

pub fn set_topic(relay: &str) -> String {
    format!("{ROOT}/{relay}/set")
}

pub async fn ingest(storage: &Storage, publish: &Publish) -> crate::error::Result<bool> {
    let Some((relay, revision)) = accepted(&publish.topic, &publish.payload) else {
        return Ok(false);
    };
    storage
        .call(move |db| Box::pin(db.accept_report(relay, revision)))
        .await
}

fn accepted(topic: &str, payload: &[u8]) -> Option<(DeviceId, u64)> {
    let route: DeviceId = topic
        .strip_prefix(ROOT)?
        .strip_prefix('/')?
        .strip_suffix("/reported")?
        .parse()
        .ok()?;
    match decode(payload).ok()? {
        Message::Report(Report {
            relay,
            target: Target::Relay(target),
            revision,
            result: ReportResult::Accepted,
        }) if route == relay && route == target => Some((relay, revision)),
        _ => None,
    }
}
