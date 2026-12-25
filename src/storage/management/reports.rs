use super::cadence::{Cadence, confirm_cadence};
use super::policy::PendingPairing;
use super::*;
use crate::files::Firmware;
use hopaganda_proto::managed::{
    Accepted, ConfigReported, DisplayStatus, FirmwarePackage, LinkStatus, PackageStatus, Refused, RelayStatus,
    WifiSource,
};
use serde_json::Value;
use time::OffsetDateTime;

#[derive(Serialize)]
pub struct FleetGroup {
    pub name: String,
    pub rows: Vec<FleetRow>,
    pub missing_signs: usize,
    pub pending_content: usize,
    pub pending_settings: usize,
}

impl FleetGroup {
    fn new(name: String, rows: Vec<FleetRow>) -> Self {
        let missing_signs = rows
            .iter()
            .flat_map(|row| &row.displays)
            .filter(|display| display.missing)
            .count();
        let pending = |label| {
            rows.iter()
                .filter(|row| {
                    row.delivery
                        .streams
                        .iter()
                        .any(|stream| stream.label == label && (stream.state == "pending" || stream.desired.is_some()))
                })
                .count()
        };
        Self {
            name,
            missing_signs,
            pending_content: pending("Content"),
            pending_settings: pending("Settings"),
            rows,
        }
    }
}

#[derive(Serialize)]
pub struct FleetRow {
    pub relay: super::revocation::RelayRow,
    /// The relay's default content, as `name (version n)`.
    pub content: Option<ContentLabel>,
    /// Approved displays whose panel shows the latest content: none while the relay has not taken it.
    pub up_to_date: usize,
    pub status: Option<RelayStatus>,
    /// Of a remote relay: the LoRa link to its bridge.
    pub link: Option<LinkSignals>,
    pub availability: Option<Availability>,
    pub freshness: Option<&'static str>,
    pub delivery: Delivery,
    pub pending: usize,
    pub displays: Vec<DisplayRow>,
    pub rollout: [Rollout; 2],
}

/// Content as operator pages name it.
#[derive(Clone, Serialize)]
pub struct ContentLabel {
    pub id: i64,
    pub name: String,
    pub version: i64,
}

impl ContentLabel {
    pub fn of(entries: &[crate::storage::ContentEntry], id: Option<i64>) -> Option<Self> {
        let entry = entries.iter().find(|entry| Some(entry.id) == id)?;
        Some(Self {
            id: entry.id,
            name: entry.name.clone(),
            version: entry.version,
        })
    }
}

/// The relay's broker availability from its last `availability` observation.
#[derive(Serialize)]
pub struct Availability {
    pub payload: String,
    /// Retained evidence from before Politburo was listening, so the time is unknown.
    pub prior: bool,
    pub observed_ms: Option<i64>,
    /// For a remote relay: why nothing is heard of it, whatever its bridge last said.
    pub cut_off: Option<&'static str>,
}

impl Availability {
    pub fn online(&self) -> bool {
        self.payload == "online"
    }

    fn from_observations(observations: &[Value]) -> Option<Self> {
        let row = observations.iter().find(|row| row["topic"] == "availability")?;
        Some(Self {
            payload: row["payload"].as_str().unwrap_or_default().to_owned(),
            prior: row["prior"].as_bool().unwrap_or(false),
            observed_ms: row["observed_ms"].as_i64(),
            cut_off: None,
        })
    }
}

#[derive(Serialize)]
pub struct Delivery {
    pub streams: Vec<Stream>,
    pub wifi: Option<WifiSource>,
    pub ssid: Option<String>,
    pub current_content: Option<u64>,
}

#[derive(Serialize)]
pub struct DisplayRow {
    pub display: DeviceId,
    pub name: String,
    pub model: String,
    pub firmware: String,
    pub report: Option<DisplayStatus>,
    pub last_check_in: Option<CheckIn>,
    pub power: Option<PowerState>,
    pub applied_revision: Option<u64>,
    pub adoption: Option<&'static str>,
    pub stored_current: Option<&'static str>,
    pub applied_current: Option<&'static str>,
    /// The assigned display package as `version · build`.
    pub package: Option<String>,
    pub deadline_ms: Option<u64>,
    pub missing: bool,
    /// Why the relay will not offer the assigned package, when the versions alone do not show it.
    pub firmware_note: Option<&'static str>,
}

/// A firmware version with its build when known, such as `1.5.0 · build a4ba3527`.
pub fn version_build(version: &str, build: Option<&str>) -> String {
    match build {
        Some(build) => format!("{version} · build {build}"),
        None => version.to_owned(),
    }
}

/// Why a display will not be offered `package`, when versions and builds side by side do not say it: another model, or
/// another build of the version it runs, which relays never offer.
fn firmware_note(package: &Firmware, model: &str, version: &str, build: Option<&str>) -> Option<&'static str> {
    if !hopaganda_proto::firmware::fits(&package.model, model) {
        Some("The package is for another model.")
    } else if package.version == version
        && package.build.is_some()
        && build.is_some()
        && package.build.as_deref() != build
    {
        Some("Same version, another build: relays offer only a newer version.")
    } else {
        None
    }
}

#[derive(Debug, Serialize)]
pub struct CheckIn {
    pub utc_ms: u64,
    pub datetime: String,
    pub utc: String,
    pub age: String,
}

/// Minutes in the largest whole unit, such as `23 days`.
fn lasting(minutes: u64) -> String {
    let (amount, unit) = match minutes {
        1440.. => (minutes / 1440, "day"),
        60.. => (minutes / 60, "hour"),
        _ => (minutes, "minute"),
    };
    let plural = if amount == 1 { "" } else { "s" };
    format!("{amount} {unit}{plural}")
}

/// A display's power in words, and when it last changed, from displays that tell.
#[derive(Debug, Serialize)]
pub struct PowerState {
    pub text: String,
    pub battery_since: Option<CheckIn>,
    /// When the battery was first full after external power last came.
    pub full: Option<CheckIn>,
}

fn power_state(report: &DisplayStatus, now_ms: u64) -> Option<PowerState> {
    use hopaganda_proto::managed::PowerSource;
    let power = report.power?;
    let time = |at: Option<u64>| at.and_then(|at| check_in(at, now_ms));
    let since = report.battery_since_ms.filter(|_| power == PowerSource::Battery);
    Some(PowerState {
        text: match (power, since) {
            (PowerSource::Battery, Some(since)) => {
                format!("On battery for {}", lasting(now_ms.saturating_sub(since) / 60_000))
            }
            (PowerSource::Battery, None) => "On battery".to_owned(),
            (PowerSource::Charging, _) => "Charging".to_owned(),
            (PowerSource::Charged, _) => "Charged".to_owned(),
            (PowerSource::External, _) => "External power, not charging".to_owned(),
        },
        battery_since: time(since),
        full: time(report.full_ms),
    })
}

pub(super) fn check_in(observed_ms: u64, now_ms: u64) -> Option<CheckIn> {
    let instant = OffsetDateTime::from_unix_timestamp(i64::try_from(observed_ms / 1000).ok()?).ok()?;
    let date = instant.date();
    let clock = format!("{:02}:{:02}:{:02}", instant.hour(), instant.minute(), instant.second());
    let age = match now_ms.checked_sub(observed_ms).map(|ms| ms / 60_000) {
        None => "Ahead of server time".to_owned(),
        Some(0) => "Just now".to_owned(),
        Some(minutes) => format!("{} ago", lasting(minutes)),
    };
    Some(CheckIn {
        utc_ms: observed_ms,
        datetime: format!("{date}T{clock}Z"),
        utc: format!("{date} {clock} UTC"),
        age,
    })
}

#[derive(Serialize)]
pub struct Rollout {
    pub label: &'static str,
    pub field: &'static str,
    pub assigned: Option<FirmwarePackage>,
    pub file: Option<Firmware>,
    pub reported: Option<PackageStatus>,
    /// The stored file the relay reports, when Politburo has it.
    pub reported_file: Option<Firmware>,
    /// File digests in full, for a tooltip, and shortened for the page.
    pub assigned_digest: Option<[String; 2]>,
    pub reported_digest: Option<[String; 2]>,
    pub matches_assignment: Option<bool>,
    /// The bridge that has to be updated before this remote relay gets the image, by name.
    pub waits_for: Option<String>,
}

/// A file digest in full and as its first twelve hex digits.
fn digest_text(digest: &managed::Fingerprint) -> [String; 2] {
    let full = hex::encode(digest.0);
    let short = format!("{}…", &full[..12]);
    [full, short]
}

impl Rollout {
    /// The reported package state's wire name, such as `rolled_back`, or empty when nothing was reported.
    pub fn state(&self) -> String {
        self.reported
            .map(|status| crate::pages::wire(status.state))
            .unwrap_or_default()
    }

    /// Whether the relay refused or rolled back the assigned file, so the operator should assign another.
    pub fn needs_another_file(&self) -> bool {
        matches!(self.state().as_str(), "invalid" | "rolled_back")
    }

    /// Whether the relay needs a visit with the Service Wi-Fi to get the assigned file.
    pub fn waits_for_visit(&self) -> bool {
        self.reported
            .is_some_and(|status| status.state == managed::PackageState::Waiting)
            && self.matches_assignment == Some(true)
            && self.waits_for.is_none()
    }
}

fn rollout(policy: &RelaySettings, status: Option<&RelayStatus>, files: &[Firmware]) -> [Rollout; 2] {
    [
        (
            "Relay image",
            "relay",
            policy.relay_firmware,
            status.and_then(|r| r.relay_firmware),
        ),
        (
            "Display package",
            "display",
            policy.display_firmware,
            status.and_then(|r| r.display_firmware),
        ),
    ]
    .map(|(label, kind, assigned, reported)| {
        let stored = |sha256: &managed::Fingerprint| {
            let digest = hex::encode(sha256.0);
            files
                .iter()
                .find(|file| file.kind == kind && file.digest == digest)
                .cloned()
        };
        let file = assigned.and_then(|package| stored(&package.sha256));
        Rollout {
            label,
            field: if kind == "relay" {
                "relay_firmware"
            } else {
                "display_firmware"
            },
            assigned,
            file,
            reported,
            reported_file: reported.and_then(|status| stored(&status.sha256)),
            assigned_digest: assigned.map(|package| digest_text(&package.sha256)),
            reported_digest: reported.map(|status| digest_text(&status.sha256)),
            matches_assignment: assigned.zip(reported).map(|(a, r)| a.sha256 == r.sha256),
            waits_for: None,
        }
    })
}

pub fn firmware_rollout(policy: &RelaySettings, observations: &[Value], files: &[Firmware]) -> Result<[Rollout; 2]> {
    let status: Option<RelayStatus> = reported(observations, "status")?;
    Ok(rollout(policy, status.as_ref(), files))
}

fn matches_current(current: Option<u64>, revision: Option<u64>) -> Option<&'static str> {
    Some(if current? == revision? { "Yes" } else { "No" })
}

pub fn approved_display_status(
    pairings: &[PendingPairing],
    observations: &[Value],
    current: Option<u64>,
    assigned_package: Option<&Firmware>,
    now_ms: u64,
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
            let cadence: Option<Cadence> = observation
                .and_then(|row| row["cadence"].as_str())
                .map(serde_json::from_str)
                .transpose()?;
            let deadline_ms = cadence
                .as_ref()
                .zip(report.as_ref())
                .and_then(|(cadence, report)| cadence.deadline_ms(report));
            let applied = observation.and_then(|row| row["applied"].as_u64());
            let firmware_note = assigned_package.zip(report.as_ref()).and_then(|(file, report)| {
                firmware_note(file, &report.model, &report.firmware, report.build.as_deref())
            });
            Ok(DisplayRow {
                display: pairing.display,
                name: pairing.name.clone(),
                model: pairing.model.clone(),
                firmware: pairing.firmware.clone(),
                last_check_in: report
                    .as_ref()
                    .and_then(|report| report.observed_ms)
                    .and_then(|observed| check_in(observed, now_ms)),
                power: report.as_ref().and_then(|report| power_state(report, now_ms)),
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
                package: assigned_package.map(|file| version_build(&file.version, file.build.as_deref())),
                firmware_note,
                deadline_ms,
                missing: deadline_ms.is_some_and(|deadline| now_ms > deadline),
                report,
            })
        })
        .collect()
}

#[derive(Serialize)]
pub struct Stream {
    pub label: &'static str,
    pub published: Option<i64>,
    pub published_ms: Option<i64>,
    pub desired: Option<i64>,
    pub accepted: Option<u64>,
    pub observed_ms: Option<u64>,
    pub refused: Option<Refused>,
    pub state: &'static str,
}

/// How a remote relay and its bridge hear each other over LoRa, in words.
#[derive(Serialize)]
pub struct LinkSignals {
    pub at_bridge: String,
    /// Bridges up to 2.2.0 do not tell this.
    pub at_remote: Option<String>,
}

pub fn link_signals(link: &LinkStatus) -> LinkSignals {
    let signal =
        |rssi_dbm: i16, snr_quarters: i8| format!("{rssi_dbm} dBm, SNR {:.0} dB", f32::from(snr_quarters) / 4.0);
    let remote = link.remote_rssi_dbm.zip(link.remote_snr_quarters);
    LinkSignals {
        at_bridge: signal(link.rssi_dbm, link.snr_quarters),
        at_remote: remote.map(|(rssi_dbm, snr_quarters)| signal(rssi_dbm, snr_quarters)),
    }
}

/// The LoRa link in a relay's latest status, and when that was.
pub fn relay_link(observations: &[Value], now_ms: u64) -> Result<Option<(LinkSignals, Option<CheckIn>)>> {
    let status: Option<RelayStatus> = reported(observations, "status")?;
    Ok(status.and_then(|status| {
        let heard = status.observed_ms.and_then(|at| check_in(at, now_ms));
        Some((link_signals(&status.link?), heard))
    }))
}

fn reported<T: serde::de::DeserializeOwned>(rows: &[Value], topic: &str) -> Result<Option<T>> {
    rows.iter()
        .find(|row| row["topic"] == topic)
        .map(|row| serde_json::from_value(row["payload"].clone()).map_err(Error::from))
        .transpose()
}

impl Database {
    pub async fn fleet(&self) -> Result<Vec<FleetGroup>> {
        let now = u64::try_from(now_ms()?)?;
        let files = self.firmware_rows().await?;
        let entries = self.content_entries().await?;
        let mut fleet = HashMap::<_, Vec<_>>::new();
        for relay in self.relay_rows().await? {
            let observations = self.observed_rows(relay.relay).await?;
            let status: Option<RelayStatus> = reported(&observations, "status")?;
            let settings = self.relay_policy(relay.relay).await?.relay_settings;
            let heartbeat = settings.heartbeat_s;
            let link = status.as_ref().and_then(|report| report.link.as_ref());
            let report_interval = link.map_or(0, |link| link.interval_s);
            let freshness = status.as_ref().and_then(|report| report.observed_ms).map(|seen| {
                // A bridge asks its remote relays less often than they would report by themselves.
                let interval = report_interval.max(heartbeat);
                if now.saturating_sub(seen) > u64::from(interval) * 3_000 {
                    "Missing"
                } else {
                    "Recent"
                }
            });
            let pairings = self.pairing_rows(relay.relay).await?;
            let pending = pairings.iter().filter(|pairing| pairing.decision == "pending").count();
            let delivery = self.delivery(relay.relay, &observations).await?;
            let mut rollout = rollout(&settings, status.as_ref(), &files);
            if let Some(via) = &relay.via
                && self.image_waits(relay.relay, settings.relay_firmware).await?
            {
                rollout[0].waits_for = Some(via.name());
            }
            let displays = approved_display_status(
                &pairings,
                &observations,
                delivery.current_content,
                rollout[1].file.as_ref(),
                now,
            )?;
            let content = ContentLabel::of(&entries, self.default_content(relay.relay).await?);
            let relay_current = delivery
                .streams
                .iter()
                .any(|stream| stream.label == "Content" && stream.state == "delivered" && stream.desired.is_none());
            let up_to_date = if relay_current {
                displays.iter().filter(|d| d.applied_current == Some("Yes")).count()
            } else {
                0
            };
            let link = link.map(link_signals);
            fleet.entry(relay.site_id).or_default().push(FleetRow {
                up_to_date,
                displays,
                content,
                rollout,
                delivery,
                availability: self.availability(relay.relay, &observations).await?,
                relay,
                status,
                link,
                freshness,
                pending,
            });
        }
        let mut groups: Vec<_> = self
            .sites()
            .await?
            .into_iter()
            .map(|site| FleetGroup::new(site.name, fleet.remove(&Some(site.id)).unwrap_or_default()))
            .collect();
        if let Some(rows) = fleet.remove(&None) {
            let name = if groups.is_empty() { "All relays" } else { "No site" };
            groups.push(FleetGroup::new(name.to_owned(), rows));
        }
        Ok(groups)
    }

    /// The relay's broker availability. A remote relay is offline with its bridge, whose last word on it stays on the
    /// broker.
    pub async fn availability(&self, relay: DeviceId, observations: &[Value]) -> Result<Option<Availability>> {
        let mut availability = Availability::from_observations(observations);
        let Some(via) = self.relay_via(relay).await? else {
            return Ok(availability);
        };
        let Some(own) = &mut availability else {
            return Ok(None);
        };
        own.cut_off = if !self.mqtt_active(relay).await? {
            Some("Its bridge no longer reports it")
        } else if !via.listed {
            Some("No longer paired with its bridge")
        } else if !self.mqtt_active(via.bridge).await? {
            Some("Its bridge is revoked")
        } else {
            let bridge = first(
                &self.connection,
                "SELECT payload FROM managed_reports WHERE relay_id=?1 AND topic='availability'",
                [via.bridge.to_string()],
            )
            .await?;
            let online = match bridge {
                Some(row) => row.get::<Vec<u8>>(0)? == b"online",
                None => false,
            };
            (!online).then_some("Its bridge is offline")
        };
        if own.cut_off.is_some() {
            own.payload = "offline".into();
        }
        Ok(availability)
    }

    pub async fn mqtt_active(&self, relay: DeviceId) -> Result<bool> {
        self.journal.check()?;
        let row = first(
            &self.connection,
            "SELECT epoch FROM managed_relays WHERE relay_id=?1 AND (via_relay IS NULL OR epoch=0)",
            [relay.to_string()],
        )
        .await?;
        Ok(match row {
            Some(row) => self.journal.permitted(relay, row.get(0)?),
            None => false,
        })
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
        let is_status = topic == "status";
        let tx = self.connection.unchecked_transaction().await?;
        let display_name = if let Some(display) = report.display {
            let Some(row) = first(
                &tx,
                "SELECT name FROM pairings WHERE relay_id=?1 AND display_id=?2 AND decision='approved'",
                params![id.clone(), display.to_string()],
            )
            .await?
            else {
                return Ok(false);
            };
            Some(row.get::<String>(0)?)
        } else {
            None
        };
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
        if let Some(name) = display_name {
            let status: DisplayStatus = managed::decode(&payload)?;
            confirm_cadence(&tx, &id, &name, &topic, &status).await?;
        }
        tx.execute(
            "INSERT INTO managed_reports VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(relay_id,topic)
             DO UPDATE SET payload=excluded.payload,observed_ms=excluded.observed_ms,prior=excluded.prior,
               applied_revision=excluded.applied_revision",
            params![id, topic, payload, observed, i64::from(retained), applied],
        )
        .await?;
        tx.commit().await?;
        if is_status {
            self.release_images(relay).await?;
        }
        Ok(true)
    }

    pub async fn observed_rows(&self, relay: DeviceId) -> Result<Vec<serde_json::Value>> {
        let mut rows = self
            .connection
            .query(
                "SELECT r.topic, r.payload, r.observed_ms, r.prior, r.applied_revision, c.cadence
                 FROM managed_reports r LEFT JOIN display_cadence c ON c.relay_id=r.relay_id AND c.topic=r.topic
                 WHERE r.relay_id=?1 ORDER BY r.topic",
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
                "applied": row.get::<Option<i64>>(4)?, "payload": payload, "cadence": row.get::<Option<String>>(5)?,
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

#[cfg(test)]
mod tests {
    use super::{firmware_note, version_build};
    use crate::files::Firmware;

    #[test]
    fn firmware_notes_explain_only_what_versions_do_not() {
        let package = Firmware {
            digest: String::new(),
            kind: "display".into(),
            size: 0,
            model: "E1002".into(),
            version: "1.5.0".into(),
            build: Some("a4ba3527".into()),
        };
        assert_eq!(version_build("1.5.0", Some("a4ba3527")), "1.5.0 · build a4ba3527");
        assert_eq!(version_build("1.5.0", None), "1.5.0");
        let note = |model, version, build| firmware_note(&package, model, version, build);
        assert_eq!(note("E1002", "1.5.0", Some("a4ba3527")), None);
        assert_eq!(note("E1002", "1.4.0", Some("0a0b0c0d")), None);
        assert_eq!(note("E1002", "1.5.0", None), None);
        assert!(note("E1002", "1.5.0", Some("a7e6603f")).is_some_and(|n| n.contains("another build")));
        assert_eq!(note("E1001", "1.5.0", None), None);
        assert!(note("E1003", "1.5.0", None).is_some_and(|n| n.contains("another model")));
    }
}
