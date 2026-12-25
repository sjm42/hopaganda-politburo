//! Remote relays: reached over LoRa through an enrolled relay, their bridge. The bridge's enrollment vouches for the
//! relays paired with it: the despot sees those it has at its enrollment, and previously unknown ones can enroll later.
//! They get no credentials: the bridge submits their displays and carries their topics.
use hopaganda_proto::managed::{
    RemoteEnrollment, RemoteLink, RemoteList, RemoteOffer, RemotePairing, RemoteReply, RemoteStanding, RemoteState,
};

use super::enrollment::random;
use super::*;

/// The bridge a remote relay is reached through.
#[derive(Clone, Debug, Serialize)]
pub struct Via {
    pub bridge: DeviceId,
    /// The bridge's assigned hostname, empty for its default.
    pub hostname: String,
    /// Whether the bridge still has the pairing.
    pub listed: bool,
}

impl Via {
    /// The bridge's hostname, or its ID without one.
    pub fn name(&self) -> String {
        if self.hostname.is_empty() {
            self.bridge.to_string()
        } else {
            self.hostname.clone()
        }
    }
}

/// Whether a remote relay's image has to wait: a bridge understands remote relays up to its own version, so the bridge
/// is updated first.
pub(super) async fn waits_for_bridge(
    conn: &Connection,
    relay: DeviceId,
    image: Option<FirmwarePackage>,
) -> Result<bool> {
    let Some(image) = image else { return Ok(false) };
    let row = first(
        conn,
        "SELECT f.version, b.firmware, r.payload FROM managed_relays m
         JOIN managed_relays b ON b.relay_id=m.via_relay
         JOIN firmware f ON f.digest=?2
         LEFT JOIN managed_reports r ON r.relay_id=b.relay_id AND r.topic='status'
         WHERE m.relay_id=?1",
        params![relay.to_string(), hex::encode(image.sha256.0)],
    )
    .await?;
    let Some(row) = row else { return Ok(false) };
    let assigned: String = row.get(0)?;
    let status = row.get::<Option<Vec<u8>>>(2)?;
    let running = match status.and_then(|bytes| managed::decode::<managed::RelayStatus>(&bytes).ok()) {
        Some(status) => status.firmware,
        None => row.get(1)?,
    };
    Ok(crate::files::version_key(&assigned) > crate::files::version_key(&running))
}

impl Database {
    /// Unlisted relays still occupy a slot. The revocation journal frees a slot as soon as the despot revokes it.
    async fn bridge_has_room(&self, bridge: DeviceId) -> Result<bool> {
        let mut rows = self
            .connection
            .query(
                "SELECT relay_id FROM managed_relays WHERE via_relay=?1 AND epoch=0",
                [bridge.to_string()],
            )
            .await?;
        let mut enrolled = 0;
        while let Some(row) = rows.next().await? {
            if self.journal.permitted(row.get::<String>(0)?.parse()?, 0) {
                enrolled += 1;
                if enrolled == managed::MAX_REMOTES {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// The bridge has to be updated before the remote relay gets its image.
    pub async fn image_waits(&self, relay: DeviceId, image: Option<FirmwarePackage>) -> Result<bool> {
        waits_for_bridge(&self.connection, relay, image).await
    }

    /// Send the images that waited for `bridge`, which has just reported.
    pub(super) async fn release_images(&self, bridge: DeviceId) -> Result<()> {
        let mut rows = self
            .connection
            .query(
                "SELECT relay_id FROM managed_relays WHERE via_relay=?1",
                [bridge.to_string()],
            )
            .await?;
        let mut remotes = Vec::<DeviceId>::new();
        while let Some(row) = rows.next().await? {
            remotes.push(row.get::<String>(0)?.parse()?);
        }
        drop(rows);
        for relay in remotes {
            if self.mqtt_active(relay).await? {
                self.refresh_config(relay).await?;
            }
        }
        Ok(())
    }

    pub async fn relay_via(&self, relay: DeviceId) -> Result<Option<Via>> {
        let Some(row) = first(
            &self.connection,
            "SELECT m.via_relay, m.via_listed, b.settings FROM managed_relays m
             JOIN managed_relays b ON b.relay_id=m.via_relay WHERE m.relay_id=?1",
            [relay.to_string()],
        )
        .await?
        else {
            return Ok(None);
        };
        let settings: RelaySettings = serde_json::from_str(&row.get::<String>(2)?)?;
        Ok(Some(Via {
            bridge: row.get::<String>(0)?.parse()?,
            hostname: settings.hostname,
            listed: row.get::<i64>(1)? != 0,
        }))
    }

    /// Whether the relay `client` may speak for `relay` now: itself, or a remote relay it is the bridge of.
    pub async fn speaks_for(&self, client: DeviceId, relay: DeviceId) -> Result<bool> {
        let via = self.relay_via(relay).await?;
        Ok(match via {
            None => client == relay,
            Some(via) => via.bridge == client && via.listed && self.mqtt_active(client).await?,
        } && self.mqtt_active(relay).await?)
    }

    /// What becomes of the pairing `link` that `bridge` reports, noting it for a relay already enrolled.
    async fn remote_state(&self, bridge: DeviceId, link: RemoteLink) -> Result<RemoteState> {
        let (state, moved_from, noted) = self.remote_standing(bridge, link).await?;
        if state != RemoteState::Enrolled {
            return Ok(state);
        }
        // Still or again with this bridge, or moved here from another one. Its policy stays as it is.
        let key = link.relay.to_string();
        let actor = bridge.to_string();
        if !noted {
            self.connection
                .execute(
                    "UPDATE managed_relays SET via_relay=?2, via_pairing=?3, via_listed=1 WHERE relay_id=?1",
                    params![key.clone(), actor.clone(), link.pairing.to_string()],
                )
                .await?;
        }
        if moved_from != Some(bridge) {
            audit(&self.connection, &actor, "relay-moved", &key, None, now_ms()?).await?;
        }
        Ok(state)
    }

    /// What the pairing `link` of `bridge` would come to, and for an enrolled relay its bridge so far and whether that
    /// is already noted.
    pub(super) async fn remote_standing(
        &self,
        bridge: DeviceId,
        link: RemoteLink,
    ) -> Result<(RemoteState, Option<DeviceId>, bool)> {
        if link.relay == bridge {
            return Err(Error::Invalid("a relay cannot be its own bridge"));
        }
        let only = |state| Ok((state, None, false));
        let Some(row) = first(
            &self.connection,
            "SELECT epoch, via_relay, via_pairing, via_listed FROM managed_relays WHERE relay_id=?1",
            [link.relay.to_string()],
        )
        .await?
        else {
            return only(if self.journal.permitted(link.relay, 0) {
                RemoteState::Unknown
            } else {
                RemoteState::Removed
            });
        };
        let epoch = row.get(0)?;
        let via = row
            .get::<Option<String>>(1)?
            .map(|id| id.parse::<DeviceId>())
            .transpose()?;
        if !self.journal.permitted(link.relay, epoch) || (via.is_some() && epoch != 0) {
            return only(RemoteState::Removed);
        }
        let mark = link.pairing.to_string();
        let same_pairing = via == Some(bridge) && row.get::<Option<String>>(2)?.as_deref() == Some(&*mark);
        let Some(via) = via else {
            return only(RemoteState::Elsewhere);
        };
        let listed = row.get::<i64>(3)? != 0;
        if via != bridge && ((listed && self.mqtt_active(via).await?) || !self.bridge_has_room(bridge).await?) {
            return only(RemoteState::Elsewhere);
        }
        Ok((RemoteState::Enrolled, Some(via), same_pairing && listed))
    }

    /// The complete list of remote relays paired with `bridge`.
    pub async fn remote_list(&self, bridge: DeviceId, list: RemoteList) -> Result<RemoteReply> {
        self.journal.check()?;
        let mut remotes = Vec::new();
        for link in &list.remotes {
            let state = self.remote_state(bridge, *link).await?;
            remotes.push(RemoteStanding {
                relay: link.relay,
                state,
            });
        }
        let mut rows = self
            .connection
            .query(
                "SELECT relay_id FROM managed_relays WHERE via_relay=?1 AND via_listed=1",
                [bridge.to_string()],
            )
            .await?;
        let mut gone = Vec::new();
        while let Some(row) = rows.next().await? {
            let relay = row.get::<String>(0)?;
            let id: DeviceId = relay.parse()?;
            if !list.remotes.iter().any(|link| link.relay == id) {
                gone.push(relay);
            }
        }
        drop(rows);
        for relay in gone {
            self.connection
                .execute("UPDATE managed_relays SET via_listed=0 WHERE relay_id=?1", [&*relay])
                .await?;
            let actor = bridge.to_string();
            audit(&self.connection, &actor, "relay-unpaired", &relay, None, now_ms()?).await?;
        }
        Ok(RemoteReply { remotes })
    }

    /// Enroll a relay through its bridge, with the settings it has. It keeps its own Wi-Fi, and starts with the
    /// bridge's site and default content where it has none.
    pub async fn enroll_remote(&mut self, bridge: DeviceId, request: RemoteEnrollment) -> Result<RemoteReply> {
        self.join_remote(bridge, request, false).await
    }

    /// Enroll the relays the despot saw when approving their bridge, with their displays if `accept`. One that cannot
    /// be enrolled now follows later through the bridge.
    pub(super) async fn enroll_offered(&mut self, bridge: DeviceId, offers: Vec<RemoteOffer>, accept: bool) {
        for offer in offers {
            let RemoteOffer { link, details } = offer;
            let Some(details) = details else { continue };
            let request = RemoteEnrollment { link, details };
            if let Err(error) = self.join_remote(bridge, request, accept).await {
                tracing::warn!(relay=%link.relay, %error, "A remote relay was not enrolled along with its bridge");
            }
        }
    }

    async fn join_remote(&mut self, bridge: DeviceId, request: RemoteEnrollment, accept: bool) -> Result<RemoteReply> {
        self.journal.check()?;
        let RemoteEnrollment { link, mut details } = request;
        let relay = link.relay;
        let reply = |state| RemoteReply {
            remotes: vec![RemoteStanding { relay, state }],
        };
        let state = self.remote_state(bridge, link).await?;
        if state == RemoteState::Enrolled && accept {
            // Known from before: its policy stays, and so do decisions about its displays.
            let (now, displays) = (now_ms()?, &details.import.displays);
            let tx = self.connection.unchecked_transaction().await?;
            super::enrollment::import_displays(&tx, relay, displays).await?;
            super::pairing::accept_imported(&tx, relay, displays, now).await?;
            publish_displays(&tx, relay, now).await?;
            tx.commit().await?;
        }
        if state != RemoteState::Unknown {
            return Ok(reply(state));
        }
        // The database owner serializes enrollment and reassignment with this count.
        if !self.bridge_has_room(bridge).await? {
            return Err(Error::RateLimit);
        }
        let choices = ImportChoices {
            wifi: false,
            displays: true,
            admin_token: true,
            display_admin_token: true,
            relay_settings: true,
        };
        let mut policy = Policy::imported(&mut details.import, choices);
        policy.relay_settings.wifi_local = true;
        let now = now_ms()?;
        let key = relay.to_string();
        let tx = self.connection.unchecked_transaction().await?;
        tx.execute("INSERT INTO relays(id) VALUES (?1) ON CONFLICT(id) DO NOTHING", [&*key])
            .await?;
        // A bridge can only create a new enrollment at epoch zero. Nobody can sign in as it with these hashes.
        tx.execute(
            "INSERT INTO managed_relays
             (relay_id, model, firmware, build, device_hash, mqtt_hash, epoch, fenced, settings, display_defaults,
              via_relay, via_pairing, via_listed, site_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0, ?7, ?8, ?9, ?10, 1,
              (SELECT site_id FROM managed_relays WHERE relay_id=?9))",
            params![
                key.clone(),
                details.model,
                details.firmware,
                details.build,
                random()?.to_vec(),
                random()?.to_vec(),
                serde_json::to_string(&policy.relay_settings)?,
                serde_json::to_string(&policy.display_defaults)?,
                bridge.to_string(),
                link.pairing.to_string()
            ],
        )
        .await?;
        super::enrollment::import_displays(&tx, relay, &details.import.displays).await?;
        if accept {
            super::pairing::accept_imported(&tx, relay, &details.import.displays, now).await?;
        }
        publish_config(&tx, relay, &policy, &self.server_zone, now).await?;
        publish_displays(&tx, relay, now).await?;
        audit(&tx, &bridge.to_string(), "relay-enrolled", &key, None, now).await?;
        tx.commit().await?;
        self.enrollment.discard(relay);
        if self.default_content(relay).await?.is_none()
            && let Some(content) = self.default_content(bridge).await?
            && let Err(error) = self.assign(relay, content).await
        {
            tracing::warn!(%relay, %error, "The bridge's default content was not assigned to its remote relay");
        }
        Ok(reply(RemoteState::Enrolled))
    }

    /// A remote relay's backup, brought by its bridge.
    pub async fn remote_backup(
        &self,
        bridge: DeviceId,
        relay: DeviceId,
        meta: crate::files::ArchiveMetadata,
        bytes: Vec<u8>,
    ) -> Result<bool> {
        if relay == bridge || !self.speaks_for(bridge, relay).await? {
            return Err(Error::NotFound);
        }
        self.write_backup(relay, bridge, meta, bytes).await
    }

    /// A display newly paired with a remote relay of `bridge`.
    pub async fn remote_pairing(&self, bridge: DeviceId, request: RemotePairing) -> Result<Decision> {
        if request.relay == bridge || !self.speaks_for(bridge, request.relay).await? {
            return Err(Error::NotFound);
        }
        self.pending_pairing(request.relay, request.pairing).await
    }
}
