use super::*;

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
                    meta.kind.clone(),
                    i64::from(meta.size),
                    meta.model.clone(),
                    meta.version.clone(),
                    now_ms()?
                ],
            )
            .await?;
        Ok(meta)
    }

    pub async fn firmware_rows(&self) -> Result<Vec<crate::files::Firmware>> {
        let mut rows = self
            .connection
            .query(
                "SELECT digest, kind, size, model, version FROM firmware ORDER BY stored_ms DESC",
                (),
            )
            .await?;
        let mut all = Vec::new();
        while let Some(row) = rows.next().await? {
            all.push(crate::files::Firmware {
                digest: row.get(0)?,
                kind: row.get(1)?,
                size: u32::try_from(row.get::<i64>(2)?)?,
                model: row.get(3)?,
                version: row.get(4)?,
            });
        }
        Ok(all)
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
