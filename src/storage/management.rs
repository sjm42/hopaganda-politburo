use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit, Mac};
use hopaganda_proto::{
    DeviceId,
    managed::{
        self, ApprovedDisplay, Credentials, Decision, EnrollmentReply, EnrollmentRequest, Import, MqttAccess,
        PairingRequest, RelayConfig, RelayDisplays, RelaySettings, RevisionCheck, RevisionReply, Secret, Standing,
    },
    settings::DisplaySettings,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::*;

const SESSION_MS: i64 = managed::PENDING_EXPIRY_S as i64 * 1000;
const WINDOW_MS: i64 = managed::ENROLLMENT_WINDOW_S as i64 * 1000;
const MAX_PENDING: usize = 256;

#[derive(Clone, Debug, Serialize)]
pub struct EnrollmentRow {
    pub relay: DeviceId,
    pub code: String,
    pub model: String,
    pub firmware: String,
    pub expires_ms: i64,
    pub state: Decision,
    pub preview: ImportPreview,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportPreview {
    wifi: Vec<String>,
    displays: Vec<String>,
    hostname: String,
    ntp: String,
    time_zone: String,
    oled_timeout_s: Option<u32>,
    admin_token: bool,
    display_admin_token: bool,
}

impl From<&Import> for ImportPreview {
    fn from(import: &Import) -> Self {
        Self {
            wifi: import.wifi.iter().map(|p| p.ssid.clone()).collect(),
            displays: import
                .displays
                .iter()
                .map(|d| format!("{} · {}", d.display, d.name))
                .collect(),
            hostname: import.hostname.clone(),
            ntp: import.ntp.clone(),
            time_zone: import.time_zone.clone(),
            oled_timeout_s: import.oled_timeout_s,
            admin_token: import.admin_token.is_some(),
            display_admin_token: import.display_admin_token.is_some(),
        }
    }
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ImportChoices {
    pub wifi: bool,
    pub displays: bool,
    pub admin_token: bool,
    pub display_admin_token: bool,
    pub relay_settings: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub relay_settings: RelaySettings,
    pub display_defaults: DisplaySettings,
}

impl Policy {
    fn imported(import: &mut Import, choices: ImportChoices) -> Self {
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

struct Pending {
    id: DeviceId,
    session: [u8; 32],
    code: String,
    model: String,
    firmware: String,
    build: Option<String>,
    proposed: Import,
    expires_ms: i64,
    rejected: bool,
    approval: Option<Approval>,
}

struct Approval {
    nonce: [u8; 32],
    epoch: i64,
    policy: Policy,
    imported_displays: Vec<managed::DisplayImport>,
    device_hash: [u8; 32],
    mqtt_hash: [u8; 32],
    collected: bool,
}

impl Pending {
    fn decision(&self) -> Decision {
        if self.rejected {
            Decision::Rejected
        } else if self.approval.is_some() {
            Decision::Approved
        } else {
            Decision::Pending
        }
    }

    fn reply(&self) -> Result<EnrollmentReply> {
        Ok(EnrollmentReply {
            state: self.decision(),
            expires_ms: Some(u64::try_from(self.expires_ms)?),
        })
    }

    fn row(&self) -> EnrollmentRow {
        EnrollmentRow {
            relay: self.id,
            code: self.code.clone(),
            model: self.model.clone(),
            firmware: self.firmware.clone(),
            state: self.decision(),
            expires_ms: self.expires_ms,
            preview: (&self.proposed).into(),
        }
    }
}

pub(super) struct Enrollments {
    key: [u8; 32],
    window_ms: i64,
    pending: HashMap<DeviceId, Pending>,
}

impl Enrollments {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            key: random()?,
            window_ms: 0,
            pending: HashMap::new(),
        })
    }

    fn session(&self, digest: &[u8; 32], now: i64) -> Result<&Pending> {
        let pending = self
            .pending
            .values()
            .find(|p| digest.ct_eq(&p.session).into())
            .ok_or(Error::Unauthenticated)?;
        if now >= pending.expires_ms {
            return Err(Error::NotFound);
        }
        if pending.rejected {
            return Err(Error::Rejected);
        }
        Ok(pending)
    }
}

pub fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

fn random() -> Result<[u8; 32]> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(Error::Random)?;
    Ok(random)
}

fn token(key: &[u8; 32], nonce: &[u8; 32], purpose: &[u8]) -> Result<Secret> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error::Unavailable)?;
    mac.update(purpose);
    mac.update(nonce);
    Ok(Secret::new(URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes()))?)
}

#[derive(Clone)]
pub struct MqttIdentity {
    pub uri: String,
    pub ca: String,
}

impl MqttIdentity {
    fn credentials(&self, relay: DeviceId, key: &[u8; 32], nonce: &[u8; 32]) -> Result<Credentials> {
        let identity = relay.to_string();
        Ok(Credentials {
            relay,
            device_token: token(key, nonce, b"politburo-device-token-v1")?,
            mqtt: MqttAccess {
                uri: self.uri.clone(),
                client_id: identity.clone(),
                username: identity,
                password: token(key, nonce, b"politburo-mqtt-password-v1")?,
                root: "hopaganda/v1".into(),
                ca: self.ca.clone(),
            },
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Revocation {
    pub relay: DeviceId,
    pub epoch: i64,
    pub at_ms: i64,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kick {
    pub relay: DeviceId,
    pub epoch: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
enum JournalEntry {
    Revoke(Revocation),
    Kicked(Kick),
}

pub(super) struct Journal {
    file: File,
    revoked: HashMap<DeviceId, (Revocation, bool)>,
    failed: bool,
}

impl Journal {
    pub(super) fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("revocations.jsonl");
        let file = OpenOptions::new().append(true).create(true).mode(0o600).open(&path)?;
        file.sync_all()?;
        File::open(dir)?.sync_all()?;
        let mut journal = Self {
            file,
            revoked: HashMap::new(),
            failed: false,
        };
        let mut reader = BufReader::new(File::open(path)?);
        let mut line = Vec::new();
        while reader.read_until(b'\n', &mut line)? != 0 {
            if line.last() != Some(&b'\n') || line.len() > 4096 {
                return Err(Error::Invalid(
                    "revocation journal has an incomplete or oversized record",
                ));
            }
            let entry = serde_json::from_slice(&line).map_err(|_| Error::Invalid("invalid revocation journal"))?;
            journal.apply(entry)?;
            line.clear();
        }
        Ok(journal)
    }

    fn apply(&mut self, entry: JournalEntry) -> Result<()> {
        match entry {
            JournalEntry::Revoke(record) => {
                if self.epoch(record.relay).checked_add(1) != Some(record.epoch) {
                    return Err(Error::Invalid("revocation journal sequence is invalid"));
                }
                self.revoked.insert(record.relay, (record, false));
            }
            JournalEntry::Kicked(kick) => {
                let (record, done) = self.revoked.get_mut(&kick.relay).ok_or(Error::Unavailable)?;
                if record.epoch != kick.epoch {
                    return Err(Error::Invalid("revocation kick sequence is invalid"));
                }
                *done = true;
            }
        }
        Ok(())
    }

    fn append(&mut self, entry: JournalEntry) -> Result<()> {
        self.check()?;
        let mut bytes = serde_json::to_vec(&entry)?;
        bytes.push(b'\n');
        if let Err(error) = self.file.write_all(&bytes).and_then(|_| self.file.sync_all()) {
            self.failed = true;
            return Err(error.into());
        }
        self.apply(entry)
    }

    fn check(&self) -> Result<()> {
        if self.failed { Err(Error::Unavailable) } else { Ok(()) }
    }

    fn epoch(&self, relay: DeviceId) -> i64 {
        self.revoked.get(&relay).map_or(0, |(record, _)| record.epoch)
    }

    fn permitted(&self, relay: DeviceId, epoch: i64) -> bool {
        !self.failed && epoch == self.epoch(relay)
    }

    fn needs_kick(&self, relay: DeviceId) -> bool {
        self.revoked.get(&relay).is_some_and(|(_, done)| !done)
    }
}

#[derive(Debug, Serialize)]
pub struct RelayRow {
    pub relay: DeviceId,
    pub model: String,
    pub firmware: String,
    pub fenced: bool,
    pub epoch: i64,
    pub revoked: Option<Revocation>,
    pub kick_pending: bool,
}

#[derive(Debug, Serialize)]
pub struct PendingPairing {
    pub display: DeviceId,
    pub model: String,
    pub firmware: String,
    pub name: String,
    pub decision: String,
}

pub enum Collection {
    Waiting(EnrollmentReply),
    Ready(Credentials),
}

impl Database {
    pub fn open_enrollment(&mut self) -> Result<i64> {
        self.enrollment.window_ms = now_ms()?.checked_add(WINDOW_MS).ok_or(Error::Exhausted)?;
        Ok(self.enrollment.window_ms)
    }

    pub fn enrollment_rows(&self) -> Result<(i64, Vec<EnrollmentRow>)> {
        let now = now_ms()?;
        let mut rows: Vec<_> = self
            .enrollment
            .pending
            .values()
            .filter(|p| p.expires_ms > now && !p.rejected)
            .map(Pending::row)
            .collect();
        rows.sort_by_key(|row| row.relay.0);
        Ok((self.enrollment.window_ms, rows))
    }

    async fn relay_epoch(&self, id: DeviceId) -> Result<Option<i64>> {
        first(
            &self.connection,
            "SELECT epoch FROM managed_relays WHERE relay_id=?1",
            [id.to_string()],
        )
        .await?
        .map(|row| row.get::<i64>(0).map_err(Error::from))
        .transpose()
    }

    pub async fn enroll(&mut self, request: EnrollmentRequest) -> Result<EnrollmentReply> {
        self.journal.check()?;
        let now = now_ms()?;
        if now >= self.enrollment.window_ms {
            return Err(Error::EnrollmentClosed);
        }
        let id = request.relay;
        if self
            .relay_epoch(id)
            .await?
            .is_some_and(|epoch| self.journal.permitted(id, epoch))
        {
            return Err(Error::AlreadyActive);
        }
        let session = digest(request.session.as_str());
        if let Some(previous) = self.enrollment.pending.get(&id)
            && previous.session.ct_eq(&session).into()
            && previous.expires_ms > now
        {
            if previous.rejected {
                return Err(Error::Rejected);
            }
            return previous.reply();
        }
        self.enrollment
            .pending
            .retain(|_, pending| pending.expires_ms.saturating_add(SESSION_MS) > now);
        if self
            .enrollment
            .pending
            .values()
            .any(|other| other.id != id && bool::from(other.session.ct_eq(&session)))
        {
            return Err(Error::Invalid("session is already in use"));
        }
        if self.enrollment.pending.len() >= MAX_PENDING && !self.enrollment.pending.contains_key(&id) {
            return Err(Error::RateLimit);
        }
        let pending = Pending {
            id,
            session,
            code: request.code,
            model: request.model,
            firmware: request.firmware,
            build: request.build,
            proposed: request.import,
            expires_ms: now.checked_add(SESSION_MS).ok_or(Error::Exhausted)?,
            rejected: false,
            approval: None,
        };
        let reply = pending.reply()?;
        self.enrollment.pending.insert(id, pending);
        Ok(reply)
    }

    pub fn poll_enrollment(&self, session: [u8; 32]) -> Result<EnrollmentReply> {
        self.enrollment.session(&session, now_ms()?)?.reply()
    }

    pub fn approve_enrollment(
        &mut self,
        id: DeviceId,
        code: &str,
        choices: ImportChoices,
        broker: &MqttIdentity,
    ) -> Result<()> {
        self.journal.check()?;
        if self.journal.needs_kick(id) {
            return Err(Error::Unavailable);
        }
        let now = now_ms()?;
        let pending = self.enrollment.pending.get_mut(&id).ok_or(Error::NotFound)?;
        if pending.code != code || now >= pending.expires_ms || pending.rejected {
            return Err(Error::NotFound);
        }
        if pending.approval.is_some() {
            return Ok(());
        }
        let nonce = random()?;
        let credentials = broker.credentials(id, &self.enrollment.key, &nonce)?;
        managed::encode(&credentials)?;
        let mut proposed = pending.proposed.clone();
        let policy = Policy::imported(&mut proposed, choices);
        let imported_displays = if choices.displays {
            proposed.displays
        } else {
            Vec::new()
        };
        if !policy.relay_settings.wifi.is_empty() {
            config(
                id,
                &policy,
                now,
                now.max(1),
                imported_displays.iter().map(|d| d.name.as_str()),
            )?;
        }
        pending.approval = Some(Approval {
            nonce,
            epoch: self.journal.epoch(id),
            policy,
            imported_displays,
            device_hash: digest(credentials.device_token.as_str()),
            mqtt_hash: digest(credentials.mqtt.password.as_str()),
            collected: false,
        });
        pending.expires_ms = now.checked_add(SESSION_MS).ok_or(Error::Exhausted)?;
        Ok(())
    }

    pub fn reject_enrollment(&mut self, relay: DeviceId, code: &str) -> Result<()> {
        let now = now_ms()?;
        let pending = self.enrollment.pending.get_mut(&relay).ok_or(Error::NotFound)?;
        if pending.code != code || now >= pending.expires_ms {
            return Err(Error::NotFound);
        }
        pending.rejected = true;
        pending.approval = None;
        pending.proposed = Import::default();
        Ok(())
    }

    pub fn collect(&mut self, session: [u8; 32], broker: &MqttIdentity) -> Result<Collection> {
        self.journal.check()?;
        let pending = self.enrollment.session(&session, now_ms()?)?;
        let Some(approval) = &pending.approval else {
            return Ok(Collection::Waiting(pending.reply()?));
        };
        if !self.journal.permitted(pending.id, approval.epoch) {
            return Err(Error::UnauthorizedDevice);
        }
        let id = pending.id;
        let credentials = broker.credentials(id, &self.enrollment.key, &approval.nonce)?;
        if let Some(approval) = self.enrollment.pending.get_mut(&id).and_then(|p| p.approval.as_mut()) {
            approval.collected = true;
        }
        Ok(Collection::Ready(credentials))
    }

    pub async fn confirm(&mut self, device_hash: [u8; 32]) -> Result<()> {
        self.journal.check()?;
        if self.device_identity(device_hash).await?.is_some() {
            return Ok(());
        }
        let now = now_ms()?;
        let (pending, approval) = self
            .enrollment
            .pending
            .values()
            .find_map(|p| {
                let approval = p.approval.as_ref()?;
                (p.expires_ms > now
                    && approval.collected
                    && self.journal.permitted(p.id, approval.epoch)
                    && bool::from(approval.device_hash.ct_eq(&device_hash)))
                .then_some((p, approval))
            })
            .ok_or(Error::UnauthorizedDevice)?;
        let id = pending.id;
        let relay = id.to_string();
        let policy = &approval.policy;
        let tx = self.connection.unchecked_transaction().await?;
        tx.execute(
            "INSERT INTO relays(id) VALUES (?1) ON CONFLICT(id) DO NOTHING",
            [&*relay],
        )
        .await?;
        tx.execute(
            "INSERT OR REPLACE INTO managed_relays
             (relay_id, model, firmware, build, device_hash, mqtt_hash, epoch, fenced, settings, display_defaults)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9)",
            params![
                relay.clone(),
                pending.model.clone(),
                pending.firmware.clone(),
                pending.build.clone(),
                approval.device_hash.to_vec(),
                approval.mqtt_hash.to_vec(),
                approval.epoch,
                serde_json::to_string(&policy.relay_settings)?,
                serde_json::to_string(&policy.display_defaults)?
            ],
        )
        .await?;
        for entry in &approval.imported_displays {
            tx.execute(
                "INSERT INTO pairings VALUES (?1, ?2, ?3, ?4, NULL, ?5, 'pending')
                 ON CONFLICT(relay_id,display_id) DO NOTHING",
                params![
                    relay.clone(),
                    entry.display.to_string(),
                    entry.model.clone(),
                    entry.firmware.clone(),
                    entry.name.clone()
                ],
            )
            .await?;
        }
        if !policy.relay_settings.wifi.is_empty() {
            publish_config(&tx, id, policy, now).await?;
        }
        publish_displays(&tx, id, now).await?;
        audit(&tx, "despot", "relay-enrolled", &relay, None, now).await?;
        tx.commit().await?;
        self.enrollment.pending.remove(&id);
        Ok(())
    }

    pub async fn device_identity(&self, secret: [u8; 32]) -> Result<Option<DeviceId>> {
        self.journal.check()?;
        let row = first(
            &self.connection,
            "SELECT relay_id, epoch FROM managed_relays WHERE device_hash=?1",
            [secret.to_vec()],
        )
        .await?;
        let Some(row) = row else { return Ok(None) };
        let relay = row.get::<String>(0)?.parse()?;
        Ok(self.journal.permitted(relay, row.get(1)?).then_some(relay))
    }

    pub async fn authenticate_mqtt(&self, relay: DeviceId, password: Option<[u8; 32]>) -> Result<bool> {
        self.journal.check()?;
        let row = first(
            &self.connection,
            "SELECT epoch, mqtt_hash FROM managed_relays WHERE relay_id=?1",
            [relay.to_string()],
        )
        .await?;
        if let Some(row) = row
            && self.journal.permitted(relay, row.get(0)?)
        {
            return Ok(password.is_none_or(|hash| {
                row.get::<Vec<u8>>(1)
                    .is_ok_and(|stored| bool::from(stored.as_slice().ct_eq(&hash)))
            }));
        }
        let now = now_ms()?;
        Ok(self
            .enrollment
            .pending
            .get(&relay)
            .filter(|p| p.expires_ms > now)
            .and_then(|p| p.approval.as_ref())
            .is_some_and(|a| {
                a.collected
                    && self.journal.permitted(relay, a.epoch)
                    && password.is_none_or(|hash| bool::from(a.mqtt_hash.ct_eq(&hash)))
            }))
    }

    pub async fn pending_pairing(&self, relay: DeviceId, request: PairingRequest) -> Result<Decision> {
        let relay = relay.to_string();
        let tx = self.connection.unchecked_transaction().await?;
        let key = request.display.to_string();
        let row = first(
            &tx,
            "SELECT decision FROM pairings WHERE relay_id=?1 AND display_id=?2",
            params![relay.clone(), key.clone()],
        )
        .await?;
        if let Some(row) = row {
            let status = row.get::<String>(0)?;
            match status.as_str() {
                "approved" => return Ok(Decision::Approved),
                "rejected" => return Ok(Decision::Rejected),
                _ => {}
            }
        } else {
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
            "INSERT INTO pairings VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'pending')
             ON CONFLICT(relay_id,display_id) DO UPDATE SET model=excluded.model, firmware=excluded.firmware,
               build=excluded.build, name=excluded.name",
            params![relay, key, request.model, request.firmware, request.build, request.name],
        )
        .await?;
        tx.commit().await?;
        Ok(Decision::Pending)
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

    pub async fn revoke(&mut self, relay: DeviceId, confirmation: &str, reason: String) -> Result<()> {
        if relay.to_string() != confirmation
            || reason.trim().is_empty()
            || reason.len() > 256
            || reason.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "confirm the exact relay ID and give a reason up to 256 bytes",
            ));
        }
        let epoch = self.relay_epoch(relay).await?.ok_or(Error::NotFound)?;
        if !self.journal.permitted(relay, epoch) {
            self.journal.check()?;
            return Ok(());
        }
        let epoch = epoch.checked_add(1).ok_or(Error::Exhausted)?;
        self.journal.append(JournalEntry::Revoke(Revocation {
            relay,
            epoch,
            at_ms: now_ms()?,
            reason,
        }))?;
        self.enrollment.pending.remove(&relay);
        Ok(())
    }

    pub fn kicks(&self) -> Result<Vec<Kick>> {
        self.journal.check()?;
        Ok(self
            .journal
            .revoked
            .values()
            .filter(|(_, done)| !done)
            .map(|(r, _)| Kick {
                relay: r.relay,
                epoch: r.epoch,
            })
            .collect())
    }

    pub fn kicked(&mut self, kick: Kick) -> Result<()> {
        if self.journal.epoch(kick.relay) == kick.epoch && self.journal.needs_kick(kick.relay) {
            self.journal.append(JournalEntry::Kicked(kick))?;
        }
        Ok(())
    }

    pub async fn relay_rows(&self) -> Result<Vec<RelayRow>> {
        let mut rows = self
            .connection
            .query(
                "SELECT relay_id, model, firmware, fenced, epoch FROM managed_relays ORDER BY relay_id",
                (),
            )
            .await?;
        let mut entries = Vec::new();
        while let Some(row) = rows.next().await? {
            let id = row.get::<String>(0)?.parse()?;
            let epoch = row.get(4)?;
            let revoked = self.journal.revoked.get(&id).filter(|(r, _)| r.epoch > epoch);
            entries.push(RelayRow {
                relay: id,
                model: row.get(1)?,
                firmware: row.get(2)?,
                fenced: row.get::<i64>(3)? != 0,
                epoch,
                revoked: revoked.map(|(r, _)| r.clone()),
                kick_pending: revoked.is_some_and(|(_, done)| !done),
            });
        }
        Ok(entries)
    }

    pub async fn relay_policy(&self, id: DeviceId) -> Result<Policy> {
        policy(&self.connection, id).await
    }

    pub async fn pairing_rows(&self, id: DeviceId) -> Result<Vec<PendingPairing>> {
        pairings(&self.connection, id).await
    }

    pub async fn set_policy(&self, id: DeviceId, proposed: Policy) -> Result<()> {
        let key = id.to_string();
        let tx = self.connection.unchecked_transaction().await?;
        let old = policy(&tx, id).await?;
        check_package(&tx, proposed.relay_settings.display_firmware, "display").await?;
        check_package(&tx, proposed.relay_settings.relay_firmware, "relay").await?;
        if old.relay_settings == proposed.relay_settings
            && old.display_defaults == proposed.display_defaults
            && !proposed.relay_settings.wifi.is_empty()
        {
            return Ok(());
        }
        let at = now_ms()?;
        publish_config(&tx, id, &proposed, at).await?;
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

    pub async fn decide_pairing(&self, id: DeviceId, display: DeviceId, approve: bool, name: String) -> Result<()> {
        let tx = self.connection.unchecked_transaction().await?;
        let relay = id.to_string();
        let display = display.to_string();
        let current = required(
            &tx,
            "SELECT decision, name FROM pairings WHERE relay_id=?1 AND display_id=?2",
            params![relay.clone(), display.clone()],
        )
        .await?;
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
            config(id, &current, 1, 1, std::iter::once(name.as_str()))?;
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

    pub(super) fn publication_allowed(&self, id: DeviceId, epoch: Option<i64>) -> bool {
        self.journal.permitted(id, epoch.unwrap_or(0))
    }
}

async fn policy(conn: &Connection, id: DeviceId) -> Result<Policy> {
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
            "SELECT display_id, model, firmware, name, decision FROM pairings WHERE relay_id=?1 ORDER BY display_id",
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
        });
    }
    Ok(entries)
}

fn config<'a>(
    relay: DeviceId,
    policy: &Policy,
    at: i64,
    revision: i64,
    names: impl Iterator<Item = &'a str>,
) -> Result<Vec<u8>> {
    let config = RelayConfig {
        v: managed::VERSION,
        relay,
        revision: u64::try_from(revision)?,
        issued_ms: u64::try_from(at)?,
        relay_settings: policy.relay_settings.clone(),
        display_defaults: policy.display_defaults.clone(),
    };
    for name in names {
        config.display_record(name).encode()?;
    }
    Ok(managed::encode(&config)?)
}

async fn publish_config(conn: &Connection, id: DeviceId, policy: &Policy, at: i64) -> Result<()> {
    let displays = pairings(conn, id).await?;
    let revision = stream_revision(conn, id, "config", at).await?;
    let bytes = config(
        id,
        policy,
        at,
        revision,
        displays
            .iter()
            .filter(|d| d.decision == "approved")
            .map(|d| d.name.as_str()),
    )?;
    publish_policy(conn, id, "config", at, revision, bytes).await
}

async fn publish_displays(conn: &Connection, id: DeviceId, at: i64) -> Result<()> {
    let displays = pairings(conn, id)
        .await?
        .into_iter()
        .filter(|d| d.decision == "approved")
        .map(|d| ApprovedDisplay {
            display: d.display,
            name: d.name,
        })
        .collect();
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
    pub async fn write_backup(&self, id: DeviceId, digest: String, bytes: Vec<u8>) -> Result<bool> {
        let relay = id.to_string();
        let latest = first(
            &self.connection,
            "SELECT digest FROM latest_backup WHERE relay_id=?1",
            [&*relay],
        )
        .await?
        .map(|row| row.get::<String>(0))
        .transpose()?;
        let size = i64::try_from(bytes.len())?;
        let state = self.state_dir.clone();
        let disk_digest = digest.clone();
        tokio::task::spawn_blocking(move || crate::files::durable_blob(&state, "backups", &disk_digest, &bytes))
            .await??;
        if latest.as_deref() == Some(&digest) {
            return Ok(false);
        }
        self.connection
            .execute(
                "INSERT INTO latest_backup VALUES (?1, ?2, ?3, ?4) ON CONFLICT(relay_id)
             DO UPDATE SET digest=excluded.digest,size=excluded.size,stored_ms=excluded.stored_ms",
                params![relay, digest, size, now_ms()?],
            )
            .await?;
        Ok(true)
    }

    pub async fn store_firmware(&self, bytes: Vec<u8>) -> Result<crate::files::Firmware> {
        let state = self.state_dir.clone();
        let meta = tokio::task::spawn_blocking(move || {
            let meta = crate::files::firmware_info(&bytes)?;
            crate::files::durable_blob(&state, "firmware", &meta.digest, &bytes)?;
            Ok::<_, Error>(meta)
        })
        .await??;
        self.connection
            .execute(
                "INSERT INTO firmware VALUES (?1, ?2, ?3, ?4, ?5, ?6) ON CONFLICT(digest) DO NOTHING",
                params![
                    meta.digest.clone(),
                    meta.kind,
                    i64::from(meta.size),
                    meta.model.clone(),
                    meta.version.clone(),
                    now_ms()?
                ],
            )
            .await?;
        Ok(meta)
    }

    pub async fn firmware_rows(&self) -> Result<Vec<(String, String, i64, String, String)>> {
        let mut rows = self
            .connection
            .query(
                "SELECT digest, kind, size, model, version FROM firmware ORDER BY stored_ms DESC",
                (),
            )
            .await?;
        let mut all = Vec::new();
        while let Some(row) = rows.next().await? {
            all.push((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?));
        }
        Ok(all)
    }

    pub async fn firmware_for(&self, id: DeviceId, digest: managed::Fingerprint) -> Result<(PathBuf, u64)> {
        let mut history = self.connection.query(
            "SELECT payload FROM managed_revisions WHERE relay_id=?1 AND stream='config' ORDER BY revision DESC LIMIT 2",
            [id.to_string()],
        ).await?;
        while let Some(row) = history.next().await? {
            let payload: Vec<u8> = row.get(0)?;
            let config: RelayConfig = managed::decode(&payload)?;
            for package in [
                config.relay_settings.display_firmware,
                config.relay_settings.relay_firmware,
            ]
            .into_iter()
            .flatten()
            {
                if package.sha256 == digest {
                    return Ok((
                        self.state_dir.join("firmware").join(hex::encode(digest.0)),
                        u64::from(package.bytes),
                    ));
                }
            }
        }
        Err(Error::NotFound)
    }
}

impl Database {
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
            if previous_payload == payload && (topic != "availability" || retained || prior == 0) {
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

#[cfg(test)]
impl Database {
    pub fn expire_enrollment(&mut self, id: DeviceId) -> Result<()> {
        self.enrollment.pending.get_mut(&id).ok_or(Error::NotFound)?.expires_ms = 0;
        Ok(())
    }
}
