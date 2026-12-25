use super::*;
use hopaganda_proto::managed::Validate;

pub const HOSTNAME_HELP: &str = concat!(
    "Use up to 31 ASCII letters, digits, hyphens, underscores and dots. ",
    "Dots cannot start or end the name or be consecutive. Leave empty for the device default."
);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub relay_settings: RelaySettings,
    pub display_defaults: DisplaySettings,
}

impl Policy {
    fn validate_fields(&self) -> Result<()> {
        let relay = &self.relay_settings;
        if !managed::HEARTBEAT_S.contains(&relay.heartbeat_s) {
            return Err(field_error(
                "heartbeat_s",
                "Heartbeat must be between 10 and 3600 seconds.",
            ));
        }
        if !managed::TELEMETRY_S.contains(&relay.telemetry_s) {
            return Err(field_error(
                "telemetry_s",
                "Telemetry must be between 60 and 86400 seconds.",
            ));
        }
        if relay.oled_timeout_s > managed::MAX_OLED_TIMEOUT_S {
            return Err(field_error(
                "oled_timeout_s",
                "OLED timeout must be between 0 and 86400 seconds.",
            ));
        }
        if !hopaganda_proto::settings::valid_hostname(&relay.hostname) {
            return Err(field_error("hostname", HOSTNAME_HELP));
        }
        if !hopaganda_proto::settings::valid_time_zone(&relay.time_zone) {
            return Err(field_error(
                "time_zone",
                "Pick a zone from the list, type its name such as Europe/Helsinki, or enter a POSIX rule such as \
                 EET-2EEST,M3.5.0/3,M10.5.0/4. Leave it empty for the server's zone.",
            ));
        }
        // Import uses the same protocol NTP host validator as RelaySettings.
        Import {
            ntp: relay.ntp.clone(),
            ..Import::default()
        }
        .validate()
        .map_err(|_| {
            field_error(
                "ntp",
                "Use an NTP hostname or IP address, or leave it empty for the relay default.",
            )
        })?;
        if relay.wifi_local {
            if !relay.wifi.is_empty() {
                return Err(Error::Invalid("a relay reached over LoRa has its own Wi-Fi"));
            }
        } else if relay.wifi.is_empty() {
            return Err(field_error("wifi", "Add at least one Wi-Fi profile."));
        }
        Import {
            wifi: relay.wifi.clone(),
            ..Import::default()
        }
        .validate()
        .map_err(|_| {
            field_error(
                "wifi",
                concat!(
                    "Use up to three valid profiles with distinct SSIDs. WPA-Personal needs an 8–63 byte passphrase. ",
                    "Enterprise needs a server and PEM CA text without NUL bytes. Fixed IPv4 needs an address, ",
                    "contiguous mask, gateway and DNS."
                ),
            )
        })?;
        let defaults = &self.display_defaults;
        if defaults.profiles.is_some() || defaults.hostname.is_some() {
            return Err(field_error(
                "display_defaults",
                "Omit profiles and hostname. Displays inherit Wi-Fi and use their approved name.",
            ));
        }
        defaults.validate().map_err(|_| {
            field_error(
                "display_defaults",
                "One or more display defaults are outside the protocol limits.",
            )
        })
    }

    pub(super) fn imported(import: &mut Import, choices: ImportChoices) -> Self {
        let (time_zone, hostname, ntp) = if choices.relay_settings {
            (
                std::mem::take(&mut import.time_zone),
                std::mem::take(&mut import.hostname),
                std::mem::take(&mut import.ntp),
            )
        } else {
            Default::default()
        };
        let relay_settings = RelaySettings {
            time_zone,
            hostname,
            ntp,
            oled_timeout_s: import.oled_timeout_s.filter(|_| choices.relay_settings).unwrap_or(120),
            heartbeat_s: 60,
            telemetry_s: 300,
            wifi: if choices.wifi {
                std::mem::take(&mut import.wifi)
            } else {
                Vec::new()
            },
            wifi_local: false,
            downloads: None,
            admin_token: import.admin_token.take().filter(|_| choices.admin_token),
            display_firmware: None,
            relay_firmware: None,
        };
        let mut display_defaults = DisplaySettings::defaults();
        display_defaults.profiles = None;
        display_defaults.hostname = None;
        display_defaults.admin_token = import
            .display_admin_token
            .take()
            .filter(|_| choices.display_admin_token);
        Self {
            relay_settings,
            display_defaults,
        }
    }
}

pub fn field_error(field: &'static str, message: &'static str) -> Error {
    Error::PolicyField { field, message }
}

fn policy_record_error(error: Error) -> Error {
    match error {
        Error::Protocol(hopaganda_proto::Error::TooLarge) => field_error(
            "wifi",
            "Reduce the combined Wi-Fi profiles and display defaults. The config must fit MQTT and the inherited display record must fit BLE.",
        ),
        Error::Protocol(hopaganda_proto::Error::InvalidSetting) => field_error(
            "display_defaults",
            "The Wi-Fi profiles and display defaults must produce valid inherited display settings.",
        ),
        _ => error,
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingPairing {
    pub display: DeviceId,
    pub bond: Option<String>,
    pub model: String,
    pub firmware: String,
    pub name: String,
    pub decision: String,
}

impl Database {
    /// A relay submits a newly paired display. One that enrolled in a window the despot opened from Politburo names
    /// that request and is approved at once, even if it was rejected or retired before: typing its code was the
    /// approval.
    pub async fn pending_pairing(&self, id: DeviceId, request: PairingRequest) -> Result<Decision> {
        let relay = id.to_string();
        let now = now_ms()?;
        let tx = self.connection.unchecked_transaction().await?;
        let key = request.display.to_string();
        let claimed = match request.request {
            Some(number) => super::pairing::claim(&tx, &relay, number, &key, now)
                .await?
                .map(|name| (number, name)),
            None => None,
        };
        let bond = request.bond.map(|mark| mark.to_string());
        let row = first(
            &tx,
            "SELECT decision,bond FROM pairings WHERE relay_id=?1 AND display_id=?2",
            params![relay.clone(), key.clone()],
        )
        .await?;
        let mut was_approved = false;
        let mut needs_slot = row.is_none();
        if let Some(row) = row {
            let status = row.get::<String>(0)?;
            let previous = row.get::<Option<String>>(1)?;
            if bond.is_none() && previous.is_some() {
                // An older request cannot replace a bond-aware decision.
                return Ok(Decision::Pending);
            }
            was_approved = status == "approved";
            needs_slot = status == "rejected";
            match status.as_str() {
                "approved" if previous == bond => {
                    if let Some((number, _)) = claimed {
                        tx.execute(
                            "UPDATE pairing_requests SET state='approved', display_id=?2, updated_ms=?3 WHERE id=?1",
                            params![i64::try_from(number)?, key, now],
                        )
                        .await?;
                        tx.commit().await?;
                    }
                    return Ok(Decision::Approved);
                }
                "rejected" if claimed.is_none() => return Ok(Decision::Rejected),
                _ => {}
            }
        }
        if needs_slot {
            let count: i64 = required(
                &tx,
                "SELECT COUNT(*) FROM pairings WHERE relay_id=?1 AND decision!='rejected'",
                [&*relay],
            )
            .await?
            .get(0)?;
            if count >= managed::MAX_DISPLAYS as i64 {
                return Err(Error::RateLimit);
            }
        }
        tx.execute(
            "INSERT INTO pairings (relay_id,display_id,model,firmware,build,name,decision,bond)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending', ?7)
             ON CONFLICT(relay_id,display_id) DO UPDATE SET model=excluded.model, firmware=excluded.firmware,
               build=excluded.build, name=excluded.name, decision='pending', bond=excluded.bond, retired_ms=NULL",
            params![
                relay,
                key.clone(),
                request.model,
                request.firmware,
                request.build,
                request.name.clone(),
                bond
            ],
        )
        .await?;
        let mut decision = Decision::Pending;
        if let Some((number, name)) = claimed
            && super::pairing::approve_claimed(&tx, id, &key, number, [&name, &request.name], now).await?
        {
            decision = Decision::Approved;
        } else if was_approved {
            publish_displays(&tx, id, now).await?;
        }
        tx.commit().await?;
        Ok(decision)
    }

    pub async fn revision_check(&self, relay: DeviceId, held: RevisionCheck) -> Result<RevisionReply> {
        let key = relay.to_string();
        let row = required(
            &self.connection,
            "SELECT m.fenced, (SELECT revision FROM desired WHERE relay_id=?1),
                (SELECT revision FROM managed_desired WHERE relay_id=?1 AND stream='config'),
                (SELECT revision FROM managed_desired WHERE relay_id=?1 AND stream='displays')
             FROM managed_relays m WHERE m.relay_id=?1",
            [&*key],
        )
        .await?;
        let fenced: i64 = row.get(0)?;
        let mut ahead = false;
        for (index, accepted) in [held.content, held.settings, held.displays].into_iter().enumerate() {
            let issued = row.get::<Option<i64>>(index + 1)?.unwrap_or(0);
            ahead |= accepted.is_some_and(|mark| mark > issued as u64);
        }
        if ahead && fenced == 0 {
            self.connection
                .execute("UPDATE managed_relays SET fenced=1 WHERE relay_id=?1", [&*key])
                .await?;
        }
        Ok(RevisionReply {
            state: if ahead || fenced != 0 {
                Standing::Fenced
            } else {
                Standing::Current
            },
            server_ms: u64::try_from(now_ms()?)?,
        })
    }

    pub async fn relay_policy(&self, id: DeviceId) -> Result<Policy> {
        policy(&self.connection, id).await
    }

    pub async fn pairing_rows(&self, id: DeviceId) -> Result<Vec<PendingPairing>> {
        pairings(&self.connection, id).await
    }

    /// Give relays without a time zone of their own the server's, `rule`, from now on. Those whose published config
    /// says otherwise get a new one.
    pub async fn use_server_zone(&mut self, rule: &str) -> Result<()> {
        rule.clone_into(&mut self.server_zone);
        let mut rows = self
            .connection
            .query(
                "SELECT relay_id FROM managed_relays WHERE json_extract(settings, '$.time_zone')=''",
                (),
            )
            .await?;
        let mut relays = Vec::<DeviceId>::new();
        while let Some(row) = rows.next().await? {
            relays.push(row.get::<String>(0)?.parse()?);
        }
        drop(rows);
        for relay in relays {
            // One relay's record that no longer fits must not keep Politburo from starting.
            if let Err(error) = self.refresh_config(relay).await {
                tracing::warn!(%relay, %error, "The server's time zone was not sent");
            }
        }
        Ok(())
    }

    /// Send a relay its settings anew if they would differ from the last ones sent: what Politburo adds to its policy
    /// may have changed.
    pub(super) async fn refresh_config(&self, relay: DeviceId) -> Result<()> {
        let row = first(
            &self.connection,
            "SELECT v.payload FROM managed_desired d
             JOIN managed_revisions v ON v.relay_id=d.relay_id AND v.stream=d.stream AND v.revision=d.revision
             WHERE d.relay_id=?1 AND d.stream='config'",
            [relay.to_string()],
        )
        .await?;
        let Some(row) = row else { return Ok(()) };
        let published: RelayConfig = managed::decode(&row.get::<Vec<u8>>(0)?)?;
        let tx = self.connection.unchecked_transaction().await?;
        let policy = policy(&tx, relay).await?;
        if effective(&tx, relay, &policy, &self.server_zone).await? != published.relay_settings {
            publish_config(&tx, relay, &policy, &self.server_zone, now_ms()?).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_policy(&self, id: DeviceId, proposed: Policy) -> Result<()> {
        let key = id.to_string();
        let tx = self.connection.unchecked_transaction().await?;
        let old = policy(&tx, id).await?;
        check_package(&tx, proposed.relay_settings.display_firmware, "display").await?;
        check_package(&tx, proposed.relay_settings.relay_firmware, "relay").await?;
        // The relay may run on other Wi-Fi than its settings say: a local override, or the set before one that failed.
        // Saving is how the despot replaces those, so it publishes then even without a change.
        let report = first(
            &tx,
            "SELECT payload FROM managed_reports WHERE relay_id=?1 AND topic='config/reported'",
            [&*key],
        )
        .await?
        .map(|row| row.get::<Vec<u8>>(0))
        .transpose()?;
        let strayed = report
            .and_then(|payload| managed::decode::<managed::ConfigReported>(&payload).ok())
            .is_some_and(|report| report.wifi != managed::WifiSource::Central);
        if !strayed
            && old.relay_settings == proposed.relay_settings
            && old.display_defaults == proposed.display_defaults
        {
            config(id, &proposed, &proposed.relay_settings, 1, 1, std::iter::empty()).map_err(policy_record_error)?;
            return Ok(());
        }
        let at = now_ms()?;
        publish_config(&tx, id, &proposed, &self.server_zone, at)
            .await
            .map_err(policy_record_error)?;
        tx.execute(
            "UPDATE managed_relays SET settings=?2, display_defaults=?3 WHERE relay_id=?1",
            params![
                key,
                serde_json::to_string(&proposed.relay_settings)?,
                serde_json::to_string(&proposed.display_defaults)?
            ],
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn retire_display(&self, relay: DeviceId, display: DeviceId) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        let key = relay.to_string();
        let display = display.to_string();
        let current = required(
            &tx,
            "SELECT decision,retired_ms FROM pairings WHERE relay_id=?1 AND display_id=?2",
            params![key.clone(), display.clone()],
        )
        .await?;
        if current.get::<Option<i64>>(1)?.is_some() {
            return Ok(());
        }
        if current.get::<String>(0)? != "approved" {
            return Err(Error::Invalid("only approved displays can be retired"));
        }
        let now = now_ms()?;
        tx.execute(
            "UPDATE pairings SET decision='rejected',retired_ms=?3 WHERE relay_id=?1 AND display_id=?2",
            params![key.clone(), display.clone(), now],
        )
        .await?;
        publish_displays(&tx, relay, now).await?;
        audit(&tx, "despot", "display-retired", &format!("{key}/{display}"), None, now).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn decide_pairing(
        &self,
        id: DeviceId,
        display: DeviceId,
        bond: Option<String>,
        approve: bool,
        name: String,
    ) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        let relay = id.to_string();
        let display = display.to_string();
        let current = required(
            &tx,
            "SELECT decision, name, retired_ms, bond FROM pairings WHERE relay_id=?1 AND display_id=?2",
            params![relay.clone(), display.clone()],
        )
        .await?;
        if current.get::<Option<i64>>(2)?.is_some() {
            return Err(Error::Invalid("display is retired"));
        }
        if current.get::<Option<String>>(3)? != bond {
            return Err(Error::Conflict(
                "the display's BLE bond changed. Reload the page before deciding",
            ));
        }
        let was_approved = current.get::<String>(0)? == "approved";
        let decision = if approve { "approved" } else { "rejected" };
        if decision == current.get::<String>(0)? && (!approve || name == current.get::<String>(1)?) {
            return Ok(());
        }
        if approve {
            if first(
                &tx,
                "SELECT display_id FROM pairings WHERE display_id=?1 AND relay_id<>?2 AND decision='approved'",
                params![display.clone(), relay.clone()],
            )
            .await?
            .is_some()
            {
                return Err(Error::Invalid("display is already approved on another relay"));
            }
            let current = policy(&tx, id).await?;
            config(
                id,
                &current,
                &current.relay_settings,
                1,
                1,
                std::iter::once(name.as_str()),
            )?;
        }
        tx.execute(
            "UPDATE pairings SET decision=?3, name=?4 WHERE relay_id=?1 AND display_id=?2",
            params![relay, display, decision, name],
        )
        .await?;
        if approve || was_approved {
            publish_displays(&tx, id, now_ms()?).await?;
        }
        tx.commit().await?;
        Ok(())
    }
}

pub(super) async fn policy(conn: &Connection, id: DeviceId) -> Result<Policy> {
    let row = required(
        conn,
        "SELECT settings, display_defaults FROM managed_relays WHERE relay_id=?1",
        [id.to_string()],
    )
    .await?;
    Ok(Policy {
        relay_settings: serde_json::from_str(&row.get::<String>(0)?)?,
        display_defaults: serde_json::from_str(&row.get::<String>(1)?)?,
    })
}

async fn pairings(conn: &Connection, id: DeviceId) -> Result<Vec<PendingPairing>> {
    let mut rows = conn
        .query(
            "SELECT display_id, model, firmware, name,
                CASE WHEN retired_ms IS NULL THEN decision ELSE 'retired' END, bond
                FROM pairings WHERE relay_id=?1 ORDER BY display_id",
            [id.to_string()],
        )
        .await?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next().await? {
        entries.push(PendingPairing {
            display: row.get::<String>(0)?.parse()?,
            model: row.get(1)?,
            firmware: row.get(2)?,
            name: row.get(3)?,
            decision: row.get(4)?,
            bond: row.get(5)?,
        });
    }
    Ok(entries)
}

/// The settings a relay gets: those of its policy, with `server_zone` if it has no time zone, and for a remote relay
/// the access to its firmware. An image its bridge is not ready for is left out.
async fn effective(conn: &Connection, id: DeviceId, policy: &Policy, server_zone: &str) -> Result<RelaySettings> {
    let mut settings = policy.relay_settings.clone();
    if settings.time_zone.is_empty() {
        server_zone.clone_into(&mut settings.time_zone);
    }
    if settings.wifi_local {
        settings.downloads = Some(super::service::downloads(conn, id).await?);
        if super::remotes::waits_for_bridge(conn, id, settings.relay_firmware).await? {
            settings.relay_firmware = None;
        }
    }
    Ok(settings)
}

/// The relay's config record with the `settings` it gets.
pub(super) fn config<'a>(
    relay: DeviceId,
    policy: &Policy,
    settings: &RelaySettings,
    at: i64,
    revision: i64,
    names: impl Iterator<Item = &'a str>,
) -> Result<Vec<u8>> {
    policy.validate_fields()?;
    let config = RelayConfig {
        v: managed::VERSION,
        relay,
        revision: u64::try_from(revision)?,
        issued_ms: u64::try_from(at)?,
        relay_settings: settings.clone(),
        display_defaults: policy.display_defaults.clone(),
    };
    for name in names {
        config.display_record(name).encode_completed()?;
    }
    Ok(managed::encode(&config)?)
}

pub(super) async fn publish_config(
    conn: &Connection,
    id: DeviceId,
    policy: &Policy,
    server_zone: &str,
    at: i64,
) -> Result<()> {
    let displays = pairings(conn, id).await?;
    let revision = stream_revision(conn, id, "config", at).await?;
    let settings = effective(conn, id, policy, server_zone).await?;
    let bytes = config(
        id,
        policy,
        &settings,
        at,
        revision,
        displays
            .iter()
            .filter(|d| d.decision == "approved")
            .map(|d| d.name.as_str()),
    )?;
    publish_policy(conn, id, "config", at, revision, bytes).await
}

pub(super) async fn publish_displays(conn: &Connection, id: DeviceId, at: i64) -> Result<()> {
    let displays = pairings(conn, id)
        .await?
        .into_iter()
        .filter(|d| d.decision == "approved")
        .map(|d| -> Result<_> {
            Ok(ApprovedDisplay {
                display: d.display,
                bond: d.bond.as_deref().map(str::parse).transpose()?,
                name: d.name,
            })
        })
        .collect::<Result<_>>()?;
    let revision = stream_revision(conn, id, "displays", at).await?;
    let bytes = managed::encode(&RelayDisplays {
        v: managed::VERSION,
        relay: id,
        revision: u64::try_from(revision)?,
        issued_ms: u64::try_from(at)?,
        displays,
    })?;
    publish_policy(conn, id, "displays", at, revision, bytes).await
}

async fn stream_revision(conn: &Connection, relay: DeviceId, stream: &str, at: i64) -> Result<i64> {
    let last = first(
        conn,
        "SELECT revision FROM managed_desired WHERE relay_id=?1 AND stream=?2",
        params![relay.to_string(), stream],
    )
    .await?
    .map(|row| row.get::<i64>(0))
    .transpose()?
    .unwrap_or(0);
    policy_revision(at, last)
}

async fn publish_policy(
    conn: &Connection,
    id: DeviceId,
    stream: &str,
    at: i64,
    revision: i64,
    bytes: Vec<u8>,
) -> Result<()> {
    let relay = id.to_string();
    conn.execute(
        "INSERT INTO managed_revisions VALUES (?1, ?2, ?3, ?4, ?5)",
        params![relay.clone(), stream, revision, at, bytes],
    )
    .await?;
    conn.execute(
        "INSERT INTO managed_desired VALUES (?1, ?2, ?3)
        ON CONFLICT(relay_id,stream) DO UPDATE SET revision=excluded.revision",
        params![relay.clone(), stream, revision],
    )
    .await?;
    conn.execute(
        "INSERT INTO managed_outbox VALUES (?1, ?2, ?3)
        ON CONFLICT(relay_id,stream) DO UPDATE SET generation=excluded.generation",
        params![relay.clone(), stream, revision],
    )
    .await?;
    audit(conn, "despot", stream, &relay, Some(revision), at).await
}

async fn check_package(conn: &Connection, package: Option<managed::FirmwarePackage>, kind: &str) -> Result<()> {
    if let Some(package) = package {
        let row = first(
            conn,
            "SELECT size FROM firmware WHERE digest=?1 AND kind=?2",
            params![hex::encode(package.sha256.0), kind],
        )
        .await?
        .ok_or(Error::NotFound)?;
        if row.get::<i64>(0)? != i64::from(package.bytes) {
            return Err(Error::Invalid("firmware size differs from the stored file"));
        }
    }
    Ok(())
}

impl Database {
    pub async fn clear_fence(&self, id: DeviceId) -> Result<()> {
        if !self.mqtt_active(id).await? {
            return Err(Error::NotFound);
        }
        let tx = self.connection.unchecked_transaction().await?;
        let relay = id.to_string();
        tx.execute("UPDATE managed_relays SET fenced=0 WHERE relay_id=?1", [&*relay])
            .await?;
        tx.execute(
            "INSERT OR REPLACE INTO outbox SELECT relay_id, revision FROM desired WHERE relay_id=?1",
            [&*relay],
        )
        .await?;
        tx.execute(
            "INSERT OR REPLACE INTO managed_outbox
            SELECT relay_id, stream, revision FROM managed_desired WHERE relay_id=?1",
            [&*relay],
        )
        .await?;
        audit(&tx, "despot", "relay-unfenced", &relay, None, now_ms()?).await?;
        tx.commit().await?;
        Ok(())
    }
}
