use super::*;
use hopaganda_proto::managed::{RemoteOffer, RemoteState};

const SESSION_MS: i64 = managed::PENDING_EXPIRY_S as i64 * 1000;
const WINDOW_MS: i64 = managed::ENROLLMENT_WINDOW_S as i64 * 1000;
const MAX_PENDING: usize = 256;

#[derive(Clone, Debug, Serialize)]
pub struct EnrollmentRow {
    pub relay: DeviceId,
    pub code: String,
    pub attempt: String,
    pub model: String,
    pub firmware: String,
    pub expires_ms: i64,
    pub state: Decision,
    pub preview: ImportPreview,
    pub displays: Vec<DisplayPreview>,
    /// The relays it serves over LoRa.
    pub remotes: Vec<RemotePreview>,
}

impl EnrollmentRow {
    /// Whether there are displays to accept with it.
    pub fn has_displays(&self) -> bool {
        !self.displays.is_empty() || self.remotes.iter().any(|remote| !remote.displays.is_empty())
    }
}

/// A display in a chain waiting for approval.
#[derive(Clone, Debug, Serialize)]
pub struct DisplayPreview {
    pub display: DeviceId,
    pub name: String,
    pub model: String,
    /// Why it is not accepted along with its relay.
    pub waits: Option<String>,
}

/// A remote relay in a chain waiting for approval.
#[derive(Clone, Debug, Serialize)]
pub struct RemotePreview {
    pub relay: DeviceId,
    pub hostname: String,
    /// Its model and firmware; empty while its bridge has not heard from it.
    pub running: String,
    /// Why it does not join, or not yet.
    pub waits: Option<&'static str>,
    pub displays: Vec<DisplayPreview>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportPreview {
    pub wifi: Vec<String>,
    pub hostname: String,
    pub ntp: String,
    pub time_zone: String,
    pub oled_timeout_s: Option<u32>,
    pub admin_token: bool,
    pub display_admin_token: bool,
}

impl From<&Import> for ImportPreview {
    fn from(import: &Import) -> Self {
        Self {
            wifi: import.wifi.iter().map(|p| p.ssid.clone()).collect(),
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

struct Pending {
    id: DeviceId,
    session: [u8; 32],
    attempt: String,
    code: String,
    model: String,
    firmware: String,
    build: Option<String>,
    proposed: Import,
    remotes: Vec<RemoteOffer>,
    expires_ms: i64,
    rejected: bool,
    approval: Option<Approval>,
}

struct Approval {
    nonce: [u8; 32],
    epoch: i64,
    policy: Policy,
    imported_displays: Vec<managed::DisplayImport>,
    /// These and the displays of its remote relays are accepted along with it. Otherwise they wait for approval.
    accept_displays: bool,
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
            attempt: self.attempt.clone(),
            model: self.model.clone(),
            firmware: self.firmware.clone(),
            state: self.decision(),
            expires_ms: self.expires_ms,
            preview: (&self.proposed).into(),
            displays: Vec::new(),
            remotes: Vec::new(),
        }
    }
}

pub(in crate::storage) struct Enrollments {
    key: [u8; 32],
    window_ms: i64,
    pending: HashMap<DeviceId, Pending>,
}

impl Enrollments {
    pub(in crate::storage) fn new() -> Result<Self> {
        Ok(Self {
            key: random()?,
            window_ms: 0,
            pending: HashMap::new(),
        })
    }

    pub(super) fn discard(&mut self, id: DeviceId) {
        self.pending.remove(&id);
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

pub(super) fn random() -> Result<[u8; 32]> {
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

/// Submit the displays a relay had before its enrollment, for the despot to decide on. Beyond the limit a relay submits
/// them by itself later.
pub(super) async fn import_displays(
    tx: &Connection,
    relay: DeviceId,
    displays: &[managed::DisplayImport],
) -> Result<()> {
    let relay = relay.to_string();
    let known: i64 = required(
        tx,
        "SELECT COUNT(*) FROM pairings WHERE relay_id=?1 AND decision!='rejected'",
        [&*relay],
    )
    .await?
    .get(0)?;
    let room = managed::MAX_DISPLAYS.saturating_sub(usize::try_from(known)?);
    let mut added = 0;
    for entry in displays {
        if added == room {
            break;
        }
        added += usize::try_from(
            tx.execute(
                "INSERT INTO pairings (relay_id,display_id,model,firmware,build,name,decision,bond)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, 'pending', ?6) ON CONFLICT(relay_id,display_id) DO NOTHING",
                params![
                    relay.clone(),
                    entry.display.to_string(),
                    entry.model.clone(),
                    entry.firmware.clone(),
                    entry.name.clone(),
                    entry.bond.map(|mark| mark.to_string())
                ],
            )
            .await?,
        )?;
    }
    Ok(())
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

    pub async fn enrollment_rows(&self) -> Result<(i64, Vec<EnrollmentRow>)> {
        let now = now_ms()?;
        let mut rows = Vec::new();
        for pending in self.enrollment.pending.values() {
            if pending.expires_ms <= now || pending.rejected {
                continue;
            }
            let mut row = pending.row();
            // The relay a display was first seen with in this chain.
            let mut seen = HashMap::new();
            row.displays = self
                .preview_displays(pending.id, &pending.proposed.displays, &mut seen)
                .await?;
            for offer in &pending.remotes {
                row.remotes
                    .push(self.preview_remote(pending.id, offer, &mut seen).await?);
            }
            rows.push(row);
        }
        rows.sort_by_key(|row| row.relay.0);
        Ok((self.enrollment.window_ms, rows))
    }

    async fn preview_remote(
        &self,
        bridge: DeviceId,
        offer: &RemoteOffer,
        seen: &mut HashMap<DeviceId, DeviceId>,
    ) -> Result<RemotePreview> {
        let relay = offer.link.relay;
        let (state, ..) = self.remote_standing(bridge, offer.link).await?;
        let details = offer.details.as_ref();
        let waits = match state {
            RemoteState::Removed => Some("Revoked in Politburo. It needs its own enrollment and approval."),
            RemoteState::Elsewhere => Some("Already enrolled by itself or through another relay. It stays there."),
            _ if details.is_none() => {
                Some("Not heard from yet. It joins by itself later, and its displays then wait for approval.")
            }
            _ => None,
        };
        let displays = match details {
            Some(details) if !matches!(state, RemoteState::Removed | RemoteState::Elsewhere) => {
                self.preview_displays(relay, &details.import.displays, seen).await?
            }
            _ => Vec::new(),
        };
        Ok(RemotePreview {
            relay,
            hostname: details.map(|d| d.import.hostname.clone()).unwrap_or_default(),
            running: details
                .map(|d| format!("{} · {}", d.model, d.firmware))
                .unwrap_or_default(),
            waits,
            displays,
        })
    }

    async fn preview_displays(
        &self,
        relay: DeviceId,
        displays: &[managed::DisplayImport],
        seen: &mut HashMap<DeviceId, DeviceId>,
    ) -> Result<Vec<DisplayPreview>> {
        let mut previews = Vec::new();
        for entry in displays {
            let display = entry.display.to_string();
            let before = first(
                &self.connection,
                "SELECT decision FROM pairings WHERE relay_id=?1 AND display_id=?2",
                params![relay.to_string(), display.clone()],
            )
            .await?
            .map(|row| row.get::<String>(0))
            .transpose()?;
            let elsewhere = first(
                &self.connection,
                "SELECT relay_id FROM pairings WHERE display_id=?1 AND relay_id<>?2 AND decision='approved'",
                params![display, relay.to_string()],
            )
            .await?
            .map(|row| row.get::<String>(0))
            .transpose()?
            .or_else(|| seen.get(&entry.display).map(DeviceId::to_string));
            seen.entry(entry.display).or_insert(relay);
            let waits = match (before.as_deref(), elsewhere) {
                (Some("rejected"), _) => Some("rejected or removed here before".into()),
                (_, Some(other)) => Some(format!("belongs to relay {other}")),
                _ => None,
            };
            previews.push(DisplayPreview {
                display: entry.display,
                name: entry.name.clone(),
                model: entry.model.clone(),
                waits,
            });
        }
        Ok(previews)
    }

    pub(super) async fn relay_epoch(&self, id: DeviceId) -> Result<Option<i64>> {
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
        // A remote relay may get a connection of its own: the despot approves that, and it leaves its bridge.
        if self.relay_via(id).await?.is_none()
            && self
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
            attempt: hex::encode(random()?),
            code: request.code,
            model: request.model,
            firmware: request.firmware,
            build: request.build,
            proposed: request.import,
            remotes: request.remotes,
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
        attempt: &str,
        choices: ImportChoices,
        broker: &MqttIdentity,
    ) -> Result<()> {
        self.journal.check()?;
        if self.journal.needs_kick(id) {
            return Err(Error::Unavailable);
        }
        let now = now_ms()?;
        let pending = self.enrollment.pending.get_mut(&id).ok_or(Error::NotFound)?;
        if pending.code != code || pending.attempt != attempt || now >= pending.expires_ms || pending.rejected {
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
        let imported_displays = proposed.displays;
        if !policy.relay_settings.wifi.is_empty() {
            config(
                id,
                &policy,
                &policy.relay_settings,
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
            accept_displays: choices.displays,
            device_hash: digest(credentials.device_token.as_str()),
            mqtt_hash: digest(credentials.mqtt.password.as_str()),
            collected: false,
        });
        pending.expires_ms = now.checked_add(SESSION_MS).ok_or(Error::Exhausted)?;
        Ok(())
    }

    pub fn reject_enrollment(&mut self, relay: DeviceId, code: &str, attempt: &str) -> Result<()> {
        let now = now_ms()?;
        let pending = self.enrollment.pending.get_mut(&relay).ok_or(Error::NotFound)?;
        if pending.code != code || pending.attempt != attempt || now >= pending.expires_ms {
            return Err(Error::NotFound);
        }
        pending.rejected = true;
        pending.approval = None;
        pending.proposed = Import::default();
        pending.remotes = Vec::new();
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
             (relay_id, model, firmware, build, device_hash, mqtt_hash, epoch, fenced, settings, display_defaults,
              site_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0, ?8, ?9, (SELECT site_id FROM managed_relays WHERE relay_id=?1))",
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
        import_displays(&tx, id, &approval.imported_displays).await?;
        if approval.accept_displays {
            super::pairing::accept_imported(&tx, id, &approval.imported_displays, now).await?;
        }
        if !policy.relay_settings.wifi.is_empty() {
            publish_config(&tx, id, policy, &self.server_zone, now).await?;
        }
        publish_displays(&tx, id, now).await?;
        audit(&tx, "despot", "relay-enrolled", &relay, None, now).await?;
        tx.commit().await?;
        if let Some(pending) = self.enrollment.pending.remove(&id) {
            let accept = pending.approval.is_some_and(|a| a.accept_displays);
            self.enroll_offered(id, pending.remotes, accept).await;
        }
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
            "SELECT epoch, mqtt_hash FROM managed_relays WHERE relay_id=?1 AND via_relay IS NULL",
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
}

#[cfg(test)]
impl Database {
    pub fn expire_enrollment(&mut self, id: DeviceId) -> Result<()> {
        self.enrollment.pending.get_mut(&id).ok_or(Error::NotFound)?.expires_ms = 0;
        Ok(())
    }
}
