use super::policy::PendingPairing;
use super::*;
use hopaganda_proto::managed::{Accepted, ConfigReported, DisplayStatus, Refused, RelayStatus, WifiSource};
use serde_json::Value;

#[derive(Serialize)]
pub struct FleetRow {
    relay: super::revocation::RelayRow,
    status: Option<RelayStatus>,
    availability: Option<Value>,
    freshness: Option<&'static str>,
    delivery: Delivery,
    pending: usize,
    displays: Vec<DisplayRow>,
}

#[derive(Serialize)]
pub struct Delivery {
    streams: Vec<Stream>,
    wifi: Option<WifiSource>,
    ssid: Option<String>,
    pub current_content: Option<u64>,
}

#[derive(Serialize)]
pub struct DisplayRow {
    display: DeviceId,
    name: String,
    model: String,
    firmware: String,
    report: Option<DisplayStatus>,
    applied_revision: Option<u64>,
    adoption: Option<&'static str>,
    stored_current: Option<&'static str>,
    applied_current: Option<&'static str>,
}

fn matches_current(current: Option<u64>, revision: Option<u64>) -> Option<&'static str> {
    Some(if current? == revision? { "Yes" } else { "No" })
}

pub fn approved_display_status(
    pairings: &[PendingPairing],
    observations: &[Value],
    current: Option<u64>,
) -> Result<Vec<DisplayRow>> {
    pairings
        .iter()
        .filter(|pairing| pairing.decision == "approved")
        .map(|pairing| {
            let topic = format!("display/{}/status", pairing.display);
            let observation = observations.iter().find(|row| row["topic"] == topic);
            let report: Option<DisplayStatus> = observation
                .map(|row| serde_json::from_value(row["payload"].clone()))
                .transpose()?;
            let applied = observation.and_then(|row| row["applied"].as_u64());
            Ok(DisplayRow {
                display: pairing.display,
                name: pairing.name.clone(),
                model: pairing.model.clone(),
                firmware: pairing.firmware.clone(),
                adoption: report.as_ref().map(|status| {
                    if status.settings.adopted() {
                        "Adopted"
                    } else {
                        "Pending"
                    }
                }),
                stored_current: matches_current(current, report.as_ref().and_then(|r| r.content.stored)),
                applied_current: matches_current(current, applied),
                applied_revision: applied,
                report,
            })
        })
        .collect()
}

#[derive(Serialize)]
struct Stream {
    label: &'static str,
    published: Option<i64>,
    published_ms: Option<i64>,
    desired: Option<i64>,
    accepted: Option<u64>,
    observed_ms: Option<u64>,
    refused: Option<Refused>,
    state: &'static str,
}

fn reported<T: serde::de::DeserializeOwned>(rows: &[Value], topic: &str) -> Result<Option<T>> {
    rows.iter()
        .find(|row| row["topic"] == topic)
        .map(|row| serde_json::from_value(row["payload"].clone()).map_err(Error::from))
        .transpose()
}

impl Database {
    pub async fn fleet(&self) -> Result<Vec<FleetRow>> {
        let now = u64::try_from(now_ms()?)?;
        let mut fleet = Vec::new();
        for relay in self.relay_rows().await? {
            let observations = self.observed_rows(relay.relay).await?;
            let status: Option<RelayStatus> = reported(&observations, "status")?;
            let heartbeat = self.relay_policy(relay.relay).await?.relay_settings.heartbeat_s;
            let freshness = status.as_ref().and_then(|report| report.observed_ms).map(|seen| {
                if now.saturating_sub(seen) > u64::from(heartbeat) * 3_000 {
                    "Missing"
                } else {
                    "Recent"
                }
            });
            let pairings = self.pairing_rows(relay.relay).await?;
            let pending = pairings.iter().filter(|pairing| pairing.decision == "pending").count();
            let delivery = self.delivery(relay.relay, &observations).await?;
            fleet.push(FleetRow {
                displays: approved_display_status(&pairings, &observations, delivery.current_content)?,
                delivery,
                availability: observations.into_iter().find(|row| row["topic"] == "availability"),
                relay,
                status,
                freshness,
                pending,
            });
        }
        Ok(fleet)
    }

    pub async fn mqtt_active(&self, relay: DeviceId) -> Result<bool> {
        self.journal.check()?;
        Ok(self
            .relay_epoch(relay)
            .await?
            .is_some_and(|epoch| self.journal.permitted(relay, epoch)))
    }

    pub async fn record_observation(
        &self,
        relay: DeviceId,
        topic: String,
        report: crate::mqtt::Observation,
        payload: Vec<u8>,
        retained: bool,
    ) -> Result<bool> {
        if !self.mqtt_active(relay).await? {
            return Ok(false);
        }
        let id = relay.to_string();
        let tx = self.connection.unchecked_transaction().await?;
        if let Some(display) = report.display
            && first(
                &tx,
                "SELECT 1 FROM pairings WHERE relay_id=?1 AND display_id=?2 AND decision='approved'",
                params![id.clone(), display.to_string()],
            )
            .await?
            .is_none()
        {
            return Ok(false);
        }
        for (stream, revision) in report.revisions {
            let Ok(revision) = i64::try_from(revision) else {
                return Ok(false);
            };
            let known = if stream == "set" {
                first(
                    &tx,
                    "SELECT 1 FROM content_revisions WHERE relay_id=?1 AND revision=?2",
                    params![id.clone(), revision],
                )
                .await?
            } else {
                first(
                    &tx,
                    "SELECT 1 FROM managed_revisions WHERE relay_id=?1 AND stream=?2 AND revision=?3",
                    params![id.clone(), stream, revision],
                )
                .await?
            };
            if known.is_none() {
                return Ok(false);
            }
        }
        let Ok(device_time) = report.observed.map(i64::try_from).transpose() else {
            return Ok(false);
        };
        let observed = if topic == "availability" && !retained {
            Some(now_ms()?)
        } else {
            device_time
        };
        let old = first(
            &tx,
            "SELECT payload, observed_ms, prior, applied_revision FROM managed_reports
            WHERE relay_id=?1 AND topic=?2",
            params![id.clone(), topic.clone()],
        )
        .await?;
        let mut applied = report.applied.map(i64::try_from).transpose()?;
        if let Some(old) = old {
            let prior: i64 = old.get(2)?;
            let previous_time: Option<i64> = old.get(1)?;
            let previous_payload: Vec<u8> = old.get(0)?;
            if previous_payload == payload && (topic != "availability" || retained) {
                return Ok(false);
            }
            if (topic == "availability" && retained && prior == 0)
                || topic != "availability" && (previous_time > observed || retained && previous_time == observed)
            {
                return Ok(false);
            }
            applied = applied.max(old.get(3)?);
        }
        tx.execute(
            "INSERT INTO managed_reports VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(relay_id,topic)
             DO UPDATE SET payload=excluded.payload,observed_ms=excluded.observed_ms,prior=excluded.prior,
               applied_revision=excluded.applied_revision",
            params![id, topic, payload, observed, i64::from(retained), applied],
        )
        .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn observed_rows(&self, relay: DeviceId) -> Result<Vec<serde_json::Value>> {
        let mut rows = self
            .connection
            .query(
                "SELECT topic, payload, observed_ms, prior, applied_revision FROM managed_reports
             WHERE relay_id=?1 ORDER BY topic",
                [relay.to_string()],
            )
            .await?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().await? {
            let topic = row.get::<String>(0)?;
            let payload: Vec<u8> = row.get(1)?;
            let payload = if topic == "availability" {
                serde_json::Value::String(String::from_utf8_lossy(&payload).into_owned())
            } else {
                serde_json::from_slice(&payload)?
            };
            records.push(serde_json::json!({
                "topic": topic, "observed_ms": row.get::<Option<i64>>(2)?, "prior": row.get::<i64>(3)? != 0,
                "applied": row.get::<Option<i64>>(4)?, "payload": payload,
            }));
        }
        Ok(records)
    }

    pub async fn delivery(&self, relay: DeviceId, observations: &[Value]) -> Result<Delivery> {
        let config: Option<ConfigReported> = reported(observations, "config/reported")?;
        let status: Option<RelayStatus> = reported(observations, "status")?;
        let id = relay.to_string();
        let row = required(
            &self.connection,
            "SELECT r.accepted_revision, r.accepted_received_ms, d.revision FROM relays r
             LEFT JOIN desired d ON d.relay_id=r.id WHERE r.id=?1",
            [&*id],
        )
        .await?;
        let stored_content = (
            row.get::<Option<i64>>(0)?.map(u64::try_from).transpose()?,
            row.get::<Option<i64>>(1)?.map(u64::try_from).transpose()?,
        );
        let served_content = status.as_ref().map_or((None, None), |report| {
            (report.content_revision, report.content_revision.and(report.observed_ms))
        });
        let (content_revision, content_time) = stored_content.max(served_content);
        let config_time = config.as_ref().and_then(|report| report.observed_ms);
        let mut streams = Vec::new();
        for (stream, label, acceptance, observed_ms) in [
            (
                "set",
                "Content",
                Accepted {
                    revision: content_revision,
                    refused: None,
                },
                content_time,
            ),
            (
                "config",
                "Settings",
                config.as_ref().map_or(Accepted::default(), |r| r.settings),
                config_time,
            ),
            (
                "displays",
                "Displays",
                config.as_ref().map_or(Accepted::default(), |r| r.displays),
                config_time,
            ),
        ] {
            let desired = if stream == "set" {
                row.get(2)?
            } else {
                first(
                    &self.connection,
                    "SELECT revision FROM managed_desired WHERE relay_id=?1 AND stream=?2",
                    params![id.clone(), stream],
                )
                .await?
                .map(|row| row.get::<i64>(0))
                .transpose()?
            };
            let published = first(
                &self.connection,
                "SELECT revision, acknowledged_ms FROM published_streams WHERE relay_id=?1 AND stream=?2",
                params![id.clone(), stream],
            )
            .await?;
            let (published, published_ms) = match published {
                Some(row) => (Some(row.get::<i64>(0)?), Some(row.get::<i64>(1)?)),
                None => (None, None),
            };
            let state = match published {
                Some(revision) if acceptance.revision == Some(u64::try_from(revision)?) => "delivered",
                Some(_) => "pending",
                None if desired.is_some() => "pending",
                None => "unknown",
            };
            streams.push(Stream {
                label,
                published,
                published_ms,
                desired: desired.filter(|r| Some(*r) != published),
                accepted: acceptance.revision,
                observed_ms,
                refused: acceptance.refused,
                state,
            });
        }
        Ok(Delivery {
            streams,
            wifi: config.as_ref().map(|report| report.wifi),
            ssid: config.and_then(|report| report.ssid),
            current_content: status
                .as_ref()
                .map_or(stored_content.0, |report| report.content_revision),
        })
    }
}
