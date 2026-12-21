use std::collections::HashMap;

use super::*;
use crate::files::Firmware;

/// A stored file for the firmware list: its upload time and the relay policies that name it.
#[derive(Debug, Serialize)]
pub struct FirmwareEntry {
    #[serde(flatten)]
    pub file: Firmware,
    pub uploaded: Option<reports::CheckIn>,
    /// Relay policies naming this file, of which `latest` follow the latest file of its kind.
    pub assigned: u32,
    pub latest: u32,
}

/// The two policy fields that can follow the latest file: relay image and display package.
const LATEST: [(&str, &str); 2] = [
    ("relay", "relay_firmware_latest"),
    ("display", "display_firmware_latest"),
];

impl Database {
    pub async fn store_firmware(&self, bytes: Vec<u8>) -> Result<Firmware> {
        let state = self.state_dir.clone();
        let meta = tokio::task::spawn_blocking(move || {
            let meta = crate::files::firmware_info(&bytes)?;
            crate::files::durable_blob(&state, "firmware", &meta.digest, &bytes)?;
            Ok::<_, Error>(meta)
        })
        .await??;
        let added = self
            .connection
            .execute(
                "INSERT INTO firmware (digest, kind, size, model, version, stored_ms, build)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT(digest) DO NOTHING",
                params![
                    meta.digest.clone(),
                    meta.kind.clone(),
                    i64::from(meta.size),
                    meta.model.clone(),
                    meta.version.clone(),
                    now_ms()?,
                    meta.build.clone().unwrap_or_default()
                ],
            )
            .await?;
        if added > 0 {
            audit(
                &self.connection,
                "despot",
                "firmware-uploaded",
                &meta.digest,
                None,
                now_ms()?,
            )
            .await?;
            self.follow_latest(&meta.kind).await?;
        }
        Ok(meta)
    }

    /// Point every policy that follows the latest file of `kind` at it, publishing a new config revision.
    async fn follow_latest(&self, kind: &str) -> Result<()> {
        let files = self.firmware_rows().await?;
        let Some(latest) = crate::files::latest(&files, kind) else {
            return Ok(());
        };
        let package = crate::files::package(&latest.digest, latest.size)?;
        let column = if kind == "relay" { LATEST[0].1 } else { LATEST[1].1 };
        let mut rows = self
            .connection
            .query(&format!("SELECT relay_id FROM managed_relays WHERE {column}=1"), ())
            .await?;
        let mut relays = Vec::new();
        while let Some(row) = rows.next().await? {
            relays.push(row.get::<String>(0)?.parse::<DeviceId>()?);
        }
        for relay in relays {
            let mut policy = self.relay_policy(relay).await?;
            let field = if kind == "relay" {
                &mut policy.relay_settings.relay_firmware
            } else {
                &mut policy.relay_settings.display_firmware
            };
            if *field == Some(package) {
                continue;
            }
            *field = Some(package);
            if let Err(error) = self.set_policy(relay, policy).await {
                tracing::warn!(%relay, %error, "latest {kind} firmware not assigned");
            }
        }
        Ok(())
    }

    /// Whether a relay's policy follows the latest relay image and the latest display package.
    pub async fn firmware_latest(&self, relay: DeviceId) -> Result<[bool; 2]> {
        let row = required(
            &self.connection,
            "SELECT relay_firmware_latest, display_firmware_latest FROM managed_relays WHERE relay_id=?1",
            [relay.to_string()],
        )
        .await?;
        Ok([row.get::<i64>(0)? != 0, row.get::<i64>(1)? != 0])
    }

    pub async fn set_firmware_latest(&self, relay: DeviceId, latest: [bool; 2]) -> Result<()> {
        self.connection
            .execute(
                "UPDATE managed_relays SET relay_firmware_latest=?2, display_firmware_latest=?3 WHERE relay_id=?1",
                params![relay.to_string(), i64::from(latest[0]), i64::from(latest[1])],
            )
            .await?;
        Ok(())
    }

    /// For each file digest, the relay policies naming it and how many of them follow the latest file.
    async fn firmware_users(&self) -> Result<HashMap<String, (u32, u32)>> {
        let mut rows = self
            .connection
            .query(
                "SELECT settings, relay_firmware_latest, display_firmware_latest FROM managed_relays",
                (),
            )
            .await?;
        let mut users = HashMap::<String, (u32, u32)>::new();
        while let Some(row) = rows.next().await? {
            let settings: RelaySettings = serde_json::from_str(&row.get::<String>(0)?)?;
            let follows = [row.get::<i64>(1)? != 0, row.get::<i64>(2)? != 0];
            for (package, follow) in [settings.relay_firmware, settings.display_firmware]
                .into_iter()
                .zip(follows)
            {
                if let Some(package) = package {
                    let entry = users.entry(hex::encode(package.sha256.0)).or_default();
                    entry.0 += 1;
                    entry.1 += u32::from(follow);
                }
            }
        }
        Ok(users)
    }

    /// The stored files, newest upload first, with their upload time and the policies naming them.
    pub async fn firmware_list(&self) -> Result<Vec<FirmwareEntry>> {
        self.record_missing_builds().await?;
        let users = self.firmware_users().await?;
        let now = u64::try_from(now_ms()?)?;
        let mut rows = self
            .connection
            .query(
                "SELECT digest, kind, size, model, version, stored_ms, build FROM firmware ORDER BY stored_ms DESC",
                (),
            )
            .await?;
        let mut all = Vec::new();
        while let Some(row) = rows.next().await? {
            let digest: String = row.get(0)?;
            let (assigned, latest) = users.get(&digest).copied().unwrap_or_default();
            all.push(FirmwareEntry {
                uploaded: u64::try_from(row.get::<i64>(5)?)
                    .ok()
                    .and_then(|ms| reports::check_in(ms, now)),
                file: Firmware {
                    digest,
                    kind: row.get(1)?,
                    size: u32::try_from(row.get::<i64>(2)?)?,
                    model: row.get(3)?,
                    version: row.get(4)?,
                    build: row.get::<Option<String>>(6)?.filter(|build| !build.is_empty()),
                },
                assigned,
                latest,
            });
        }
        Ok(all)
    }

    /// Delete a stored file that no relay policy names.
    pub async fn delete_firmware(&self, digest: &str) -> Result<()> {
        if digest.len() != 64 || !digest.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(Error::NotFound);
        }
        if self.firmware_users().await?.contains_key(digest) {
            return Err(Error::Conflict(
                "Assign another file to the relays using this one before deleting it.",
            ));
        }
        let tx = self.connection.unchecked_transaction().await?;
        if tx.execute("DELETE FROM firmware WHERE digest=?1", [digest]).await? == 0 {
            return Err(Error::NotFound);
        }
        audit(&tx, "despot", "firmware-deleted", digest, None, now_ms()?).await?;
        tx.commit().await?;
        match std::fs::remove_file(self.state_dir.join("firmware").join(digest)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    pub async fn firmware_rows(&self) -> Result<Vec<Firmware>> {
        let mut rows = self
            .connection
            .query(
                "SELECT digest, kind, size, model, version, build FROM firmware ORDER BY stored_ms DESC",
                (),
            )
            .await?;
        let mut all = Vec::new();
        while let Some(row) = rows.next().await? {
            all.push(Firmware {
                digest: row.get(0)?,
                kind: row.get(1)?,
                size: u32::try_from(row.get::<i64>(2)?)?,
                model: row.get(3)?,
                version: row.get(4)?,
                build: row.get::<Option<String>>(5)?.filter(|build| !build.is_empty()),
            });
        }
        Ok(all)
    }

    /// Read the build of files stored before Politburo recorded it, once.
    async fn record_missing_builds(&self) -> Result<()> {
        let mut rows = self
            .connection
            .query("SELECT digest FROM firmware WHERE build IS NULL", ())
            .await?;
        let mut missing = Vec::new();
        while let Some(row) = rows.next().await? {
            missing.push(row.get::<String>(0)?);
        }
        for digest in missing {
            let path = self.state_dir.join("firmware").join(&digest);
            let build = tokio::task::spawn_blocking(move || {
                std::fs::read(path).ok().and_then(|b| crate::files::firmware_build(&b))
            })
            .await?;
            self.connection
                .execute(
                    "UPDATE firmware SET build=?2 WHERE digest=?1",
                    params![digest, build.unwrap_or_default()],
                )
                .await?;
        }
        Ok(())
    }

    pub async fn firmware_for(&self, id: DeviceId, digest: managed::Fingerprint) -> Result<(PathBuf, u64)> {
        let mut history = self
            .connection
            .query(
                "SELECT payload FROM managed_revisions WHERE relay_id=?1 AND stream='config'
                 ORDER BY revision DESC LIMIT 2",
                [id.to_string()],
            )
            .await?;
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
